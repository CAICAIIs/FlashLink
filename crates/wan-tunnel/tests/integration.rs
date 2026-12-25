// SPDX-License-Identifier: GPL-3.0-only
#[path = "common/impairment.rs"]
mod impairment;

use flashlink_wan_tunnel::{
    build_client_config, ClientBridge, ClientBridgeConfig, HostBridge, HostBridgeConfig, Identity,
    TcpRoute, TransportTuning, UdpRoute, WIRE_VERSION,
};
use impairment::{NetworkProfile, UdpImpairmentProxy};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::{sleep_until, timeout, timeout_at, Instant};

fn generate_identity(cn: &str) -> Identity {
    let cert = rcgen::generate_simple_self_signed(vec![cn.to_string()]).unwrap();
    Identity::from_pem(
        cert.cert.pem().as_bytes(),
        cert.key_pair.serialize_pem().as_bytes(),
    )
    .unwrap()
}

/// Find a free GameStream base port where all offsets (-8, -5, +9, +10, +11, +21) can bind.
fn find_free_base_port(start: u16) -> u16 {
    let mut candidate = start;
    while candidate < 60000 {
        let tcp_ok = TcpRoute::ALL
            .iter()
            .all(|r| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, r.port(candidate))).is_ok());
        let udp_ok = UdpRoute::ALL
            .iter()
            .all(|r| std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, r.port(candidate))).is_ok());
        if tcp_ok && udp_ok {
            return candidate;
        }
        candidate += 32;
    }
    panic!("no free GameStream base port block found");
}

async fn spawn_tcp_reverse_fixture(
    port: u16,
    tag: &'static [u8],
) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let actual_port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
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
            let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
                break;
            };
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
    assert!(
        rogue_attempt.is_err(),
        "unpaired client cert must be rejected"
    );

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
    assert!(
        wrong_host_pin.is_err(),
        "mismatched host fingerprint must be rejected"
    );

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
        (
            TcpRoute::Session.port(client_base),
            b"session:".as_slice(),
            4096usize,
        ),
        (
            TcpRoute::Https.port(client_base),
            b"https:".as_slice(),
            128 * 1024,
        ),
        (TcpRoute::Rtsp.port(client_base), b"rtsp:".as_slice(), 512),
    ];
    let mut handles = Vec::new();
    for (port, tag, size) in checks {
        handles.push(tokio::spawn(async move {
            let payload: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .unwrap();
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

// Run one timed load at a time on a single Tokio scheduler. Otherwise
// independent video bursts and oversubscribed worker pools can starve
// the test's probe clock on small runners. Within each case both peers,
// media, control and any impairment proxy still run concurrently.
static VIDEO_MEASUREMENT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The source and receiver share a wall clock. Confirm the unreliable trigger
/// arrived before starting the video clock or scheduling any control probes.
struct VideoBurst {
    start: Instant,
    end: Instant,
    received: tokio::task::JoinHandle<usize>,
}

impl VideoBurst {
    async fn start(
        host_base: u16,
        client_base: u16,
        frames: u32,
        per_frame: u32,
        size: usize,
    ) -> Self {
        let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base)))
            .await
            .unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        // An entire burst may arrive before the receiver gets scheduled.
        socket2::SockRef::from(&client)
            .set_recv_buffer_size(1024 * 1024)
            .unwrap();
        client
            .connect((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(client_base)))
            .await
            .unwrap();

        let peer = timeout(Duration::from_secs(2), async {
            let mut buf = [0; 64];
            loop {
                client.send(b"go").await.unwrap();
                if let Ok(result) =
                    timeout(Duration::from_millis(100), host.recv_from(&mut buf)).await
                {
                    let (n, peer) = result.unwrap();
                    assert_eq!(&buf[..n], b"go");
                    break peer;
                }
            }
        })
        .await
        .expect("video trigger never reached the source");

        let frame_time = Duration::from_nanos(16_666_667);
        let start = Instant::now();
        let end = start + frame_time * frames;
        let received = tokio::spawn(async move {
            let send = async {
                let mut pkt = vec![0xAB; size];
                for frame in 0..frames {
                    if frame > 0 {
                        sleep_until(start + frame_time * frame).await;
                    }
                    for idx in 0..per_frame {
                        let seq = frame * per_frame + idx;
                        pkt[..4].copy_from_slice(&seq.to_be_bytes());
                        host.send_to(&pkt, peer).await.unwrap();
                    }
                }
            };
            let receive = async {
                let mut seen = vec![false; (frames * per_frame) as usize];
                let mut buf = [0; 2048];
                let mut count = 0;
                let drain_end = end + Duration::from_millis(500);
                while let Ok(result) = timeout_at(drain_end, client.recv(&mut buf)).await {
                    assert_eq!(result.unwrap(), size);
                    let seq = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
                    if !seen[seq] {
                        seen[seq] = true;
                        count += 1;
                        if count == seen.len() {
                            break;
                        }
                    }
                }
                count
            };
            tokio::join!(send, receive).1
        });
        Self {
            start,
            end,
            received,
        }
    }

    /// Send on an absolute schedule, independently of whether earlier replies arrived.
    async fn probe_rtts(
        &self,
        base: u16,
        route: UdpRoute,
        size: usize,
        count: usize,
        interval_ms: u64,
    ) -> Vec<f64> {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        sock.connect((Ipv4Addr::LOCALHOST, route.port(base)))
            .await
            .unwrap();

        let send = async {
            let mut sent = Vec::with_capacity(count);
            let mut packet = vec![0x5A; size];
            for seq in 0..count {
                sleep_until(self.start + Duration::from_millis(100 + seq as u64 * interval_ms))
                    .await;
                packet[..4].copy_from_slice(&(seq as u32).to_be_bytes());
                sent.push(Instant::now());
                sock.send(&packet).await.unwrap();
            }
            sent
        };
        let receive = async {
            let mut arrivals = vec![None; count];
            let mut buf = [0; 512];
            while let Ok(result) = timeout_at(self.end, sock.recv(&mut buf)).await {
                assert_eq!(result.unwrap(), size + 1);
                assert_eq!(buf[0], route.offset() as u8);
                let seq = u32::from_be_bytes(buf[1..5].try_into().unwrap()) as usize;
                arrivals[seq].get_or_insert_with(Instant::now);
            }
            arrivals
        };
        let (sent, arrivals) = tokio::join!(send, receive);
        timely_rtts(&sent, &arrivals, self.end)
    }
}

fn timely_rtts(sent: &[Instant], arrivals: &[Option<Instant>], end: Instant) -> Vec<f64> {
    let mut rtts = Vec::new();
    for (&start, &arrival) in sent.iter().zip(arrivals) {
        if let Some(at) = arrival {
            if (start..end).contains(&at) && at - start <= Duration::from_millis(200) {
                rtts.push((at - start).as_secs_f64() * 1000.0);
            }
        }
    }
    rtts.sort_by(f64::total_cmp);
    rtts
}

#[test]
fn idle_and_timed_out_replies_cannot_mask_a_control_outage() {
    let start = Instant::now();
    let end = start + Duration::from_millis(1500);
    let sent = [start, start, end - Duration::from_millis(10), end];
    let arrivals = [
        None,
        Some(start + Duration::from_millis(201)),
        Some(end),
        Some(end + Duration::from_millis(1)),
    ];
    assert!(timely_rtts(&sent, &arrivals, end).is_empty());
}

#[tokio::test]
async fn udp_routes_preserve_boundaries_and_prioritize_control_under_video_burst() {
    let _measurement = VIDEO_MEASUREMENT.lock().await;
    let host_id = generate_identity("host.udp");
    let client_id = generate_identity("client.udp");

    let host_base = find_free_base_port(43500);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

    // Host-side fixtures:
    // - Video (+9): bursts 60fps * 60 pkts/frame * 1150B (~33 Mbps) after receiving "go"
    // - Control (+10) & Audio (+11): echo with route tag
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

    let video = VideoBurst::start(host_base, client_base, 90, 60, 1150).await;
    let (rtts_ms, audio) = tokio::join!(
        video.probe_rtts(client_base, UdpRoute::Control, 32, 50, 20),
        video.probe_rtts(client_base, UdpRoute::Audio, 160, 50, 20)
    );
    let video_received = video.received.await.unwrap();
    assert!(
        video_received >= (90 * 60 * 95) / 100,
        "video received {video_received}/5400, host {:?}, client {:?}",
        host.telemetry().video,
        client.telemetry().video
    );
    assert_eq!(rtts_ms.len(), 50, "all control probes must arrive");
    assert_eq!(audio.len(), 50, "all audio packets must arrive");
    let p95 = rtts_ms[rtts_ms.len() * 95 / 100];
    assert!(
        p95 < 25.0,
        "loopback control RTT P95 should stay low under burst, got {p95:.2}ms"
    );

    let tel = host.telemetry();
    assert!(tel.quic.as_ref().unwrap().max_datagram_size >= 1151);
    for peer in [tel, client.telemetry()] {
        for queue in [&peer.control, &peer.audio] {
            assert!(queue.peak_queued_packets > 0);
            assert!(queue.max_queue_wait_us > 0);
        }
        let metrics = peer.path_metrics(peer.quic.as_ref().unwrap());
        assert!(metrics.contains(&format!(
            " control_wait_us={} ",
            peer.control.max_queue_wait_us
        )));
        assert!(metrics.contains(&format!(" audio_wait_us={} ", peer.audio.max_queue_wait_us)));
    }

    client.shutdown().await;
    host.shutdown().await;
    control_fixture.abort();
    audio_fixture.abort();
    t_sidecar.abort();
}

#[tokio::test]
async fn weak_network_bbr_preserves_control_rtt_and_video_delivery() {
    let _measurement = VIDEO_MEASUREMENT.lock().await;
    let host_id = generate_identity("host.weak");
    let client_id = generate_identity("client.weak");

    let host_base = find_free_base_port(43700);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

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

    // ~18 Mbps for 2 seconds (60 fps * 34 pkts * 1100B).
    let video = VideoBurst::start(host_base, client_base, 120, 34, 1100).await;
    let rtts_ms = video
        .probe_rtts(client_base, UdpRoute::Control, 4, 40, 40)
        .await;
    let video_received = video.received.await.unwrap();
    let link_rtt_ms = client
        .telemetry()
        .quic
        .as_ref()
        .map(|q| q.rtt_us as f64 / 1000.0)
        .unwrap_or(30.0);

    // With 1% random loss, expect >90% video delivery and control median RTT close to the
    // measured QUIC path RTT (accounting for OS timer granularity in the in-process proxy,
    // e.g. Windows' default 15.6ms timer tick rounding 15ms one-way sleeps to ~31ms).
    assert!(
        video_received >= (120 * 34 * 90) / 100,
        "weak-net video received {video_received}/4080, host {:?}, client {:?}",
        host.telemetry().video,
        client.telemetry().video
    );
    assert!(rtts_ms.len() >= 35, "control received {}/40", rtts_ms.len());
    let p50 = rtts_ms[rtts_ms.len() / 2];
    assert!(
        p50 <= link_rtt_ms + 25.0 && p50 < 120.0,
        "control P50 RTT ({p50:.2}ms) should stay within 25ms of measured path RTT ({link_rtt_ms:.2}ms)"
    );

    client.shutdown().await;
    proxy.shutdown().await;
    host.shutdown().await;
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
    assert!(host.final_path().is_none());

    client.shutdown().await;
    tokio::time::timeout(Duration::from_secs(2), host.wait_closed())
        .await
        .expect("host must observe client disconnect promptly");
    assert!(host.is_closed());
    assert!(host.telemetry().quic.is_none());
    let path = host
        .final_path()
        .expect("capture path before releasing socket");
    let metrics = host.telemetry().path_metrics(path);
    assert!(metrics.starts_with("family=ipv4 mtu="));
    assert!(metrics.contains(" control_drop=0 audio_drop=0"));
    assert!(!metrics.contains("127.0.0.1"));

    host.shutdown().await;
    t_sidecar.abort();
}

#[tokio::test]
async fn congested_link_sheds_video_and_preserves_control_priority() {
    let _measurement = VIDEO_MEASUREMENT.lock().await;
    let host_id = generate_identity("host.cong");
    let client_id = generate_identity("client.cong");

    let host_base = find_free_base_port(44000);
    let client_base = find_free_base_port(host_base + 64);
    let (sidecar_port, t_sidecar) = spawn_tcp_reverse_fixture(0, b"s").await;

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

    // 30 Mbps into a 10 Mbps link. Probe at 50 Hz during the video burst,
    // leaving time for the last reply before the source goes idle.
    let video = VideoBurst::start(host_base, client_base, 90, 57, 1100).await;
    let rtts = video
        .probe_rtts(client_base, UdpRoute::Control, 4, 50, 20)
        .await;
    let video_rx = video.received.await.unwrap();
    let drops = host.telemetry().video;
    assert!(drops.peak_queued_packets > 0);
    assert!(drops.max_queue_wait_us > 0);
    assert!(
        video_rx > 0,
        "video must still deliver packets under congestion"
    );
    assert!(
        drops.dropped_expired + drops.dropped_queue_full > 0,
        "congested 30Mbps->10Mbps link must shed video in the local queue"
    );
    assert!(
        rtts.len() >= 25,
        "only {}/50 control probes returned within 200ms during 3x overload",
        rtts.len()
    );

    client.shutdown().await;
    proxy.shutdown().await;
    host.shutdown().await;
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
}
