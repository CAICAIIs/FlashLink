// SPDX-License-Identifier: GPL-3.0-only
//! Run with cargo test -p flashlink-wan-tunnel --test paired.
//! The opt-in rendezvous test additionally requires the local debug coordinator.

#[path = "common/identity.rs"]
mod identity;
#[path = "common/platform_signer.rs"]
mod platform_signer;
#[path = "common/rendezvous.rs"]
mod rendezvous;
#[path = "common/video.rs"]
mod video;

use flashlink_wan_signaling::Envelope;
use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, Identity, PairedSession,
    TcpRoute, TunnelError, UdpRoute,
};
use identity::{client, host};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::timeout;

const IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
const LIMIT: Duration = Duration::from_secs(5);
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn offer(session: &str) -> Envelope {
    let client = &client().signing;
    client
        .sign(
            "offer",
            host().signing.id(),
            client.id(),
            session,
            PairedSession::OFFER,
        )
        .unwrap()
}

fn answer(session: &str, data: &str) -> Envelope {
    let host = &host().signing;
    host.sign("answer", host.id(), client().signing.id(), session, data)
        .unwrap()
}

fn transcript(session: &str, endpoint: SocketAddr, base: u16) -> PairedSession {
    let offer = offer(session);
    let data = PairedSession::answer_data(&offer, endpoint, base).unwrap();
    PairedSession::verify(&offer, &answer(session, &data), session).unwrap()
}

#[test]
fn verify_signatures_and_authorized_selection_before_opening_sockets() {
    use TunnelError::{Binding, Identity, Protocol};
    let offer = offer(A);
    let addr = (IP, 45678).into();
    let data = PairedSession::answer_data(&offer, addr, 47989).unwrap();
    for invalid in [
        "0.0.0.0:1",
        "224.0.0.1:4000",
        "255.255.255.255:1",
        "[::1]:0",
    ] {
        assert!(matches!(
            PairedSession::answer_data(&offer, invalid.parse().unwrap(), 47989),
            Err(Protocol)
        ));
    }
    let reply = answer(A, &data);
    assert!(PairedSession::verify(&offer, &reply, A).is_ok());
    assert!(matches!(
        PairedSession::verify(&offer, &reply, B),
        Err(Binding)
    ));
    assert!(matches!(
        PairedSession::verify(&offer, &answer(B, &data), A),
        Err(Binding)
    ));
    let mut stale = offer.clone();
    stale.time = 0;
    assert!(matches!(
        PairedSession::answer_data(&stale, addr, 47989),
        Err(Identity)
    ));
    let mut tampered = reply.clone();
    tampered.data.push(' ');
    assert!(matches!(
        PairedSession::verify(&offer, &tampered, A),
        Err(Identity)
    ));
    // Even the right signing key cannot turn a direct QUIC offer into a different selection.
    for other in [
        data.replace("quic-v2", "bridge-v1"),
        data.replace("direct", "relay"),
    ] {
        assert!(matches!(
            PairedSession::verify(&offer, &answer(A, &other), A),
            Err(Protocol)
        ));
    }
    let pair = client()
        .signing
        .sign("pair-offer", &offer.host, &offer.client, A, &offer.data)
        .unwrap();
    assert!(matches!(
        PairedSession::answer_data(&pair, addr, 47989),
        Err(Protocol)
    ));
}

fn free_base(start: u16) -> u16 {
    (start..start + 1024)
        .step_by(32)
        .find(|&port| {
            TcpRoute::ALL
                .iter()
                .all(|r| std::net::TcpListener::bind((IP, r.port(port))).is_ok())
                && UdpRoute::ALL
                    .iter()
                    .all(|r| StdUdpSocket::bind((IP, r.port(port))).is_ok())
        })
        .expect("free GameStream loopback ports")
}

fn host_config(addr: SocketAddr, base: u16, sidecar: &TcpListener) -> HostBridgeConfig {
    HostBridgeConfig {
        base_port: base,
        bind_addr: addr,
        sidecar_port: sidecar.local_addr().unwrap().port(),
        expected_client_fingerprint: client().signing.id().into(),
        tuning: Default::default(),
    }
}

fn client_config(addr: SocketAddr, base: u16) -> ClientBridgeConfig {
    ClientBridgeConfig {
        base_port: base,
        bind_addr: (IP, 0).into(),
        remote_addr: addr,
        expected_host_fingerprint: host().signing.id().into(),
        tuning: Default::default(),
    }
}

async fn listen(
    session: &str,
    base: u16,
    sidecar: &TcpListener,
) -> (HostBridge, watch::Sender<bool>) {
    let socket = StdUdpSocket::bind((IP, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    let (permit, rx) = watch::channel(true);
    let server = HostBridge::start_bound(
        &host().tunnel(),
        host_config(addr, base, sidecar),
        socket,
        transcript(session, addr, base),
        rx,
    )
    .await
    .unwrap();
    (server, permit)
}

async fn connect(
    identity: &Identity,
    session: &str,
    server: &HostBridge,
    host_base: u16,
    client_base: u16,
) -> Result<ClientBridge, TunnelError> {
    let addr = server.local_addr();
    timeout(
        LIMIT,
        ClientBridge::connect_bound(
            identity,
            client_config(addr, client_base),
            transcript(session, addr, host_base),
        ),
    )
    .await
    .expect("QUIC setup stalled")
}

#[tokio::test]
async fn local_admission_budget_releases_an_idle_host_and_does_not_end_a_bound_room() {
    use std::time::Instant;

    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let socket = StdUdpSocket::bind((IP, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    let base = 47989;
    let (permit, authorized) = watch::channel(true);
    let waiting = HostBridge::start_bound(
        &host().tunnel(),
        host_config(addr, base, &sidecar),
        socket,
        transcript(A, addr, base)
            .with_admission_deadline(Instant::now() + Duration::from_millis(250))
            .with_admission_deadline(Instant::now() + Duration::from_secs(60)),
        authorized,
    )
    .await
    .unwrap();
    timeout(LIMIT, waiting.wait_closed()).await.unwrap();
    assert_eq!(waiting.failure(), Some(TunnelError::Timeout));
    assert!(!waiting.is_ready());
    waiting.shutdown().await;
    drop(permit);

    // Reuse the endpoint under a fresh permit and transcript.
    let socket = StdUdpSocket::bind(addr).unwrap();
    let (permit, authorized) = watch::channel(true);
    let deadline = Instant::now() + Duration::from_secs(2);
    let active = HostBridge::start_bound(
        &host().tunnel(),
        host_config(addr, base, &sidecar),
        socket,
        transcript(B, addr, base).with_admission_deadline(deadline),
        authorized,
    )
    .await
    .unwrap();
    let viewer = connect(&client().tunnel(), B, &active, base, free_base(34100))
        .await
        .unwrap();
    tokio::time::sleep_until(deadline.into()).await;
    assert!(active.is_ready());
    permit.send(false).unwrap();
    timeout(LIMIT, active.wait_closed()).await.unwrap();
    assert_eq!(active.failure(), Some(TunnelError::Revoked));
    viewer.shutdown().await;
    active.shutdown().await;
}

#[tokio::test]
async fn paired_host_cannot_substitute_a_local_pairing_source() {
    let unavailable = Ipv4Addr::new(192, 0, 2, 1);
    if StdUdpSocket::bind((unavailable, 0)).is_ok() {
        return; // This OS allows nonlocal binds.
    }
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let socket = StdUdpSocket::bind((IP, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    let mut config = host_config(addr, 47989, &sidecar);
    config.tuning.host_loopback_source = unavailable;
    config.tuning.require_host_loopback_source = true;
    let (_permit, authorized) = watch::channel(true);
    let result = HostBridge::start_bound(
        &host().tunnel(),
        config,
        socket,
        transcript(A, addr, 47989),
        authorized,
    )
    .await;
    assert!(matches!(result, Err(TunnelError::Local)));
}

#[tokio::test]
async fn bound_client_rejects_unbound_tls_even_with_the_right_pins() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let server = HostBridge::start(
        &host().tunnel(),
        host_config((IP, 0).into(), 47989, &sidecar),
    )
    .await
    .unwrap();
    let result = connect(&client().tunnel(), A, &server, 47989, free_base(26000)).await;
    assert!(matches!(result, Err(TunnelError::Protocol)));
    server.shutdown().await;
}

#[tokio::test]
async fn losing_authorization_while_waiting_for_the_client_ends_admission() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, permit) = listen(A, 47989, &sidecar).await;
    drop(permit);
    timeout(LIMIT, server.wait_closed()).await.unwrap();
    assert_eq!(server.failure(), Some(TunnelError::Revoked));
    server.shutdown().await;
}

#[tokio::test]
async fn cancelling_an_idle_host_stops_admission_without_an_auth_failure() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, _permit) = listen(A, 47989, &sidecar).await;
    server.cancel();
    timeout(LIMIT, server.wait_closed()).await.unwrap();
    assert!(server.is_closed());
    assert_eq!(server.failure(), None);
    server.shutdown().await;
}

#[tokio::test]
async fn cancelling_mid_handshake_leaves_player_ports_free_for_the_next_room() {
    let blackhole = UdpSocket::bind((IP, 0)).await.unwrap();
    let addr = blackhole.local_addr().unwrap();
    let base = free_base(28000);
    let identity = client().tunnel();
    let mut pending = Box::pin(ClientBridge::connect_bound(
        &identity,
        client_config(addr, base),
        transcript(A, addr, 47989),
    ));
    let mut initial = [0; 2048];
    tokio::select! {
        result = timeout(LIMIT, blackhole.recv_from(&mut initial)) => {
            assert_eq!(result.unwrap().unwrap().0, 1200);
        }
        _ = &mut pending => panic!("unexpected QUIC setup completion"),
    }
    assert_eq!(free_base(base), base);
    drop(pending);
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, _permit) = listen(B, 47989, &sidecar).await;
    let viewer = connect(&identity, B, &server, 47989, base).await.unwrap();
    viewer.cancel();
    timeout(LIMIT, viewer.wait_closed()).await.unwrap();
    assert_eq!(viewer.close_reason(), Some(TunnelError::Cancelled));
    server.shutdown().await;
}

#[tokio::test]
async fn same_certs_different_signed_sessions_cannot_forward() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, _permit) = listen(A, 47989, &sidecar).await;
    // These endpoints pass both certificate checks. Only the in-band proof distinguishes A and B.
    let result = connect(&client().tunnel(), B, &server, 47989, free_base(20000)).await;
    assert!(matches!(result, Err(TunnelError::Binding)));
    timeout(LIMIT, server.wait_closed()).await.unwrap();
    assert_eq!(server.failure(), Some(TunnelError::Binding));
    let stats = server.telemetry();
    assert_eq!(stats.tcp_streams_opened, 0);
    assert_eq!(
        stats.video.recv_packets + stats.audio.recv_packets + stats.control.recv_packets,
        0
    );
    server.shutdown().await;
}

#[tokio::test]
async fn same_nonce_but_different_signed_answer_fails_before_forwarding() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, _permit) = listen(A, 47989, &sidecar).await;
    let result = connect(&client().tunnel(), A, &server, 47990, free_base(29500)).await;
    assert!(matches!(result, Err(TunnelError::Binding)));
    timeout(LIMIT, server.wait_closed()).await.unwrap();
    assert_eq!(server.failure(), Some(TunnelError::Binding));
    assert_eq!(server.telemetry().tcp_streams_opened, 0);
}

#[tokio::test]
async fn auto_only_reports_no_response_after_sending_an_unanswered_initial() {
    let blackhole = UdpSocket::bind((IP, 0)).await.unwrap();
    let addr = blackhole.local_addr().unwrap();
    let base = free_base(31000);
    let identity = client().tunnel();
    let room = transcript(A, addr, 47989);
    let start = std::time::Instant::now();
    let pending = ClientBridge::connect_bound_auto(&identity, client_config(addr, base), room);
    tokio::pin!(pending);
    let mut buf = [0; 2048];
    let (n, peer) = tokio::select! {
        r = blackhole.recv_from(&mut buf) => r.unwrap(),
        _ = &mut pending => panic!("reported a failure before transmitting"),
    };
    // The very first flight must fit even before DPLPMTUD can probe.
    assert_eq!(n, 1200);
    // A packet from a different port is not a response by this host.
    let unrelated = UdpSocket::bind((IP, 0)).await.unwrap();
    unrelated.send_to(b"unrelated", peer).await.unwrap();
    let result = timeout(Duration::from_secs(4), pending).await.unwrap();
    assert!(matches!(result, Err(TunnelError::NoResponse)));
    eprintln!("unanswered Initial after {:?}", start.elapsed());
    assert!(start.elapsed() >= Duration::from_millis(1500));
    assert_eq!(free_base(base), base);
}

#[tokio::test]
async fn auto_never_reclassifies_partial_responses_or_forced_timeouts() {
    let host = UdpSocket::bind((IP, 0)).await.unwrap();
    let addr = host.local_addr().unwrap();
    let identity = client().tunnel();
    let auto = ClientBridge::connect_bound_auto(
        &identity,
        client_config(addr, free_base(32000)),
        transcript(A, addr, 47989),
    );
    let silent = UdpSocket::bind((IP, 0)).await.unwrap();
    let silent_addr = silent.local_addr().unwrap();
    let forced = ClientBridge::connect_bound(
        &identity,
        client_config(silent_addr, free_base(33000)),
        transcript(B, silent_addr, 47989),
    );
    let partial = async {
        let mut buf = [0; 2048];
        tokio::pin!(auto);
        let (_, peer) = tokio::select! {
            r = host.recv_from(&mut buf) => r.unwrap(),
            _ = &mut auto => panic!("setup completed without a reply"),
        };
        host.send_to(b"?", peer).await.unwrap();
        auto.await
    };
    let (auto, forced) = tokio::join!(partial, forced);
    assert!(matches!(auto, Err(TunnelError::Timeout)));
    assert!(matches!(forced, Err(TunnelError::Timeout)));
}

#[tokio::test]
async fn auto_requires_a_valid_identity_target_and_admission_window() {
    let blackhole = UdpSocket::bind((IP, 0)).await.unwrap();
    let addr = blackhole.local_addr().unwrap();
    let base = free_base(34000);
    let identity = client().tunnel();
    let config = || client_config(addr, base);
    let wrong =
        ClientBridge::connect_bound_auto(&host().tunnel(), config(), transcript(A, addr, 47989))
            .await;
    assert!(matches!(wrong, Err(TunnelError::Identity)));
    let changed = UdpSocket::bind((IP, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let unbound =
        ClientBridge::connect_bound_auto(&identity, config(), transcript(A, changed, 47989)).await;
    assert!(matches!(unbound, Err(TunnelError::Binding)));
    let local = ClientBridge::connect_bound_auto(
        &identity,
        client_config(addr, 0),
        transcript(A, addr, 47989),
    )
    .await;
    assert!(matches!(local, Err(TunnelError::Local)));
    let mut buf = [0; 2048];
    assert!(
        timeout(Duration::from_millis(50), blackhole.recv_from(&mut buf))
            .await
            .is_err()
    );
    let room = transcript(A, addr, 47989)
        .with_admission_deadline(std::time::Instant::now() + Duration::from_millis(750));
    let expired = ClientBridge::connect_bound_auto(&identity, config(), room).await;
    assert!(matches!(expired, Err(TunnelError::Timeout)));
}

#[tokio::test]
async fn auto_cancellation_and_signing_failure_do_not_open_player_ports() {
    let blackhole = UdpSocket::bind((IP, 0)).await.unwrap();
    let addr = blackhole.local_addr().unwrap();
    let base = free_base(35000);
    let identity = client().tunnel();
    let mut pending = Box::pin(ClientBridge::connect_bound_auto(
        &identity,
        client_config(addr, base),
        transcript(A, addr, 47989),
    ));
    let mut buf = [0; 2048];
    tokio::select! {
        r = blackhole.recv_from(&mut buf) => assert_eq!(r.unwrap().0, 1200),
        _ = &mut pending => panic!("premature handshake completion"),
    }
    drop(pending);
    assert_eq!(free_base(base), base);
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (server, permit) = listen(B, 47989, &sidecar).await;
    let addr = server.local_addr();
    let locked = Identity::from_platform_client(client().cert_der.clone().into(), |_| {
        Err(std::io::ErrorKind::PermissionDenied.into())
    });
    let denied = ClientBridge::connect_bound_auto(
        &locked,
        client_config(addr, base),
        transcript(B, addr, 47989),
    )
    .await;
    assert!(matches!(denied, Err(TunnelError::Identity)));
    assert_eq!(free_base(base), base);
    let viewer = ClientBridge::connect_bound_auto(
        &identity,
        client_config(addr, base),
        transcript(B, addr, 47989),
    )
    .await
    .unwrap();
    permit.send(false).unwrap();
    timeout(LIMIT, viewer.wait_closed()).await.unwrap();
    assert_eq!(viewer.close_reason(), Some(TunnelError::Revoked));
    server.shutdown().await;
}

#[tokio::test]
async fn binding_rejects_changed_identity_address_and_revoked_permit() {
    use TunnelError::{Binding, Identity, Revoked};
    let socket = StdUdpSocket::bind((IP, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    let base = free_base(21500);
    let wrong_client = ClientBridge::connect_bound(
        &host().tunnel(),
        client_config(addr, base),
        transcript(A, addr, 47989),
    )
    .await;
    assert!(matches!(wrong_client, Err(Identity)));
    let wrong_endpoint = ClientBridge::connect_bound(
        &client().tunnel(),
        client_config((IP, 1).into(), base),
        transcript(A, addr, 47989),
    )
    .await;
    assert!(matches!(wrong_endpoint, Err(Binding)));
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (permit, rx) = watch::channel(true);
    let changed = HostBridge::start_bound(
        &host().tunnel(),
        host_config(addr, 47990, &sidecar),
        socket.try_clone().unwrap(),
        transcript(A, addr, 47989),
        rx.clone(),
    )
    .await;
    assert!(matches!(changed, Err(Binding)));
    permit.send(false).unwrap();
    permit.send(true).unwrap();
    // A re-authorized device must get a fresh session even if watch coalesces both updates.
    let revoked = HostBridge::start_bound(
        &host().tunnel(),
        host_config(addr, 47989, &sidecar),
        socket,
        transcript(A, addr, 47989),
        rx,
    )
    .await;
    assert!(matches!(revoked, Err(Revoked)));
}

#[tokio::test]
async fn bound_tunnel_forwards_tcp_and_all_datagram_routes_until_revoked() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let host_base = free_base(23000);
    let client_base = free_base(24500);
    let (server, permit) = listen(A, host_base, &sidecar).await;
    assert!(!server.is_ready());
    // A TLS signing failure is terminal for that attempt and cannot consume the host's slot.
    let locked = Identity::from_platform_client(client().cert_der.clone().into(), |_| {
        Err(std::io::ErrorKind::PermissionDenied.into())
    });
    assert!(matches!(
        connect(&locked, A, &server, host_base, client_base).await,
        Err(TunnelError::Identity)
    ));
    assert!(!server.is_ready());
    let viewer = connect(
        &platform_signer::delegated_client(),
        A,
        &server,
        host_base,
        client_base,
    )
    .await
    .unwrap();

    timeout(LIMIT, async {
        let mut local = TcpStream::connect((IP, TcpRoute::Session.port(client_base)))
            .await
            .unwrap();
        local.write_u8(42).await.unwrap();
        let (mut remote, _) = sidecar.accept().await.unwrap();
        assert_eq!(remote.read_u8().await.unwrap(), 42);
        remote.write_u8(99).await.unwrap();
        assert_eq!(local.read_u8().await.unwrap(), 99);
        assert!(server.is_ready());

        assert_eq!(viewer.video_packet_size(), Some(1136));
        video::downlink(&server, host_base, client_base, 1152, false).await;
        for route in [UdpRoute::Control, UdpRoute::Audio] {
            let host = UdpSocket::bind((IP, route.port(host_base))).await.unwrap();
            let player = UdpSocket::bind((IP, 0)).await.unwrap();
            player
                .send_to(b"ping", (IP, route.port(client_base)))
                .await
                .unwrap();
            let mut buf = [0; 32];
            let (n, peer) = host.recv_from(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"ping");
            host.send_to(b"pong", peer).await.unwrap();
            let (n, _) = player.recv_from(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"pong");
        }

        // Revoke while the TCP flow is still active. Neither owner is dropped.
        permit.send(false).unwrap();
        server.wait_closed().await;
        viewer.wait_closed().await;
        assert!(!server.is_ready());
        assert_eq!(server.failure(), Some(TunnelError::Revoked));
        assert_eq!(viewer.close_reason(), Some(TunnelError::Revoked));
        assert_eq!(server.telemetry().tcp_streams_active, 0);
        assert_eq!(viewer.telemetry().tcp_streams_active, 0);
    })
    .await
    .unwrap();
    // A new authorized session must be able to bind all the same local ports immediately.
    let (next_host, _permit) = listen(B, host_base, &sidecar).await;
    // Quinn advertises the full receive window but charges a Bytes object
    // per received DATAGRAM. Recompute both limits on reconnect.
    let addr = next_host.local_addr();
    let mut cfg = client_config(addr, client_base);
    let window = 1068 + size_of::<bytes::Bytes>();
    cfg.tuning.datagram_receive_buffer_size = window;
    let next_client =
        ClientBridge::connect_bound(&client().tunnel(), cfg, transcript(B, addr, host_base))
            .await
            .unwrap();
    assert_eq!(next_client.video_packet_size(), Some(1040));
    timeout(
        LIMIT,
        video::downlink(&next_host, host_base, client_base, 1056, false),
    )
    .await
    .unwrap();
    let downlink = next_host.telemetry().quic.unwrap().max_datagram_size;
    assert_eq!(downlink, window as u32 - 9);
    assert!(next_client.telemetry().quic.unwrap().max_datagram_size > downlink);
    next_client.cancel();
    timeout(LIMIT, next_client.wait_closed()).await.unwrap();
    timeout(LIMIT, next_host.wait_closed()).await.unwrap();
    assert_eq!(next_host.failure(), None);
    next_client.shutdown().await;
    next_host.shutdown().await;
    viewer.shutdown().await;
    server.shutdown().await;
}

// A proxy changes the endpoint address, so use the pinned, unbound entry
// for this path-change test. Paired sessions must reject address substitution.
#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn video_survives_downlink_mtu_black_hole() {
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (base, local) = (free_base(37000), free_base(38500));
    let server = HostBridge::start(
        &host().tunnel(),
        host_config((IP, 0).into(), base, &sidecar),
    )
    .await
    .unwrap();
    let addr = server.local_addr();
    let proxy = UdpSocket::bind((IP, 0)).await.unwrap();
    let target = proxy.local_addr().unwrap();
    let (lower_mtu, limited) = watch::channel(false);
    let relay = tokio::spawn(async move {
        let mut peer = None;
        let mut buf = [0; 65536];
        loop {
            let (n, from) = proxy.recv_from(&mut buf).await.unwrap();
            if from == addr {
                if n > 1200 && *limited.borrow() {
                    continue;
                }
                proxy.send_to(&buf[..n], peer.unwrap()).await.unwrap();
            } else {
                peer = Some(from);
                proxy.send_to(&buf[..n], addr).await.unwrap();
            }
        }
    });
    let viewer = ClientBridge::connect(&client().tunnel(), client_config(target, local))
        .await
        .unwrap();
    assert_eq!(viewer.video_packet_size(), None);
    timeout(LIMIT, async {
        let mut player = TcpStream::connect((IP, TcpRoute::Session.port(local)))
            .await
            .unwrap();
        player.write_u8(42).await.unwrap();
        let (mut sender, _) = sidecar.accept().await.unwrap();
        assert_eq!(sender.read_u8().await.unwrap(), 42);
        let before = server.telemetry().quic.unwrap();
        assert!(before.current_mtu > 1200);
        lower_mtu.send(true).unwrap();
        // Reliable traffic keeps retrying after the large packets disappear.
        sender.write_all(&[42; 4096]).await.unwrap();
        let mut buf = [0; 4096];
        player.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf, [42; 4096]);
        let after = server.telemetry().quic.unwrap();
        let upstream = viewer.telemetry().quic.unwrap();
        eprintln!(
            "downlink MTU {} -> {}, uplink MTU {}",
            before.current_mtu, after.current_mtu, upstream.current_mtu
        );
        assert_eq!(after.current_mtu, 1200);
        assert!(upstream.current_mtu > 1200);
        video::downlink(&server, base, local, 1152, true).await;
    })
    .await
    .unwrap();
    viewer.shutdown().await;
    server.shutdown().await;
    relay.abort();
}
