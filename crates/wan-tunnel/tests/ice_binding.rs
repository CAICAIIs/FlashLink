// SPDX-License-Identifier: GPL-3.0-only
//! Exercise the nominated-socket contract without a native libjuice dependency.
#[path = "common/identity.rs"]
mod identity;
#[cfg(feature = "native-ice")]
#[path = "ice_binding/observed.rs"]
mod observed;
#[cfg(feature = "native-ice")]
#[path = "ice_binding/turn.rs"]
mod turn;
#[path = "common/video.rs"]
mod video;

use flashlink_wan_signaling::{valid_sdp, Envelope};
use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, NominatedIce, PairedSession,
    TcpRoute, TransportTuning, TunnelError, UdpRoute,
};
use identity::{client, host};
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Runtime, UdpPoller};
use std::io::{self, IoSliceMut};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket as StdUdp};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;
use tokio::time::timeout;

const IP: Ipv4Addr = Ipv4Addr::LOCALHOST;
const WAN: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const SESSION: &str = "1234567890abcdef1234567890abcdef";
const BASE: u16 = 47989;

fn ice(port: u16, ufrag: &str) -> String {
    format!(
        "a=ice-ufrag:{ufrag}\r\na=ice-pwd:0123456789abcdefghij+/\r\n\
         a=candidate:1 1 UDP 2130706431 127.0.0.1 {port} typ host\r\n\
         a=end-of-candidates\r\na=ice-options:ice2\r\n"
    )
}

fn sign(op: &str, data: &str) -> Envelope {
    let signer = if op.ends_with("offer") {
        client()
    } else {
        host()
    };
    signer
        .signing
        .sign(
            op,
            host().signing.id(),
            client().signing.id(),
            SESSION,
            data,
        )
        .unwrap()
}

fn verify(offer: &Envelope, answer: &Envelope, base: u16) -> Result<PairedSession, TunnelError> {
    PairedSession::verify_ice_pair(
        offer,
        answer,
        SESSION,
        host().signing.id(),
        client().signing.id(),
        base,
    )
    .map(|(pair, _, _)| pair)
}

#[test]
fn only_the_complete_single_loopback_candidate_is_accepted() {
    let host = ice(43210, "ABcd");
    let srflx = host.replace("typ host", "typ srflx raddr 0.0.0.0 rport 0");
    for valid in [&host, &srflx] {
        assert_eq!(PairedSession::ice_candidate(valid), Ok((IP, 43210).into()));
        assert!(!valid_sdp(
            PairedSession::ice_offer_data(valid).unwrap().as_bytes(),
            true
        ));
    }
    for invalid in [
        host.replace("ABcd", "x\r\na=ice-ufrag:ABcd"),
        host.replace("ABcd", "Ab\0d"),
        host.replace("0123456789", "short"),
        host.replace("1 UDP", "2 TCP"),
        host.replace("2130706431", "4294967296"),
        host.replace("43210", "0"),
        host.replace("43210", "65536"),
        host.replace("43210", "043210"),
        host.replace("127.0.0.1", "localhost"),
        host.replace("127.0.0.1", "192.0.2.1"),
        host.replace("typ host", "typ relay"),
        srflx.replace("0.0.0.0", "203.0.113.1"),
        host.replace(
            "a=end",
            "a=candidate:2 1 UDP 123 127.0.0.1 43211 typ host\r\na=end",
        ),
        host.replace(
            "a=end",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=end",
        ),
        host.replace("\r\n", "\n"),
        format!("{host}a=x-flashlink-client-turn:1\r\n"),
    ] {
        assert_eq!(
            PairedSession::ice_offer_data(&invalid),
            Err(TunnelError::Protocol)
        );
    }
}

#[test]
fn authenticate_before_ice_and_reject_mixed_transcripts() {
    let client_ice = ice(31001, "aBCd");
    let host_ice = ice(31002, "xyz+");
    let offer = sign(
        "offer",
        &PairedSession::ice_offer_data(&client_ice).unwrap(),
    );
    let h = host().signing.id();
    let c = client().signing.id();
    let check = |e: &Envelope| PairedSession::verify_ice_offer(e, SESSION, h, c).map(|_| ());
    assert_eq!(
        PairedSession::verify_ice_offer(&offer, SESSION, h, c),
        Ok(client_ice.as_str())
    );
    assert!(PairedSession::verify_ice_offer(&offer, SESSION, c, h).is_err());
    assert!(PairedSession::verify_ice_offer(&offer, &"a".repeat(32), h, c).is_err());
    assert!(check(&sign("pair-offer", &offer.data)).is_err());
    assert!(check(&sign("offer", PairedSession::OFFER)).is_err());
    assert!(check(&sign("offer", &offer.data.replace("typ host", "typ relay"))).is_err());
    let mut stale = offer.clone();
    stale.time = 0;
    assert_eq!(check(&stale), Err(TunnelError::Identity));
    let mut altered = offer.clone();
    altered.data = altered.data.replace("31001", "31003");
    assert_eq!(check(&altered), Err(TunnelError::Identity));
    let data = PairedSession::ice_answer_data(&offer, &host_ice, BASE).unwrap();
    let answer = sign("answer", &data);
    let (_, a, b) = PairedSession::verify_ice_pair(&offer, &answer, SESSION, h, c, BASE).unwrap();
    assert_eq!((a, b), (client_ice.as_str(), host_ice.as_str()));
    assert!(PairedSession::verify(&offer, &answer, SESSION).is_err());
    let other = sign("offer", &altered.data);
    assert!(verify(&other, &answer, BASE).is_err());
    assert!(verify(&offer, &answer, BASE + 1).is_err());
    assert!(verify(&offer, &sign("pair-answer", &data), BASE).is_err());
    for bad in ["typ relay", "typ host\r\na=x-flashlink-client-turn:1"] {
        assert!(verify(
            &offer,
            &sign("answer", &data.replace("typ host", bad)),
            BASE
        )
        .is_err());
    }
    let mut invalid = answer;
    invalid.data = invalid.data.replace("31002", "31004");
    assert!(matches!(
        verify(&offer, &invalid, BASE),
        Err(TunnelError::Identity)
    ));
}

#[cfg(feature = "native-ice")]
#[test]
fn network_ice_requires_paired_pins_and_an_unmodified_offer_and_answer() {
    use flashlink_wan_signaling::ice::{answer_data, offer_data};
    use flashlink_wan_tunnel::NetworkIce;
    let client_sdp = ice(31001, "aBCd").replace("127.0.0.1", "192.0.2.1");
    let host_sdp = ice(31002, "xyz+")
        .replace("127.0.0.1", "192.0.2.2")
        .replace("0123456789", "9876543210");
    let offer = sign("offer", &offer_data(&client_sdp).unwrap());
    let answer = sign(
        "answer",
        &answer_data(&offer.data, &host_sdp, BASE).unwrap(),
    );
    let h = host().signing.id();
    let c = client().signing.id();
    let check = |o: &Envelope, a: &Envelope, base| {
        NetworkIce::verify(o, a, SESSION, h, c, base).map(|_| ())
    };
    assert_eq!(check(&offer, &answer, BASE), Ok(()));
    assert!(NetworkIce::verify_offer(&offer, SESSION, c, h).is_err());
    assert!(NetworkIce::verify_offer(&offer, &"a".repeat(32), h, c).is_err());
    assert!(verify(&offer, &answer, BASE).is_err());
    assert!(PairedSession::verify(&offer, &answer, SESSION).is_err());
    assert_eq!(check(&offer, &answer, BASE + 1), Err(TunnelError::Binding));
    assert_eq!(
        check(&sign("pair-offer", &offer.data), &answer, BASE),
        Err(TunnelError::Protocol)
    );
    assert_eq!(
        check(&offer, &sign("pair-answer", &answer.data), BASE),
        Err(TunnelError::Protocol)
    );
    let mut altered = offer.clone();
    altered.data = altered.data.replace("31001", "31003");
    assert_eq!(check(&altered, &answer, BASE), Err(TunnelError::Identity));
    assert_eq!(
        check(&sign("offer", &altered.data), &answer, BASE),
        Err(TunnelError::Binding)
    );
    let mut altered = answer.clone();
    altered.data = altered.data.replace("31002", "31004");
    assert_eq!(check(&offer, &altered, BASE), Err(TunnelError::Identity));
}

// Stand in for a completed ICE agent with a pair of already bound sockets.
// The actual libjuice adapter is tested separately by the bench executable.
#[derive(Debug)]
struct Path {
    socket: Arc<dyn AsyncUdpSocket>,
    peer: SocketAddr,
    blackhole: AtomicBool,
}

impl NominatedIce for Path {
    fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }
}

impl AsyncUdpSocket for Path {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.socket.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        assert_eq!(transmit.destination, self.peer);
        assert!(transmit.contents.len() <= 1200);
        if self.blackhole.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.socket.try_send(transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.socket.poll_recv(cx, bufs, meta)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

fn paths() -> (Arc<Path>, Arc<Path>) {
    let socket = || {
        let s = StdUdp::bind((IP, 0)).unwrap();
        s.set_nonblocking(true).unwrap();
        quinn::TokioRuntime.wrap_udp_socket(s).unwrap()
    };
    let h = socket();
    let c = socket();
    let client = c.local_addr().unwrap();
    let host = h.local_addr().unwrap();
    (
        Arc::new(Path {
            socket: h,
            peer: client,
            blackhole: AtomicBool::new(false),
        }),
        Arc::new(Path {
            socket: c,
            peer: host,
            blackhole: AtomicBool::new(false),
        }),
    )
}

fn session(host: &Path, client: &Path, base: u16, ufrag: &str) -> PairedSession {
    let c = ice(client.local_addr().unwrap().port(), ufrag);
    let h = ice(host.local_addr().unwrap().port(), "host");
    let offer = sign("offer", &PairedSession::ice_offer_data(&c).unwrap());
    let answer = sign(
        "answer",
        &PairedSession::ice_answer_data(&offer, &h, base).unwrap(),
    );
    verify(&offer, &answer, base).unwrap()
}

fn host_config(h: &Path, port: u16) -> HostBridgeConfig {
    HostBridgeConfig {
        base_port: BASE,
        bind_addr: h.local_addr().unwrap(),
        sidecar_port: port,
        expected_client_fingerprint: client().signing.id().into(),
        tuning: TransportTuning {
            require_host_loopback_source: StdUdp::bind((WAN, 0)).is_ok(),
            ..Default::default()
        },
    }
}

fn client_config(c: &Path) -> ClientBridgeConfig {
    ClientBridgeConfig {
        // Rejected sessions must never open a local player port. In particular,
        // don't let negative tests probe the positive test's ports in parallel.
        base_port: 31000,
        bind_addr: c.local_addr().unwrap(),
        remote_addr: c.peer,
        expected_host_fingerprint: host().signing.id().into(),
        tuning: Default::default(),
    }
}

#[tokio::test]
async fn reject_changed_nomination_and_cross_transport_before_sending() {
    let (h, c) = paths();
    let (other, _) = paths();
    let pair = || session(&h, &c, BASE, "test");
    let identity = host().tunnel();
    let (_, authorized) = watch::channel(true);
    let revoked =
        HostBridge::start_ice(&identity, host_config(&h, 1), h.clone(), pair(), authorized);
    assert!(matches!(revoked.await, Err(TunnelError::Revoked)));
    let (_lease, authorized) = watch::channel(true);
    let mismatch = HostBridge::start_ice(
        &identity,
        host_config(&other, 1),
        other.clone(),
        pair(),
        authorized,
    );
    assert!(matches!(mismatch.await, Err(TunnelError::Binding)));
    let connect = |path: Arc<Path>, room| async move {
        ClientBridge::connect_ice(&client().tunnel(), client_config(&path), path, room).await
    };
    // The peer still matches, but the sender's own mapping has changed.
    let replaced = Arc::new(Path {
        socket: other.socket.clone(),
        peer: c.peer,
        blackhole: AtomicBool::new(false),
    });
    assert!(matches!(
        connect(replaced, pair()).await,
        Err(TunnelError::Binding)
    ));
    assert!(matches!(
        connect(h.clone(), pair()).await,
        Err(TunnelError::Binding)
    ));
    assert!(matches!(
        ClientBridge::connect_bound(&client().tunnel(), client_config(&c), pair()).await,
        Err(TunnelError::Binding)
    ));
    let offer = sign("offer", PairedSession::OFFER);
    let answer = sign(
        "answer",
        &PairedSession::answer_data(&offer, c.peer, BASE).unwrap(),
    );
    let direct = PairedSession::verify(&offer, &answer, SESSION).unwrap();
    assert!(matches!(
        connect(c, direct).await,
        Err(TunnelError::Binding)
    ));
}

#[tokio::test]
async fn same_pins_and_ports_but_different_signed_ice_credentials_fail_bind() {
    let (h, c) = paths();
    let (_lease, authorized) = watch::channel(true);
    let room = session(&h, &c, BASE, "good");
    let altered = session(&h, &c, BASE, "diff");
    let server = HostBridge::start_ice(&host().tunnel(), host_config(&h, 1), h, room, authorized)
        .await
        .unwrap();
    let result = ClientBridge::connect_ice(&client().tunnel(), client_config(&c), c, altered).await;
    assert!(matches!(result, Err(TunnelError::Binding)));
    timeout(Duration::from_secs(5), server.wait_closed())
        .await
        .unwrap();
    assert_eq!(server.failure(), Some(TunnelError::Binding));
    assert!(!server.is_ready());
    assert_eq!(server.telemetry().tcp_streams_opened, 0);
    server.shutdown().await;
}

// Exercise both directions of the upgrade with real TLS, signed BIND/READY
// and a loss switch below QUIC. Local UDP sends keep succeeding throughout.
async fn check_idle_loss(new_host: bool, new_client: bool, backup: bool, first_port: u16) {
    let (h, c) = paths();
    let (_permit, authorized) = watch::channel(true);
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let mut cfg = host_config(&h, sidecar.local_addr().unwrap().port());
    if new_host {
        cfg.tuning = TransportTuning {
            require_host_loopback_source: cfg.tuning.require_host_loopback_source,
            ..TransportTuning::paired_streaming()
        };
    }
    let mut client_cfg = client_config(&c);
    if backup {
        client_cfg.tuning = TransportTuning::direct_with_backup();
        let tuning = &client_cfg.tuning;
        // Assert the configured budget, independent of scheduling on shared runners.
        assert!(tuning.max_idle_timeout + tuning.keep_alive_interval <= Duration::from_secs(4));
    } else if new_client {
        client_cfg.tuning = TransportTuning::paired_streaming();
    }
    let base = (first_port..first_port + 500)
        .find(|&port| {
            TcpRoute::ALL
                .iter()
                .all(|r| std::net::TcpListener::bind((IP, r.port(port))).is_ok())
                && UdpRoute::ALL
                    .iter()
                    .all(|r| StdUdp::bind((IP, r.port(port))).is_ok())
        })
        .unwrap();
    client_cfg.base_port = base;
    let room = || session(&h, &c, BASE, "live");
    let server = HostBridge::start_ice(&host().tunnel(), cfg, h.clone(), room(), authorized)
        .await
        .unwrap();
    let viewer = ClientBridge::connect_ice(&client().tunnel(), client_cfg, c.clone(), room())
        .await
        .unwrap();
    let cut = |lost| {
        h.blackhole.store(lost, Ordering::Relaxed);
        c.blackhole.store(lost, Ordering::Relaxed);
    };
    let (mut player, mut sender) = timeout(Duration::from_secs(3), async {
        let mut player = TcpStream::connect((IP, TcpRoute::Session.port(base)))
            .await
            .unwrap();
        player.write_u8(1).await.unwrap();
        let (mut sender, _) = sidecar.accept().await.unwrap();
        assert_eq!(sender.read_u8().await.unwrap(), 1);
        (player, sender)
    })
    .await
    .unwrap();
    // Long application silence must not be mistaken for a dead peer.
    tokio::time::sleep(Duration::from_secs(6)).await;
    cut(true);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(viewer.close_reason(), None);
    cut(false);
    timeout(Duration::from_secs(3), async {
        sender.write_u8(2).await.unwrap();
        assert_eq!(player.read_u8().await.unwrap(), 2);
        player.write_u8(3).await.unwrap();
        assert_eq!(sender.read_u8().await.unwrap(), 3);
    })
    .await
    .unwrap();
    let start = std::time::Instant::now();
    cut(true);
    timeout(Duration::from_secs(11), viewer.wait_closed())
        .await
        .unwrap();
    assert_eq!(viewer.close_reason(), Some(TunnelError::Timeout));
    let elapsed = start.elapsed();
    eprintln!(
        "new_host={new_host} new_client={new_client} backup={backup} failure_ms={}",
        elapsed.as_millis()
    );
    assert!(elapsed >= Duration::from_secs(if backup { 3 } else { 4 }));
    viewer.shutdown().await;
    server.shutdown().await;
}

#[tokio::test]
async fn paired_idle_survives_short_loss_and_detects_a_dead_path_with_either_peer_upgraded() {
    tokio::join!(
        check_idle_loss(true, true, false, 21600),
        check_idle_loss(true, false, false, 22200),
        check_idle_loss(false, true, false, 22800),
        check_idle_loss(true, true, true, 23400),
        check_idle_loss(false, true, true, 24000)
    );
}

#[tokio::test]
async fn nominated_sockets_carry_tcp_and_bounded_udp_until_revocation() {
    let (h, c) = paths();
    let (permit, authorized) = watch::channel(true);
    let sidecar = TcpListener::bind((IP, 0)).await.unwrap();
    let (base, sink) = (27000..28000)
        .find_map(|base| {
            StdUdp::bind((IP, UdpRoute::Video.port(base))).ok()?;
            StdUdp::bind((IP, UdpRoute::Control.port(base)))
                .ok()
                .map(|s| (base, s))
        })
        .unwrap();
    sink.set_nonblocking(true).unwrap();
    let sink = UdpSocket::from_std(sink).unwrap();
    let mut cfg = host_config(&h, sidecar.local_addr().unwrap().port());
    cfg.base_port = base;
    let source = if cfg.tuning.require_host_loopback_source {
        WAN
    } else {
        IP
    };
    let mut viewer_cfg = client_config(&c);
    let local_base = (29500..30500)
        .find(|&base| {
            TcpRoute::ALL
                .iter()
                .all(|r| std::net::TcpListener::bind((IP, r.port(base))).is_ok())
                && UdpRoute::ALL
                    .iter()
                    .all(|r| StdUdp::bind((IP, r.port(base))).is_ok())
        })
        .unwrap();
    viewer_cfg.base_port = local_base;
    let room = || session(&h, &c, base, "test");
    let server = HostBridge::start_ice(&host().tunnel(), cfg, h.clone(), room(), authorized)
        .await
        .unwrap();
    assert!(!server.is_ready());
    assert_eq!(server.local_addr(), h.local_addr().unwrap());
    let viewer = ClientBridge::connect_ice(&client().tunnel(), viewer_cfg, c.clone(), room())
        .await
        .unwrap();
    assert_eq!(viewer.connection().remote_address(), c.peer);
    assert_eq!(viewer.video_packet_size(), Some(1136));
    assert_eq!(viewer.telemetry().quic.unwrap().current_mtu, 1200);
    timeout(Duration::from_secs(5), async {
        let mut stream = TcpStream::connect((IP, TcpRoute::Session.port(local_base)))
            .await
            .unwrap();
        stream.write_u8(42).await.unwrap();
        let (mut rx, peer) = sidecar.accept().await.unwrap();
        assert_eq!(peer.ip(), source);
        assert_eq!(rx.read_u8().await.unwrap(), 42);
        assert!(server.is_ready());

        let player = UdpSocket::bind((IP, 0)).await.unwrap();
        let destination = (IP, UdpRoute::Control.port(local_base));
        player.send_to(&[0; 1200], destination).await.unwrap();
        while viewer.telemetry().control.dropped_oversize == 0 {
            tokio::task::yield_now().await;
        }
        player.send_to(b"ping", destination).await.unwrap();
        let mut buffer = [0; 1500];
        let (n, peer) = sink.recv_from(&mut buffer).await.unwrap();
        assert_eq!(peer.ip(), source);
        assert_eq!(&buffer[..n], b"ping");
        sink.send_to(b"pong", peer).await.unwrap();
        let n = player.recv(&mut buffer).await.unwrap();
        assert_eq!(&buffer[..n], b"pong");
        assert_eq!(viewer.telemetry().control.dropped_oversize, 1);
        video::downlink(&server, base, local_base, 1152, true).await;

        permit.send(false).unwrap();
        server.wait_closed().await;
        viewer.wait_closed().await;
        assert_eq!(server.failure(), Some(TunnelError::Revoked));
        assert_eq!(viewer.close_reason(), Some(TunnelError::Revoked));
    })
    .await
    .unwrap();
    viewer.shutdown().await;
    server.shutdown().await;
}
