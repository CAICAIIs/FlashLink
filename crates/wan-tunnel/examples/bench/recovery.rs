// SPDX-License-Identifier: GPL-3.0-only
//! Attribute delayed and reordered traffic to its source sequence. The
//! schedule is integral seconds, matching the video burst plan's period.
use super::{percentile, video, Args, FPS};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub(super) struct Report {
    before: Phase,
    dip: Phase,
    after: Phase,
    // A subset of 'after', so a long healthy tail can't hide a slow start.
    first_second_after: Phase,
}

#[derive(Serialize)]
struct Phase {
    start_secs: usize,
    duration_secs: usize,
    bandwidth_kbps: u64,
    video_expected_packets: usize,
    video_received_packets: usize,
    #[serde(flatten)]
    video: video::Measurements,
    control: Probes,
    audio: Probes,
}

#[derive(Serialize)]
struct Probes {
    sent: usize,
    received: usize,
    p95_ms: Option<f64>,
}

fn probes(samples: &[Option<f64>]) -> Probes {
    let mut rtts: Vec<_> = samples.iter().flatten().copied().collect();
    rtts.sort_by(f64::total_cmp);
    Probes {
        sent: samples.len(),
        received: rtts.len(),
        p95_ms: percentile(&rtts, 0.95),
    }
}

pub(super) fn measure(
    args: &Args,
    dip: u64,
    generated: &[Instant],
    arrivals: &[Option<Instant>],
    control: &[Option<f64>],
    audio: &[Option<f64>],
) -> Report {
    let plan = video::Plan::new(args.packets_per_frame(), args.burst_factor);
    let deadline = Duration::from_millis(args.frame_deadline_ms);
    let rate = args.bandwidth_kbps.unwrap();
    let third = args.seconds as usize / 3;
    let phase = |start: usize, end: usize, bandwidth_kbps| {
        let range = |per_second: usize| start * per_second..end * per_second;
        let packets = &arrivals[range((FPS * args.packets_per_frame()) as usize)];
        Phase {
            start_secs: start,
            duration_secs: end - start,
            bandwidth_kbps,
            video_expected_packets: packets.len(),
            video_received_packets: packets.iter().flatten().count(),
            video: plan.measure(&generated[range(FPS as usize)], packets, deadline),
            control: probes(&control[range(50)]),
            audio: probes(&audio[range(50)]),
        }
    };
    Report {
        before: phase(0, third, rate),
        dip: phase(third, third * 2, dip),
        after: phase(third * 2, third * 3, rate),
        first_second_after: phase(third * 2, third * 2 + 1, rate),
    }
}

#[test]
fn probe_percentiles_exclude_missing_replies_but_delivery_includes_them() {
    let result = probes(&[Some(100.0), None, Some(5.0)]);
    assert_eq!((result.sent, result.received), (3, 2));
    assert_eq!(result.p95_ms, Some(100.0));
    assert_eq!(probes(&[None]).p95_ms, None);
}

#[test]
fn late_arrivals_remain_in_their_original_phase_and_losses_are_counted() {
    let args = Args {
        target: "wan-tunnel".into(),
        bridge_bin: None,
        cc: super::CongestionControl::Bbr,
        video_mbps: 1.0,
        video_packet_bytes: 1152,
        burst_factor: 3,
        frame_deadline_ms: 50,
        seed: 42,
        seconds: 6,
        one_way_ms: 12,
        jitter_ms: 2,
        loss_pct: 0.5,
        bandwidth_kbps: Some(50_000),
        dip_kbps: Some(28_000),
        dip: Default::default(),
        probe_diagnostics: false,
        workers: None,
    };
    let origin = Instant::now();
    let generated = vec![origin; 6 * FPS as usize];
    let packets = (args.packets_per_frame() * FPS) as usize;
    let mut received = vec![None; 6 * packets];
    received[2 * packets - 1] = Some(origin + Duration::from_secs(3));
    received[2 * packets] = Some(origin);
    received[5 * packets] = Some(origin);
    let mut samples = vec![None; 6 * 50];
    samples[99] = Some(350.0);
    samples[199] = Some(150.0);
    samples[250] = Some(30.0);
    let result = measure(&args, 28_000, &generated, &received, &samples, &samples);
    assert_eq!(result.before.video_received_packets, 1);
    assert_eq!(result.before.control.p95_ms, Some(350.0));
    assert_eq!(result.dip.video_expected_packets, packets * 2);
    assert_eq!(result.dip.control.p95_ms, Some(150.0));
    assert_eq!(result.after.audio.p95_ms, Some(30.0));
    assert_eq!(result.first_second_after.control.received, 0);
    assert_eq!(result.first_second_after.video_received_packets, 0);
    assert_eq!(result.after.video_received_packets, 1);
}
