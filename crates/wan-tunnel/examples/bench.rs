// SPDX-License-Identifier: GPL-3.0-only
//! Reproducible GameStream WAN transport benchmark harness (Phase 0 / Phase 1 of RFC #120).
//!
//! Runs an identical multi-route workload (bursty 60fps video + 50Hz control RTT probes +
//! 50Hz audio packets) over either `crates/wan-tunnel` (BBR / Cubic / NewReno) or an
//! external legacy `wan_bridge` binary, optionally through a deterministic UDP impairment proxy.

#[path = "../tests/common/impairment.rs"]
mod impairment;

use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, CongestionControl, HostBridge, HostBridgeConfig, Identity,
    TcpRoute, TransportTuning, UdpRoute,
};
use impairment::{NetworkProfile, UdpImpairmentProxy};
use serde::Serialize;
use std::env;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};

#[derive(Serialize)]
struct BenchReport {
    target: String,
    congestion_control: String,
    one_way_delay_ms: u64,
    jitter_ms: u64,
    loss_pct: f64,
    bandwidth_kbps: Option<u64>,
    target_video_mbps: f64,
    duration_secs: u64,
    video_packet_bytes: usize,
    video_expected_packets: u32,
    video_received_packets: u32,
    video_delivery_pct: f64,
    video_goodput_mbps: f64,
    control_sent: u32,
    control_received: u32,
    control_delivery_pct: f64,
    control_rtt_p50_ms: f64,
    control_rtt_p95_ms: f64,
    control_rtt_max_ms: f64,
    audio_sent: u32,
    audio_received: u32,
    audio_delivery_pct: f64,
    quic_pmtu: Option<u16>,
    quic_max_datagram_size: Option<u32>,
}

struct Args {
    target: String,
    bridge_bin: Option<PathBuf>,
    cc: CongestionControl,
    video_mbps: f64,
    video_packet_bytes: usize,
    seconds: u64,
    one_way_ms: u64,
    jitter_ms: u64,
    loss_pct: f64,
    bandwidth_kbps: Option<u64>,
}

fn parse_args() -> Args {
    let mut args = Args {
        target: "wan-tunnel".into(),
        bridge_bin: None,
        cc: CongestionControl::Bbr,
        video_mbps: 25.0,
        video_packet_bytes: 1120,
        seconds: 4,
        one_way_ms: 0,
        jitter_ms: 0,
        loss_pct: 0.0,
        bandwidth_kbps: None,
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
            "--packet-bytes" => args.video_packet_bytes = val().parse().unwrap(),
            "--seconds" => args.seconds = val().parse().unwrap(),
            "--one-way-ms" => args.one_way_ms = val().parse().unwrap(),
            "--jitter-ms" => args.jitter_ms = val().parse().unwrap(),
            "--loss-pct" => args.loss_pct = val().parse().unwrap(),
            "--bandwidth-kbps" => args.bandwidth_kbps = Some(val().parse().unwrap()),
            other => panic!("unknown flag {other}"),
        }
    }
    args
}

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
    panic!("no free port block");
}

fn generate_identity(cn: &str) -> Identity {
    let cert = rcgen::generate_simple_self_signed(vec![cn.to_string()]).unwrap();
    Identity::from_pem(cert.cert.pem().as_bytes(), cert.key_pair.serialize_pem().as_bytes())
        .unwrap()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

async fn run_workload(
    host_base: u16,
    client_base: u16,
    args: &Args,
) -> (u32, u32, f64, u32, u32, Vec<f64>, u32, u32) {
    let fps = 60u32;
    let total_frames = fps * args.seconds as u32;
    let bytes_per_frame = (args.video_mbps * 1_000_000.0 / 8.0) / (fps as f64);
    let pkts_per_frame = ((bytes_per_frame / args.video_packet_bytes as f64).round() as u32).max(1);
    let expected_video = total_frames * pkts_per_frame;
    let pkt_bytes = args.video_packet_bytes;

    // Host fixtures
    let host_video = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(host_base)))
        .await
        .unwrap();
    let host_video_task = tokio::spawn(async move {
        let mut trigger = [0u8; 32];
        let Ok((_, peer)) = host_video.recv_from(&mut trigger).await else { return; };
        let start = Instant::now();
        let mut pkt = vec![0xEEu8; pkt_bytes];
        for frame in 0..total_frames {
            for idx in 0..pkts_per_frame {
                let seq = frame * pkts_per_frame + idx;
                pkt[..4].copy_from_slice(&seq.to_be_bytes());
                let _ = host_video.send_to(&pkt, peer).await;
            }
            let next = start + Duration::from_nanos(((frame + 1) as u64) * 16_666_667);
            tokio::time::sleep_until(tokio::time::Instant::from_std(next)).await;
        }
    });

    let host_ctrl = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Control.port(host_base)))
        .await
        .unwrap();
    let host_ctrl_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        loop {
            let Ok((n, peer)) = host_ctrl.recv_from(&mut buf).await else { break; };
            let _ = host_ctrl.send_to(&buf[..n], peer).await;
        }
    });

    let host_audio = UdpSocket::bind((Ipv4Addr::LOCALHOST, UdpRoute::Audio.port(host_base)))
        .await
        .unwrap();
    let host_audio_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        loop {
            let Ok((n, peer)) = host_audio.recv_from(&mut buf).await else { break; };
            let _ = host_audio.send_to(&buf[..n], peer).await;
        }
    });

    // Client video receiver
    let client_video = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client_video
        .connect((Ipv4Addr::LOCALHOST, UdpRoute::Video.port(client_base)))
        .await
        .unwrap();

    // Warm up client UDP peer mappings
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

    let started = Instant::now();
    client_video.send(b"start").await.unwrap();

    let seconds = args.seconds;
    let video_rx_task = tokio::spawn(async move {
        let mut received = 0u32;
        let mut last_rx = started;
        let mut buf = vec![0u8; 4096];
        let deadline = Instant::now() + Duration::from_secs(seconds + 2);
        while Instant::now() < deadline && received < expected_video {
            match tokio::time::timeout(Duration::from_millis(400), client_video.recv(&mut buf)).await {
                Ok(Ok(n)) if n == pkt_bytes => {
                    received += 1;
                    last_rx = Instant::now();
                }
                _ => break,
            }
        }
        (received, last_rx.saturating_duration_since(started))
    });

    // Run 50 Hz control RTT probes and 50 Hz audio echoes concurrently with sequence matching.
    let probes = (args.seconds as u32) * 50;
    let ctrl_sock = std::sync::Arc::new(client_ctrl);
    let ctrl_sent_times = std::sync::Arc::new(tokio::sync::Mutex::new(
        std::collections::HashMap::<u32, Instant>::with_capacity(probes as usize),
    ));
    let ctrl_rx_task = {
        let sock = ctrl_sock.clone();
        let sent_times = ctrl_sent_times.clone();
        tokio::spawn(async move {
            let mut rtts = Vec::with_capacity(probes as usize);
            let mut buf = [0u8; 128];
            let deadline = Instant::now() + Duration::from_secs(seconds + 1);
            while Instant::now() < deadline && rtts.len() < probes as usize {
                match tokio::time::timeout(Duration::from_millis(250), sock.recv(&mut buf)).await {
                    Ok(Ok(32)) => {
                        let seq = u32::from_be_bytes(buf[..4].try_into().unwrap());
                        if let Some(t0) = sent_times.lock().await.remove(&seq) {
                            rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
                        }
                    }
                    _ => {
                        if Instant::now() >= started + Duration::from_secs(seconds) {
                            break;
                        }
                    }
                }
            }
            rtts
        })
    };
    let ctrl_tx_task = {
        let sock = ctrl_sock;
        let sent_times = ctrl_sent_times;
        tokio::spawn(async move {
            let probe_start = Instant::now();
            for seq in 0..probes {
                let target_time = probe_start + Duration::from_millis((seq as u64) * 20);
                tokio::time::sleep_until(tokio::time::Instant::from_std(target_time)).await;
                let mut ping = [0u8; 32];
                ping[..4].copy_from_slice(&seq.to_be_bytes());
                sent_times.lock().await.insert(seq, Instant::now());
                let _ = sock.send(&ping).await;
            }
        })
    };

    let audio_sock = std::sync::Arc::new(client_audio);
    let audio_rx_task = {
        let sock = audio_sock.clone();
        tokio::spawn(async move {
            let mut seen = std::collections::HashSet::<u32>::with_capacity(probes as usize);
            let mut buf = [0u8; 256];
            let deadline = Instant::now() + Duration::from_secs(seconds + 1);
            while Instant::now() < deadline && seen.len() < probes as usize {
                match tokio::time::timeout(Duration::from_millis(250), sock.recv(&mut buf)).await {
                    Ok(Ok(160)) => {
                        let seq = u32::from_be_bytes(buf[..4].try_into().unwrap());
                        seen.insert(seq);
                    }
                    _ => {
                        if Instant::now() >= started + Duration::from_secs(seconds) {
                            break;
                        }
                    }
                }
            }
            seen.len() as u32
        })
    };
    let audio_tx_task = {
        let sock = audio_sock;
        tokio::spawn(async move {
            let probe_start = Instant::now();
            for seq in 0..probes {
                let target_time = probe_start + Duration::from_millis((seq as u64) * 20);
                tokio::time::sleep_until(tokio::time::Instant::from_std(target_time)).await;
                let mut apkt = [0x44u8; 160];
                apkt[..4].copy_from_slice(&seq.to_be_bytes());
                let _ = sock.send(&apkt).await;
            }
        })
    };

    let _ = ctrl_tx_task.await;
    let _ = audio_tx_task.await;
    let (video_res, ctrl_res, audio_res) =
        tokio::join!(video_rx_task, ctrl_rx_task, audio_rx_task);
    let (video_received, video_dur) = video_res.unwrap();
    let ctrl_rtts = ctrl_res.unwrap();
    let audio_rx = audio_res.unwrap();
    let elapsed = video_dur.as_secs_f64().max(args.seconds as f64);
    let goodput_mbps = (video_received as f64) * (pkt_bytes as f64) * 8.0 / (elapsed * 1_000_000.0);

    host_video_task.abort();
    host_ctrl_task.abort();
    host_audio_task.abort();

    (
        expected_video,
        video_received,
        goodput_mbps,
        probes,
        ctrl_rtts.len() as u32,
        ctrl_rtts,
        probes,
        audio_rx,
    )
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args = parse_args();
    let host_base = find_free_base_port(44100);
    let client_base = find_free_base_port(host_base + 64);
    let sidecar = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let sidecar_port = sidecar.local_addr().unwrap().port();

    let (report, _keep_sidecar) = if args.target == "wan-tunnel" {
        let host_id = generate_identity("bench.host");
        let client_id = generate_identity("bench.client");
        let tuning = TransportTuning {
            congestion_control: args.cc,
            ..Default::default()
        };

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

        let needs_proxy = args.one_way_ms > 0
            || args.jitter_ms > 0
            || args.loss_pct > 0.0
            || args.bandwidth_kbps.is_some();
        let proxy = if needs_proxy {
            Some(
                UdpImpairmentProxy::start(
                    host.local_addr(),
                    NetworkProfile {
                        one_way_delay: Duration::from_millis(args.one_way_ms),
                        jitter: Duration::from_millis(args.jitter_ms),
                        loss_rate: args.loss_pct / 100.0,
                        bandwidth_kbps: args.bandwidth_kbps,
                        seed: 120,
                    },
                )
                .await
                .unwrap(),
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

        let (exp_v, rx_v, goodput, c_sent, c_rx, mut rtts, a_sent, a_rx) =
            run_workload(host_base, client_base, &args).await;
        let tel = client.telemetry();
        rtts.sort_by(|a, b| a.partial_cmp(b).unwrap());

        let report = BenchReport {
            target: "wan-tunnel".into(),
            congestion_control: format!("{:?}", args.cc).to_lowercase(),
            one_way_delay_ms: args.one_way_ms,
            jitter_ms: args.jitter_ms,
            loss_pct: args.loss_pct,
            bandwidth_kbps: args.bandwidth_kbps,
            target_video_mbps: args.video_mbps,
            duration_secs: args.seconds,
            video_packet_bytes: args.video_packet_bytes,
            video_expected_packets: exp_v,
            video_received_packets: rx_v,
            video_delivery_pct: (rx_v as f64) * 100.0 / (exp_v as f64),
            video_goodput_mbps: goodput,
            control_sent: c_sent,
            control_received: c_rx,
            control_delivery_pct: (c_rx as f64) * 100.0 / (c_sent as f64),
            control_rtt_p50_ms: percentile(&rtts, 0.50),
            control_rtt_p95_ms: percentile(&rtts, 0.95),
            control_rtt_max_ms: *rtts.last().unwrap_or(&0.0),
            audio_sent: a_sent,
            audio_received: a_rx,
            audio_delivery_pct: (a_rx as f64) * 100.0 / (a_sent as f64),
            quic_pmtu: tel.quic.as_ref().map(|q| q.current_mtu),
            quic_max_datagram_size: tel.quic.as_ref().map(|q| q.max_datagram_size),
        };

        client.shutdown().await;
        if let Some(p) = proxy {
            p.shutdown().await;
        }
        host.shutdown().await;
        (report, sidecar)
    } else if args.target == "legacy-bridge" {
        let bin = args.bridge_bin.as_ref().expect("--bridge-bin is required for legacy-bridge");
        let work = env::temp_dir().join(format!("fl-legacy-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let hdir = work.join("host");
        let cdir = work.join("client");
        std::fs::create_dir_all(&hdir).unwrap();
        std::fs::create_dir_all(&cdir).unwrap();

        let mut hproc = Command::new(bin)
            .args([
                "--role", "host",
                "--base", &host_base.to_string(),
                "--sidecar-port", &sidecar_port.to_string(),
                "--signal-dir", hdir.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut cproc = Command::new(bin)
            .args([
                "--role", "client",
                "--base", &client_base.to_string(),
                "--signal-dir", cdir.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        // Exchange SDPs just like test_bridge.py
        let wait_file = |p: &PathBuf| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !p.is_file() {
                assert!(Instant::now() < deadline, "timed out waiting for {}", p.display());
                std::thread::sleep(Duration::from_millis(10));
            }
            std::fs::read(p).unwrap()
        };
        let offer = wait_file(&cdir.join("local.sdp"));
        std::fs::write(hdir.join("remote.sdp"), offer).unwrap();
        let answer = wait_file(&hdir.join("local.sdp"));
        std::fs::write(cdir.join("remote.sdp"), answer).unwrap();
        let _ = wait_file(&hdir.join("ready"));
        let _ = wait_file(&cdir.join("ready"));

        let (exp_v, rx_v, goodput, c_sent, c_rx, mut rtts, a_sent, a_rx) =
            run_workload(host_base, client_base, &args).await;
        rtts.sort_by(|a, b| a.partial_cmp(b).unwrap());

        let _ = std::fs::write(hdir.join("stop"), []);
        let _ = std::fs::write(cdir.join("stop"), []);
        let _ = hproc.wait();
        let _ = cproc.wait();
        let _ = std::fs::remove_dir_all(&work);

        let report = BenchReport {
            target: "legacy-bridge".into(),
            congestion_control: "usrsctp-rfc2581".into(),
            one_way_delay_ms: 0,
            jitter_ms: 0,
            loss_pct: 0.0,
            bandwidth_kbps: None,
            target_video_mbps: args.video_mbps,
            duration_secs: args.seconds,
            video_packet_bytes: args.video_packet_bytes,
            video_expected_packets: exp_v,
            video_received_packets: rx_v,
            video_delivery_pct: (rx_v as f64) * 100.0 / (exp_v as f64),
            video_goodput_mbps: goodput,
            control_sent: c_sent,
            control_received: c_rx,
            control_delivery_pct: (c_rx as f64) * 100.0 / (c_sent as f64),
            control_rtt_p50_ms: percentile(&rtts, 0.50),
            control_rtt_p95_ms: percentile(&rtts, 0.95),
            control_rtt_max_ms: *rtts.last().unwrap_or(&0.0),
            audio_sent: a_sent,
            audio_received: a_rx,
            audio_delivery_pct: (a_rx as f64) * 100.0 / (a_sent as f64),
            quic_pmtu: None,
            quic_max_datagram_size: None,
        };
        (report, sidecar)
    } else {
        panic!("unknown --target {}", args.target);
    };

    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
