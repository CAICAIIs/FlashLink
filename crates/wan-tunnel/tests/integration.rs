// SPDX-License-Identifier: GPL-3.0-only
#[path = "common/impairment.rs"]
mod impairment;

use flashlink_wan_tunnel::{
    build_client_config, ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, Identity,
    TcpRoute, TransportTuning, UdpRoute, WIRE_VERSION,
};
use impairment::{NetworkProfile, UdpImpairmentProxy};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

fn generate_identity(cn: &str) -> Identity {
    let cert = rcgen::generate_simple_self_signed(vec![cn.to_string()]).unwrap();
    Identity::from_pem(cert.cert.pem().as_bytes(), cert.key_pair.serialize_pem().as_bytes())
        .unwrap()
}

/// Find a free GameStream base port where all offsets (-8, -5, +9, +10, +11, +21) can bind.
fn find_free_base_port(start: u16) -> u16 {
    let mut candidate = start;
    while candidate < 60000 {
        let tcp_ok = TcpRoute::ALL.iter().all(|r| {
            std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, r.port(candidate))).is_ok()
        });
        let udp_ok = UdpRoute::ALL.iter().all(|r| {
            std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, r.port(candidate))).is_ok()
        });
        if tcp_ok && udp_ok {
            return candidate;
        }
        candidate += 32;
    }
    panic!("no free GameStream base port block found");
}

async fn spawn_tcp_reverse_fixture(port: u16, tag: &'static [u8]) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await.unwrap();
    let actual_port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { break; };
            tokio::spawn(async move {
                let mut body = Vec::new();
                if stream.read_to_end(&mut body).await.is_ok() {
                    body.reverse();
                    let mut reply = Vec::with_capacity(tag.len() + body.len());
                    reply.extend_from_slice(tag);
                    reply.extend_from_slice(&body);
                    let _ = stream.write_all(&reply).await;
                    let _ = stream.shutdown().await;
                }
            });
        }
    });
    (actual_port, handle)
}

async fn spawn_udp_echo_fixture(port: u16, tag: u8) -> tokio::task::JoinHandle<()> {
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).await.unwrap();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok((n, peer)) = sock.recv_from(&mut buf).await else { break; };
            let mut reply = Vec::with_capacity(n + 1);
            reply.push(tag);
            reply.extend_from_slice(&buf[..n]);
            let _ = sock.send_to(&reply, peer).await;
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mutual_fingerprint_auth_rejects_unpaired_peers() {
    let host_id = generate_identity("host.flashlink");
    let client_id = generate_identity("client.flashlink");
    let rogue_id = generate_identity("rogue.flashlink");

    let host_base = find_free_base_port(43100);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, sidecar_task) = spawn_tcp_reverse_fixture(0, b"session").await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    // 1. Rogue client (wrong client certificate) must be rejected by the host.
    let rogue_attempt = ClientBridge::connect(
        &rogue_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await;
    assert!(rogue_attempt.is_err(), "unpaired client cert must be rejected");

    // 2. Client expecting the wrong host fingerprint must reject the host.
    let wrong_host_pin = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: rogue_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await;
    assert!(wrong_host_pin.is_err(), "mismatched host fingerprint must be rejected");

    // 3. Valid paired client succeeds after rejecting rogue attempts.
    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    client.shutdown().await;
    host.shutdown().await;
    sidecar_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_routes_preserve_half_close_and_reject_unknown_routes() {
    let host_id = generate_identity("host.tcp");
    let client_id = generate_identity("client.tcp");

    let host_base = find_free_base_port(43300);
    let client_base = find_free_base_port(host_base + 64);

    let (sidecar_port, t0) = spawn_tcp_reverse_fixture(0, b"session:").await;
    let (_, t1) = spawn_tcp_reverse_fixture(TcpRoute::Https.port(host_base), b"https:").await;
    let (_, t2) = spawn_tcp_reverse_fixture(TcpRoute::Rtsp.port(host_base), b"rtsp:").await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    // Concurrent half-close TCP transfers across all 3 allowlisted routes.
    let checks = [
        (TcpRoute::Session.port(client_base), b"session:".as_slice(), 4096usize),
        (TcpRoute::Https.port(client_base), b"https:".as_slice(), 128 * 1024),
        (TcpRoute::Rtsp.port(client_base), b"rtsp:".as_slice(), 512),
    ];
    let mut handles = Vec::new();
    for (port, tag, size) in checks {
        handles.push(tokio::spawn(async move {
            let payload: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.unwrap();
            stream.write_all(&payload).await.unwrap();
            stream.shutdown().await.unwrap(); // Half-close write side before reading reply.
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).await.unwrap();
            let mut expected = Vec::with_capacity(tag.len() + payload.len());
            expected.extend_from_slice(tag);
            expected.extend(payload.into_iter().rev());
            assert_eq!(reply, expected, "TCP half-close mismatch on port {port}");
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // Open a raw QUIC stream with an invalid route ID and confirm host rejects it.
    let (mut bad_send, mut bad_recv) = client.connection().open_bi().await.unwrap();
    bad_send.write_all(&[WIRE_VERSION, 99]).await.unwrap();
    let _ = bad_send.finish();
    let _ = bad_recv.read_to_end(16).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let host_stats = host.telemetry();
    assert!(host_stats.tcp_streams_opened >= 3);
    assert!(host_stats.tcp_streams_rejected >= 1);

    client.shutdown().await;
    host.shutdown().await;
    t0.abort();
    t1.abort();
    t2.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn udp_routes_preserve_boundaries_and_prioritize_control_under_video_burst() {
    let host_id = generate_identity("host.udp");
    let client_id = generate_identity("client.udp");

    let host_base = find_free_base_port(43500);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

    // Host-side fixtures:
    // - Video (+9): bursts 60fps * 60 pkts/frame * 1150B (~33 Mbps) after receiving "go"
    // - Control (+10) & Audio (+11): echo with route tag
    let video_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base)))
        .await
        .unwrap();
    let video_fixture = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        let Ok((_, peer)) = video_sock.recv_from(&mut buf).await else { return; };
        let start = Instant::now();
        let mut pkt = vec![0xABu8; 1150];
        for frame in 0u32..90 {
            for idx in 0u32..60 {
                let seq = frame * 60 + idx;
                pkt[..4].copy_from_slice(&seq.to_be_bytes());
                let _ = video_sock.send_to(&pkt, peer).await;
            }
            let next_frame = start + Duration::from_nanos(((frame + 1) as u64) * 16_666_667);
            tokio::time::sleep_until(tokio::time::Instant::from_std(next_frame)).await;
        }
    });
    let control_fixture = spawn_udp_echo_fixture(UdpRoute::Control.port(host_base), 10).await;
    let audio_fixture = spawn_udp_echo_fixture(UdpRoute::Audio.port(host_base), 11).await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    // Start video burst on client (+9).
    let client_video = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_video
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(client_base)))
        .await
        .unwrap();
    // Send trigger twice to avoid a 1% random drop on the single trigger datagram.
    client_video.send(b"go").await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    client_video.send(b"go").await.unwrap();

    let video_rx_task = tokio::spawn(async move {
        let mut received = 0u32;
        let mut buf = vec![0u8; 2048];
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && received < 90 * 60 {
            match tokio::time::timeout(Duration::from_millis(250), client_video.recv(&mut buf)).await {
                Ok(Ok(1150)) => received += 1,
                _ => break,
            }
        }
        received
    });

    // Concurrently send 50 Control RTT pings (+10) and 50 Audio packets (+11).
    let client_ctrl = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_ctrl
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(client_base)))
        .await
        .unwrap();
    let client_audio = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_audio
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Audio.port(client_base)))
        .await
        .unwrap();

    let mut rtts_ms = Vec::new();
    let mut audio_ok = 0u32;
    let mut ctrl_buf = [0u8; 256];
    let mut audio_buf = [0u8; 512];
    for seq in 0u32..50 {
        let t0 = Instant::now();
        let mut ping = [0u8; 32];
        ping[..4].copy_from_slice(&seq.to_be_bytes());
        client_ctrl.send(&ping).await.unwrap();
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), client_ctrl.recv(&mut ctrl_buf)).await {
            assert_eq!(n, 33);
            assert_eq!(ctrl_buf[0], 10);
            assert_eq!(&ctrl_buf[1..5], &seq.to_be_bytes());
            rtts_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        let audio_payload = vec![0x5Au8; 160];
        client_audio.send(&audio_payload).await.unwrap();
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), client_audio.recv(&mut audio_buf)).await {
            if n == 161 && audio_buf[0] == 11 {
                audio_ok += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let video_received = video_rx_task.await.unwrap();
    rtts_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95 = rtts_ms[(rtts_ms.len() * 95 / 100).min(rtts_ms.len() - 1)];

    assert!(video_received >= (90 * 60 * 95) / 100, "video received {video_received}/5400");
    assert_eq!(rtts_ms.len(), 50, "all control probes must arrive");
    assert_eq!(audio_ok, 50, "all audio packets must arrive");
    assert!(p95 < 25.0, "loopback control RTT P95 should stay low under burst, got {p95:.2}ms");

    let tel = client.telemetry();
    assert!(tel.quic.as_ref().unwrap().max_datagram_size >= 1151);

    client.shutdown().await;
    host.shutdown().await;
    video_fixture.abort();
    control_fixture.abort();
    audio_fixture.abort();
    t_sidecar.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn weak_network_bbr_preserves_control_rtt_and_video_delivery() {
    let host_id = generate_identity("host.weak");
    let client_id = generate_identity("client.weak");

    let host_base = find_free_base_port(43700);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

    let video_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base)))
        .await
        .unwrap();
    let video_fixture = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        let Ok((_, peer)) = video_sock.recv_from(&mut buf).await else { return; };
        let start = Instant::now();
        let mut pkt = vec![0xCDu8; 1100];
        // ~18 Mbps for 2 seconds (60 fps * 34 pkts * 1100B)
        for frame in 0u32..120 {
            for idx in 0u32..34 {
                let seq = frame * 34 + idx;
                pkt[..4].copy_from_slice(&seq.to_be_bytes());
                let _ = video_sock.send_to(&pkt, peer).await;
            }
            let next_frame = start + Duration::from_nanos(((frame + 1) as u64) * 16_666_667);
            tokio::time::sleep_until(tokio::time::Instant::from_std(next_frame)).await;
        }
    });
    let control_fixture = spawn_udp_echo_fixture(UdpRoute::Control.port(host_base), 10).await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    // Simulate realistic cross-WAN cellular/broadband link: 30ms RTT, ±2ms jitter, 1% random loss.
    let proxy = UdpImpairmentProxy::start(
        host.local_addr(),
        NetworkProfile {
            one_way_delay: Duration::from_millis(15),
            jitter: Duration::from_millis(2),
            loss_rate: 0.01,
            bandwidth_kbps: None,
            seed: 42,
        },
    )
    .await
    .unwrap();

    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: proxy.client_facing_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let client_video = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_video
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(client_base)))
        .await
        .unwrap();
    // Send trigger twice to avoid a 1% random drop on the single trigger datagram.
    client_video.send(b"go").await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    client_video.send(b"go").await.unwrap();

    let video_rx_task = tokio::spawn(async move {
        let mut received = 0u32;
        let mut buf = vec![0u8; 2048];
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && received < 120 * 34 {
            match tokio::time::timeout(Duration::from_millis(350), client_video.recv(&mut buf)).await {
                Ok(Ok(1100)) => received += 1,
                _ => break,
            }
        }
        received
    });

    let client_ctrl = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_ctrl
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(client_base)))
        .await
        .unwrap();
    let mut rtts_ms = Vec::new();
    let mut ctrl_buf = [0u8; 128];
    for seq in 0u32..40 {
        let t0 = Instant::now();
        client_ctrl.send(&seq.to_be_bytes()).await.unwrap();
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(180), client_ctrl.recv(&mut ctrl_buf)).await {
            if n == 5 && ctrl_buf[0] == 10 && ctrl_buf[1..5] == seq.to_be_bytes() {
                rtts_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let video_received = video_rx_task.await.unwrap();
    let link_rtt_ms = client
        .telemetry()
        .quic
        .as_ref()
        .map(|q| q.rtt_us as f64 / 1000.0)
        .unwrap_or(30.0);
    rtts_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = rtts_ms[rtts_ms.len() / 2];

    // With 1% random loss, expect >90% video delivery and control median RTT close to the
    // measured QUIC path RTT (accounting for OS timer granularity in the in-process proxy,
    // e.g. Windows' default 15.6ms timer tick rounding 15ms one-way sleeps to ~31ms).
    assert!(video_received >= (120 * 34 * 90) / 100, "weak-net video received {video_received}/4080");
    assert!(rtts_ms.len() >= 35, "control received {}/40", rtts_ms.len());
    assert!(
        p50 <= link_rtt_ms + 25.0 && p50 < 120.0,
        "control P50 RTT ({p50:.2}ms) should stay within 25ms of measured path RTT ({link_rtt_ms:.2}ms)"
    );

    client.shutdown().await;
    proxy.shutdown().await;
    host.shutdown().await;
    video_fixture.abort();
    control_fixture.abort();
    t_sidecar.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_bridge_signals_session_end_and_clears_active_connection() {
    let host_id = generate_identity("host.close");
    let client_id = generate_identity("client.close");

    let host_base = find_free_base_port(43900);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: host.local_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    assert!(!host.is_closed());
    assert!(host.telemetry().quic.is_some());

    client.shutdown().await;
    tokio::time::timeout(Duration::from_secs(2), host.wait_closed())
        .await
        .expect("host must observe client disconnect promptly");
    assert!(host.is_closed());
    assert!(host.telemetry().quic.is_none());

    host.shutdown().await;
    t_sidecar.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn congested_link_drops_stale_video_and_preserves_control_priority() {
    let host_id = generate_identity("host.cong");
    let client_id = generate_identity("client.cong");

    let host_base = find_free_base_port(44000);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

    let video_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base)))
        .await
        .unwrap();
    let video_fixture = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        let Ok((_, peer)) = video_sock.recv_from(&mut buf).await else { return; };
        let start = Instant::now();
        let mut pkt = vec![0xEFu8; 1100];
        // Push ~30 Mbps into a 10 Mbps link to exercise stale-video head dropping.
        for frame in 0u32..90 {
            for idx in 0u32..57 {
                let seq = frame * 57 + idx;
                pkt[..4].copy_from_slice(&seq.to_be_bytes());
                let _ = video_sock.send_to(&pkt, peer).await;
            }
            let next_frame = start + Duration::from_nanos(((frame + 1) as u64) * 16_666_667);
            tokio::time::sleep_until(tokio::time::Instant::from_std(next_frame)).await;
        }
    });
    let control_fixture = spawn_udp_echo_fixture(UdpRoute::Control.port(host_base), 10).await;

    let host = HostBridge::start(
        &host_id,
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            expected_client_fingerprint: client_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let proxy = UdpImpairmentProxy::start(
        host.local_addr(),
        NetworkProfile {
            one_way_delay: Duration::from_millis(15),
            jitter: Duration::from_millis(2),
            loss_rate: 0.0,
            bandwidth_kbps: Some(10_000),
            seed: 77,
        },
    )
    .await
    .unwrap();

    let client = ClientBridge::connect(
        &client_id,
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            remote_addr: proxy.client_facing_addr(),
            expected_host_fingerprint: host_id.fingerprint().to_string(),
            tuning: TransportTuning::default(),
        },
    )
    .await
    .unwrap();

    let client_video = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_video
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(client_base)))
        .await
        .unwrap();
    client_video.send(b"go").await.unwrap();

    let video_rx_task = tokio::spawn(async move {
        let mut received = 0u32;
        let mut buf = vec![0u8; 2048];
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(300), client_video.recv(&mut buf)).await {
                Ok(Ok(1100)) => received += 1,
                _ => break,
            }
        }
        received
    });

    let client_ctrl = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_ctrl
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(client_base)))
        .await
        .unwrap();
    let mut ctrl_ok = 0u32;
    let mut ctrl_buf = [0u8; 64];
    for seq in 0u32..30 {
        client_ctrl.send(&seq.to_be_bytes()).await.unwrap();
        if let Ok(Ok(5)) = tokio::time::timeout(Duration::from_millis(200), client_ctrl.recv(&mut ctrl_buf)).await {
            if ctrl_buf[0] == 10 {
                ctrl_ok += 1;
            }
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    let video_rx = video_rx_task.await.unwrap();
    let host_tel = host.telemetry();
    let total_video_drops =
        host_tel.video.dropped_congestion + host_tel.video.dropped_queue_full;
    assert!(video_rx > 0, "video must still deliver frames under congestion");
    assert!(
        total_video_drops > 0,
        "congested 30Mbps->10Mbps link must record early video drops in telemetry"
    );
    assert!(ctrl_ok >= 15, "control probes must continue flowing under 3x video overload, got {ctrl_ok}/30");

    client.shutdown().await;
    proxy.shutdown().await;
    host.shutdown().await;
    video_fixture.abort();
    control_fixture.abort();
    t_sidecar.abort();
}

#[test]
fn client_config_rejects_bad_mtu() {
    let id = generate_identity("mtu.test");
    let tuning = TransportTuning {
        min_mtu: 1000,
        ..Default::default()
    };
    assert!(build_client_config(&id, id.fingerprint(), &tuning).is_err());
    let tuning2 = TransportTuning {
        initial_mtu: 1199,
        ..Default::default()
    };
    assert!(build_client_config(&id, id.fingerprint(), &tuning2).is_err());
    // Ensure Arc unused import warning doesn't occur.
    let _ = Arc::new(0u8);
}
