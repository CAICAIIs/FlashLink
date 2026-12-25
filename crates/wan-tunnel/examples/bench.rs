// SPDX-License-Identifier: GPL-3.0-only
//! Reproducible GameStream WAN transport benchmark harness (RFC #120).
//!
//! Runs an identical multi-route workload (bursty 60fps video + 50Hz control RTT probes +
//! 50Hz audio packets) over either `crates/wan-tunnel` (BBR / Cubic / NewReno) or an
//! external legacy `wan_bridge` binary, optionally through a deterministic UDP impairment proxy.
//! `--burst-factor N` multiplies the first frame each second at constant total bytes.
//! `--frame-deadline-ms` measures complete frame delivery from source generation.
//! `--dip-kbps N` lowers the rate in the middle third for wan-tunnel or legacy-bridge.
//! `--video-step SEC:MBPS` replays a source rate change during the dip until the run ends.
//! `--probe-diagnostics` adds scheduling delays and QUIC route counters.
//! `--workers N` fixes the benchmark worker count for scheduler comparisons.

#[cfg(flashlink_ice_lab)]
mod ice_lab;
#[path = "../tests/common/identity.rs"]
mod identity;
#[path = "../tests/common/impairment.rs"]
mod impairment;
#[path = "bench/legacy.rs"]
mod legacy;
#[path = "bench/probes.rs"]
mod probes;
#[path = "bench/recovery.rs"]
mod recovery;
#[path = "bench/video.rs"]
mod video;

use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, CongestionControl, HostBridge, HostBridgeConfig, Identity,
    PairedSession, RouteSnapshot, TcpRoute, TransportTuning, UdpRoute, MAX_UDP_DATAGRAM,
};
use impairment::{NetworkProfile, UdpImpairmentProxy};
use rsa::rand_core::{OsRng, RngCore};
use serde::Serialize;
use std::env;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout, timeout_at};

const FPS: u32 = 60;

#[derive(Serialize)]
struct BenchReport {
    target: String,
    congestion_control: String,
    one_way_delay_ms: u64,
    jitter_ms: u64,
    loss_pct: f64,
    bandwidth_kbps: Option<u64>,
    seed: u64,
    burst_factor: u32,
    frame_deadline_ms: u64,
    target_video_mbps: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_step: Option<VideoStep>,
    duration_secs: u64,
    video_packet_bytes: usize,
    video_expected_packets: u32,
    video_sent_packets: u32,
    video_received_packets: u32,
    video_delivery_pct: f64,
    video_goodput_mbps: f64,
    video_max_gap_ms: f64,
    #[serde(flatten)]
    video: video::Measurements,
    control_sent: u32,
    control_received: u32,
    control_delivery_pct: f64,
    control_rtt_p50_ms: Option<f64>,
    control_rtt_p95_ms: Option<f64>,
    control_rtt_max_ms: Option<f64>,
    audio_sent: u32,
    audio_received: u32,
    audio_delivery_pct: f64,
    audio_rtt_p50_ms: Option<f64>,
    audio_rtt_p95_ms: Option<f64>,
    // Video flows host -> client. The route byte consumes part of the QUIC budget.
    quic_pmtu: Option<u16>,
    quic_max_datagram_size: Option<u32>,
    quic_max_udp_payload_bytes: Option<u32>,
    quic_lost_packets: Option<u64>,
    host_video: Option<RouteSnapshot>,
    client_video_received_packets: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<recovery::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_diagnostics: Option<probes::Report>,
    #[cfg(flashlink_ice_lab)]
    #[serde(flatten)]
    ice: Option<ice_lab::Measurements>,
}

#[derive(Clone, Copy, Serialize)]
struct VideoStep {
    at_secs: u32,
    mbps: f64,
}

struct Args {
    target: String,
    bridge_bin: Option<PathBuf>,
    cc: CongestionControl,
    video_mbps: f64,
    video_step: Option<VideoStep>,
    video_packet_bytes: usize,
    burst_factor: u32,
    frame_deadline_ms: u64,
    seed: u64,
    seconds: u64,
    one_way_ms: u64,
    jitter_ms: u64,
    loss_pct: f64,
    bandwidth_kbps: Option<u64>,
    dip_kbps: Option<u64>,
    dip: impairment::BandwidthDip,
    probe_diagnostics: bool,
    workers: Option<usize>,
}

impl Args {
    fn network_profile(&self) -> Option<NetworkProfile> {
        (self.one_way_ms > 0
            || self.jitter_ms > 0
            || self.loss_pct > 0.0
            || self.bandwidth_kbps.is_some())
        .then(|| NetworkProfile {
            one_way_delay: Duration::from_millis(self.one_way_ms),
            jitter: Duration::from_millis(self.jitter_ms),
            loss_rate: self.loss_pct / 100.0,
            bandwidth_kbps: self.bandwidth_kbps,
            seed: self.seed,
        })
    }

    fn packets_per_frame(&self, mbps: f64) -> u32 {
        let bytes = mbps * 1_000_000.0 / (8.0 * FPS as f64);
        ((bytes / self.video_packet_bytes as f64).round() as u32).max(1)
    }

    fn video_plan(&self) -> video::Plan {
        let plan = video::Plan::new(self.packets_per_frame(self.video_mbps), self.burst_factor);
        match self.video_step {
            Some(step) => plan.with_step(step.at_secs, self.packets_per_frame(step.mbps)),
            None => plan,
        }
    }
}

fn parse_args() -> Args {
    let mut args = Args {
        target: "wan-tunnel".into(),
        bridge_bin: None,
        cc: CongestionControl::Bbr,
        video_mbps: 25.0,
        video_step: None,
        video_packet_bytes: 1120,
        burst_factor: 1,
        frame_deadline_ms: 50,
        seed: 120,
        seconds: 4,
        one_way_ms: 0,
        jitter_ms: 0,
        loss_pct: 0.0,
        bandwidth_kbps: None,
        dip_kbps: None,
        dip: Default::default(),
        probe_diagnostics: false,
        workers: None,
    };
    let mut it = env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut val = || it.next().expect("missing option value");
        match flag.as_str() {
            "--target" => args.target = val(),
            "--bridge-bin" => args.bridge_bin = Some(PathBuf::from(val())),
            "--cc" => {
                args.cc = match val().as_str() {
                    "bbr" => CongestionControl::Bbr,
                    "cubic" => CongestionControl::Cubic,
                    "newreno" => CongestionControl::NewReno,
                    other => panic!("unknown --cc {other}"),
                }
            }
            "--video-mbps" => args.video_mbps = val().parse().unwrap(),
            "--video-step" => {
                let value = val();
                let (at, mbps) = value.split_once(':').expect("--video-step SEC:MBPS");
                args.video_step = Some(VideoStep {
                    at_secs: at.parse().unwrap(),
                    mbps: mbps.parse().unwrap(),
                });
            }
            "--packet-bytes" => args.video_packet_bytes = val().parse().unwrap(),
            "--burst-factor" => args.burst_factor = val().parse().unwrap(),
            "--frame-deadline-ms" => args.frame_deadline_ms = val().parse().unwrap(),
            "--seed" => args.seed = val().parse().unwrap(),
            "--seconds" => args.seconds = val().parse().unwrap(),
            "--one-way-ms" => args.one_way_ms = val().parse().unwrap(),
            "--jitter-ms" => args.jitter_ms = val().parse().unwrap(),
            "--loss-pct" => args.loss_pct = val().parse().unwrap(),
            "--bandwidth-kbps" => args.bandwidth_kbps = Some(val().parse().unwrap()),
            "--dip-kbps" => args.dip_kbps = Some(val().parse().unwrap()),
            "--probe-diagnostics" => args.probe_diagnostics = true,
            "--workers" => args.workers = Some(val().parse().unwrap()),
            other => panic!("unknown flag {other}"),
        }
    }
    assert!(
        (4..=MAX_UDP_DATAGRAM).contains(&args.video_packet_bytes),
        "--packet-bytes must be in 4..={MAX_UDP_DATAGRAM}"
    );
    for rate in [Some(args.video_mbps), args.video_step.map(|s| s.mbps)]
        .into_iter()
        .flatten()
    {
        assert!(rate.is_finite() && rate > 0.0, "invalid video rate");
        let packets = args.packets_per_frame(rate);
        assert!(
            args.seconds > 0 && args.seconds <= u32::MAX as u64 / FPS as u64 / packets as u64,
            "--seconds must be positive and the video packet count must fit in u32"
        );
        assert!(
            (1..FPS).contains(&args.burst_factor) && packets * (FPS - args.burst_factor) >= FPS - 1,
            "--burst-factor must be positive and leave at least one packet per other frame"
        );
    }
    if let Some(step) = args.video_step {
        let third = args.seconds / 3;
        assert!(
            args.dip_kbps.is_some() && (third..2 * third).contains(&u64::from(step.at_secs)),
            "--video-step SEC:MBPS requires a change during --dip-kbps"
        );
    }
    assert!(
        (1..=2000).contains(&args.frame_deadline_ms),
        "--frame-deadline-ms must be positive and fit within the two-second drain interval"
    );
    assert!(
        (0.0..=100.0).contains(&args.loss_pct),
        "--loss-pct must be in 0..=100"
    );
    assert!(
        args.bandwidth_kbps != Some(0),
        "--bandwidth-kbps must be positive"
    );
    assert!(
        args.workers.is_none_or(|n| (1..=4).contains(&n)),
        "--workers must be in 1..=4"
    );
    if let Some(rate) = args.dip_kbps {
        assert!(
            matches!(args.target.as_str(), "wan-tunnel" | "legacy-bridge")
                && args.seconds.is_multiple_of(3)
                && rate > 0
                && args.bandwidth_kbps.is_some_and(|normal| normal > rate),
            "--dip-kbps requires wan-tunnel or legacy-bridge, --seconds divisible by 3, and 0 < dip < bandwidth"
        );
    }
    assert!(
        args.target != "paired-quic" || args.network_profile().is_none(),
        "paired-quic pins the UDP address; use wan-tunnel for proxy tests"
    );
    args
}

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
    panic!("no free port block");
}

fn generate_identity(cn: &str) -> Identity {
    let cert = rcgen::generate_simple_self_signed(vec![cn.to_string()]).unwrap();
    Identity::from_pem(
        cert.cert.pem().as_bytes(),
        cert.key_pair.serialize_pem().as_bytes(),
    )
    .unwrap()
}

// The proxy changes the signed remote endpoint. Exercise the real paired
// entry points on direct loopback only, without relaxing either pin check.
async fn paired(
    base_port: u16,
    client_base: u16,
    sidecar_port: u16,
    tuning: TransportTuning,
) -> io::Result<(HostBridge, ClientBridge, watch::Sender<bool>)> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let bind_addr = socket.local_addr()?;
    let host = &identity::host().signing;
    let viewer = &identity::client().signing;
    let session = format!("{:016x}{:016x}", OsRng.next_u64(), OsRng.next_u64());
    let offer = viewer
        .sign(
            "offer",
            host.id(),
            viewer.id(),
            &session,
            PairedSession::OFFER,
        )
        .map_err(io::Error::other)?;
    let data =
        PairedSession::answer_data(&offer, bind_addr, base_port).map_err(io::Error::other)?;
    let answer = host
        .sign("answer", host.id(), viewer.id(), &session, &data)
        .map_err(io::Error::other)?;
    let verify = || PairedSession::verify(&offer, &answer, &session).map_err(io::Error::other);
    let (permit, authorized) = watch::channel(true);
    let server = HostBridge::start_bound(
        &identity::host().tunnel(),
        HostBridgeConfig {
            base_port,
            sidecar_port,
            bind_addr,
            expected_client_fingerprint: viewer.id().into(),
            tuning: tuning.clone(),
        },
        socket,
        verify()?,
        authorized,
    )
    .await
    .map_err(io::Error::other)?;
    let client = ClientBridge::connect_bound(
        &identity::client().tunnel(),
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: (Ipv4Addr::LOCALHOST, 0).into(),
            remote_addr: bind_addr,
            expected_host_fingerprint: host.id().into(),
            tuning,
        },
        verify()?,
    )
    .await
    .map_err(io::Error::other)?;
    Ok((server, client, permit))
}

fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let idx = (sorted.len().checked_sub(1)? as f64 * p).round() as usize;
    sorted.get(idx).copied()
}

// Both fixtures live in this process. Confirm receipt on the host socket before
// starting any timed traffic, retrying the unreliable trigger on the media path.
async fn video_peer(host: &UdpSocket, client: &UdpSocket) -> io::Result<SocketAddr> {
    timeout(Duration::from_secs(5), async {
        let mut buf = [0; 32];
        loop {
            client.send(b"start").await?;
            if let Ok(result) = timeout(Duration::from_millis(100), host.recv_from(&mut buf)).await
            {
                let (n, peer) = result?;
                if &buf[..n] == b"start" {
                    return Ok(peer);
                }
            }
        }
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "host did not receive video trigger",
        )
    })?
}

// A gap, including one longer than a frame or a network RTT, is part of the
// measurement. Only the absolute drain deadline or a complete set ends it.
async fn receive_unique(
    socket: &UdpSocket,
    size: usize,
    expected: u32,
    deadline: Instant,
    mut on_packet: impl FnMut(&[u8], Instant),
) -> io::Result<(u32, Vec<Option<Instant>>)> {
    let mut arrivals = vec![None; expected as usize];
    let mut received = 0;
    let mut buf = vec![0u8; MAX_UDP_DATAGRAM + 1];
    while received < expected && Instant::now() < deadline {
        let Ok(result) = timeout_at(deadline.into(), socket.recv(&mut buf)).await else {
            break;
        };
        if result? != size {
            continue;
        }
        let seq = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
        if let Some(slot @ None) = arrivals.get_mut(seq) {
            let now = Instant::now();
            *slot = Some(now);
            received += 1;
            on_packet(&buf[..size], now);
        }
    }
    Ok((received, arrivals))
}

async fn echo(socket: UdpSocket) {
    let mut buf = [0u8; 512];
    while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
        let _ = socket.send_to(&buf[..n], peer).await;
    }
}

// Use the same epoch as the video bursts. Encoding the timestamp in the echo
// avoids waiting for a previous reply or contending on a shared timestamp map.
async fn probes<const SIZE: usize>(
    socket: UdpSocket,
    count: u32,
    started: Instant,
    deadline: Instant,
) -> io::Result<(Vec<Option<probes::Reply>>, probes::Timing)> {
    let mut timing = probes::Timing::default();
    let send = async {
        let mut packet = [0u8; SIZE];
        for seq in 0..count {
            let scheduled = probes::scheduled(seq);
            sleep_until((started + scheduled).into()).await;
            packet[..4].copy_from_slice(&seq.to_be_bytes());
            let elapsed = started.elapsed();
            timing.sent(elapsed.saturating_sub(scheduled));
            packet[4..12].copy_from_slice(&(elapsed.as_nanos() as u64).to_be_bytes());
            socket.send(&packet).await?;
        }
        Ok(())
    };
    let mut replies = vec![None; count as usize];
    let mut on_time = 0;
    let recv = receive_unique(&socket, SIZE, count, deadline, |packet, now| {
        let seq = u32::from_be_bytes(packet[..4].try_into().unwrap());
        let nanos = u64::from_be_bytes(packet[4..12].try_into().unwrap());
        on_time += u32::from(probes::on_time(seq, now - started));
        replies[seq as usize] = Some(probes::Reply::new(
            seq,
            Duration::from_nanos(nanos),
            now - started,
        ));
    });
    tokio::try_join!(send, recv)?;
    timing.replies_within_200ms = on_time;
    Ok((replies, timing))
}

async fn client_socket(base: u16, route: UdpRoute) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    socket
        .connect((Ipv4Addr::LOCALHOST, route.port(base)))
        .await?;
    Ok(socket)
}

async fn run_workload(host_base: u16, client_base: u16, args: &Args) -> io::Result<BenchReport> {
    // Keep the load generator's clock resolution independent of whether
    // the bridge requests its Windows timer in this process or a child.
    #[cfg(windows)]
    let _timer = impairment::timer::TimerPeriod::request();
    let total_frames = FPS * args.seconds as u32;
    let plan = args.video_plan();
    let expected_video = plan.packets_before(args.seconds as u32);
    let pkt_bytes = args.video_packet_bytes;

    let host_video =
        UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base))).await?;
    let host_ctrl =
        UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(host_base))).await?;
    let host_audio =
        UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Audio.port(host_base))).await?;
    let client_video = client_socket(client_base, UdpRoute::Video).await?;
    let client_ctrl = client_socket(client_base, UdpRoute::Control).await?;
    let client_audio = client_socket(client_base, UdpRoute::Audio).await?;
    // Let the fixture absorb a whole frame burst even on systems with small UDP defaults.
    let _ = socket2::SockRef::from(&client_video).set_recv_buffer_size(2 * 1024 * 1024);

    let peer = video_peer(&host_video, &client_video).await?;
    let ctrl_echo = tokio::spawn(echo(host_ctrl));
    let audio_echo = tokio::spawn(echo(host_audio));
    let started = Instant::now();
    let duration = Duration::from_secs(args.seconds);
    if let Some(rate) = args.dip_kbps {
        let third = duration / 3;
        args.dip
            .set((started + third..started + third * 2, rate))
            .unwrap();
    }
    let deadline = started + duration + Duration::from_secs(2);
    let video_tx = tokio::spawn(async move {
        let mut sent = 0;
        let mut seq = 0u32;
        let mut generated = Vec::with_capacity(total_frames as usize);
        let mut packet = vec![0xEEu8; pkt_bytes];
        for frame in 0..total_frames {
            generated.push(Instant::now());
            for _ in 0..plan.packets(frame) {
                packet[..4].copy_from_slice(&seq.to_be_bytes());
                seq += 1;
                if host_video.send_to(&packet, peer).await.is_ok() {
                    sent += 1;
                }
            }
            let next = started + Duration::from_nanos((frame + 1) as u64 * 16_666_667);
            sleep_until(next.into()).await;
        }
        (sent, generated)
    });

    let video_rx = tokio::spawn(async move {
        let mut last_rx = started;
        let mut max_gap = Duration::ZERO;
        let received = receive_unique(
            &client_video,
            pkt_bytes,
            expected_video,
            deadline,
            |_, now| {
                max_gap = max_gap.max(now - last_rx);
                last_rx = now;
            },
        )
        .await?;
        // Include a stalled tail up to the end of the load, excluding the drain grace period.
        max_gap = max_gap.max((started + duration).saturating_duration_since(last_rx));
        Ok::<_, io::Error>((received, last_rx - started, max_gap))
    });
    let count = args.seconds as u32 * 50;
    let ctrl = tokio::spawn(probes::<32>(client_ctrl, count, started, deadline));
    let audio = tokio::spawn(probes::<160>(client_audio, count, started, deadline));

    let (tx, rx, ctrl, audio) = tokio::join!(video_tx, video_rx, ctrl, audio);
    ctrl_echo.abort();
    audio_echo.abort();
    let (sent, generated) = tx?;
    if sent == 0 {
        return Err(io::Error::other("video source sent no packets"));
    }
    let ((received, arrivals), video_duration, max_gap) = rx??;
    let (control, control_timing) = ctrl??;
    let (audio, audio_timing) = audio??;
    let recovery = args
        .dip_kbps
        .map(|rate| recovery::measure(args, rate, &generated, &arrivals, &control, &audio));
    let mut rtts: Vec<_> = control.into_iter().flatten().map(|r| r.rtt_ms).collect();
    rtts.sort_by(f64::total_cmp);
    let mut audio: Vec<_> = audio.into_iter().flatten().map(|r| r.rtt_ms).collect();
    audio.sort_by(f64::total_cmp);
    let audio_rx = audio.len() as u32;
    let elapsed = video_duration.max(duration).as_secs_f64();
    Ok(BenchReport {
        target: args.target.clone(),
        congestion_control: if args.target == "legacy-bridge" {
            "usrsctp-rfc2581".into()
        } else {
            format!("{:?}", args.cc).to_lowercase()
        },
        one_way_delay_ms: args.one_way_ms,
        jitter_ms: args.jitter_ms,
        loss_pct: args.loss_pct,
        bandwidth_kbps: args.bandwidth_kbps,
        seed: args.seed,
        burst_factor: args.burst_factor,
        frame_deadline_ms: args.frame_deadline_ms,
        target_video_mbps: args.video_mbps,
        video_step: args.video_step,
        duration_secs: args.seconds,
        video_packet_bytes: pkt_bytes,
        video_expected_packets: expected_video,
        video_sent_packets: sent,
        video_received_packets: received,
        video_delivery_pct: received as f64 * 100.0 / sent as f64,
        video_goodput_mbps: received as f64 * pkt_bytes as f64 * 8.0 / (elapsed * 1_000_000.0),
        video_max_gap_ms: max_gap.as_secs_f64() * 1000.0,
        video: plan.measure(
            0,
            &generated,
            &arrivals,
            Duration::from_millis(args.frame_deadline_ms),
        ),
        control_sent: count,
        control_received: rtts.len() as u32,
        control_delivery_pct: rtts.len() as f64 * 100.0 / count as f64,
        control_rtt_p50_ms: percentile(&rtts, 0.50),
        control_rtt_p95_ms: percentile(&rtts, 0.95),
        control_rtt_max_ms: rtts.last().copied(),
        audio_sent: count,
        audio_received: audio_rx,
        audio_delivery_pct: audio_rx as f64 * 100.0 / count as f64,
        audio_rtt_p50_ms: percentile(&audio, 0.50),
        audio_rtt_p95_ms: percentile(&audio, 0.95),
        quic_pmtu: None,
        quic_max_datagram_size: None,
        quic_max_udp_payload_bytes: None,
        quic_lost_packets: None,
        host_video: None,
        client_video_received_packets: None,
        recovery,
        probe_diagnostics: args.probe_diagnostics.then(|| probes::Report {
            workers: tokio::runtime::Handle::current().metrics().num_workers(),
            control: control_timing,
            audio: audio_timing,
        }),
        #[cfg(flashlink_ice_lab)]
        ice: None,
    })
}

fn record_quic(report: &mut BenchReport, host: &HostBridge, client: &ClientBridge) {
    let tel = host.telemetry();
    let client = client.telemetry();
    if let Some(probes) = report.probe_diagnostics.as_mut() {
        probes.control.counters(&client.control, &tel.control);
        probes.audio.counters(&client.audio, &tel.audio);
    }
    if let Some(path) = tel.quic {
        report.quic_pmtu = Some(path.current_mtu);
        report.quic_max_datagram_size = Some(path.max_datagram_size);
        report.quic_max_udp_payload_bytes = Some(path.max_datagram_size.saturating_sub(1));
        report.quic_lost_packets = Some(path.lost_packets);
    }
    report.host_video = Some(tel.video);
    report.client_video_received_packets = Some(client.video.recv_packets);
}

fn main() -> io::Result<()> {
    let args = parse_args();
    let workers = args
        .workers
        .unwrap_or_else(|| flashlink_wan_tunnel::runtime_worker_threads(4));
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()?
        .block_on(benchmark(args))
}

async fn benchmark(args: Args) -> io::Result<()> {
    let profile = args.network_profile();
    let host_base = find_free_base_port(44100);
    let client_base = find_free_base_port(host_base + 64);
    let sidecar = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();

    let report = if matches!(args.target.as_str(), "paired-quic" | "wan-tunnel") {
        let tuning = TransportTuning {
            congestion_control: args.cc,
            ..Default::default()
        };
        let (host, client, proxy, _permit) = if args.target == "paired-quic" {
            let (server, client, permit) =
                paired(host_base, client_base, sidecar_port, tuning).await?;
            (server, client, None, Some(permit))
        } else {
            let host_id = generate_identity("bench.host");
            let client_id = generate_identity("bench.client");

            let host = HostBridge::start(
                &host_id,
                HostBridgeConfig {
                    base_port: host_base,
                    sidecar_port,
                    bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
                    expected_client_fingerprint: client_id.fingerprint().to_string(),
                    tuning: tuning.clone(),
                },
            )
            .await
            .unwrap();

            let proxy = if let Some(profile) = profile {
                Some(
                    UdpImpairmentProxy::start_with_dip(
                        host.local_addr(),
                        profile,
                        args.dip.clone(),
                    )
                    .await?,
                )
            } else {
                None
            };

            let remote_addr = proxy
                .as_ref()
                .map(|p| p.client_facing_addr())
                .unwrap_or_else(|| host.local_addr());
            let client = ClientBridge::connect(
                &client_id,
                ClientBridgeConfig {
                    base_port: client_base,
                    bind_addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
                    remote_addr,
                    expected_host_fingerprint: host_id.fingerprint().to_string(),
                    tuning,
                },
            )
            .await
            .unwrap();

            (host, client, proxy, None)
        };
        let mut report = run_workload(host_base, client_base, &args).await;
        if let Ok(report) = &mut report {
            record_quic(report, &host, &client);
        }

        client.shutdown().await;
        if let Some(p) = proxy {
            p.shutdown().await;
        }
        host.shutdown().await;
        report?
    } else if args.target == "legacy-bridge" {
        legacy::run(&args, host_base, client_base, sidecar_port, profile).await?
    } else if args.target == "ice-quic" {
        #[cfg(flashlink_ice_lab)]
        {
            ice_lab::run(&args, host_base, client_base, &sidecar).await?
        }
        #[cfg(not(flashlink_ice_lab))]
        return Err(io::Error::other(
            "build the native ICE benchmark per docs/wan-phase-2c.md",
        ));
    } else {
        panic!("unknown --target {}", args.target);
    };

    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retries_lost_video_trigger() -> io::Result<()> {
        let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let proxy = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        client.connect(proxy.local_addr()?).await?;
        let relay = async {
            let mut buf = [0; 32];
            proxy.recv_from(&mut buf).await?;
            let (n, _) = proxy.recv_from(&mut buf).await?;
            proxy.send_to(&buf[..n], host.local_addr()?).await
        };
        let (peer, _) = tokio::try_join!(video_peer(&host, &client), relay)?;
        assert_eq!(peer, proxy.local_addr()?);
        Ok(())
    }

    #[tokio::test]
    async fn counts_unique_packets_after_long_gap() -> io::Result<()> {
        let rx = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let tx = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        tx.connect(rx.local_addr()?).await?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let send = async {
            for seq in [1u32, 1, 99] {
                tx.send(&seq.to_be_bytes()).await?;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            tx.send(&0u32.to_be_bytes()).await
        };
        let mut ids = Vec::new();
        let recv = receive_unique(&rx, 4, 2, deadline, |packet, _| {
            ids.push(u32::from_be_bytes(packet.try_into().unwrap()));
        });
        let ((received, arrivals), _) = tokio::try_join!(recv, send)?;
        assert_eq!(received, 2);
        assert_eq!(ids, [1, 0]);
        assert!(arrivals[1] < arrivals[0]);
        Ok(())
    }
}
