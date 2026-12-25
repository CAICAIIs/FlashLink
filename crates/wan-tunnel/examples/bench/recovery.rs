// SPDX-License-Identifier: GPL-3.0-only
//! Attribute delayed and reordered traffic to its source sequence. The
//! schedule is integral seconds, matching the video burst plan's period.
use super::{percentile, probes::Reply, video, Args, FPS};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub(super) struct Report {
    before: Phase,
    dip: Phase,
    // Subset of 'dip', starting with the first frame at the requested rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    dip_after_step: Option<Phase>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    deadlines: Option<Deadlines>,
}

#[derive(Serialize)]
struct Deadlines {
    replies_within_100ms: usize,
    longest_miss_run: usize,
}

fn probes(samples: &[Option<Reply>], diagnostics: bool) -> Probes {
    let mut rtts: Vec<_> = samples.iter().flatten().map(|r| r.rtt_ms).collect();
    rtts.sort_by(f64::total_cmp);
    Probes {
        sent: samples.len(),
        received: rtts.len(),
        p95_ms: percentile(&rtts, 0.95),
        deadlines: diagnostics.then(|| {
            // Source order matters. A delayed sender can have an excellent RTT
            // and still miss a playback deadline. A missing reply misses too.
            let timely =
                |r: &Option<Reply>| r.is_some_and(|v| v.elapsed <= Duration::from_millis(100));
            Deadlines {
                replies_within_100ms: samples.iter().filter(|r| timely(r)).count(),
                longest_miss_run: samples.split(timely).map(<[_]>::len).max().unwrap_or(0),
            }
        }),
    }
}

pub(super) fn measure(
    args: &Args,
    dip: u64,
    generated: &[Instant],
    arrivals: &[Option<Instant>],
    control: &[Option<Reply>],
    audio: &[Option<Reply>],
) -> Report {
    let plan = args.video_plan();
    let deadline = Duration::from_millis(args.frame_deadline_ms);
    let rate = args.bandwidth_kbps.unwrap();
    let third = args.seconds as usize / 3;
    let phase = |start: usize, end: usize, bandwidth_kbps| {
        let range = |per_second: usize| start * per_second..end * per_second;
        let offset = |sec| plan.packets_before(sec as u32) as usize;
        let packets = &arrivals[offset(start)..offset(end)];
        Phase {
            start_secs: start,
            duration_secs: end - start,
            bandwidth_kbps,
            video_expected_packets: packets.len(),
            video_received_packets: packets.iter().flatten().count(),
            video: plan.measure(
                start as u32,
                &generated[range(FPS as usize)],
                packets,
                deadline,
            ),
            control: probes(&control[range(50)], args.probe_diagnostics),
            audio: probes(&audio[range(50)], args.probe_diagnostics),
        }
    };
    Report {
        before: phase(0, third, rate),
        dip: phase(third, third * 2, dip),
        dip_after_step: args
            .video_step
            .map(|step| phase(step.at_secs as usize, third * 2, dip)),
        after: phase(third * 2, third * 3, rate),
        first_second_after: phase(third * 2, third * 2 + 1, rate),
    }
}

#[test]
fn probe_percentiles_exclude_missing_replies_but_delivery_includes_them() {
    let ms = Duration::from_millis(1);
    let reply = Reply::new(0, Duration::ZERO, 100 * ms);
    let delayed = Reply::new(2, 180 * ms, 185 * ms);
    let samples = [Some(reply), None, Some(delayed)];
    let result = probes(&samples, true);
    assert_eq!((result.sent, result.received), (3, 2));
    assert_eq!(result.p95_ms, Some(100.0));
    let deadlines = result.deadlines.unwrap();
    assert_eq!(deadlines.replies_within_100ms, 1);
    assert_eq!(deadlines.longest_miss_run, 2);
    assert_eq!(probes(&[None], true).p95_ms, None);
    assert!(probes(&samples, false).deadlines.is_none());
}

#[test]
fn late_arrivals_remain_in_their_original_phase_and_losses_are_counted() {
    let args = Args {
        target: "wan-tunnel".into(),
        bridge_bin: None,
        cc: super::CongestionControl::Bbr,
        video_mbps: 1.0,
        video_step: None,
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
    let packets = (args.packets_per_frame(args.video_mbps) * FPS) as usize;
    let mut received = vec![None; 6 * packets];
    received[2 * packets - 1] = Some(origin + Duration::from_secs(3));
    received[2 * packets] = Some(origin);
    received[5 * packets] = Some(origin);
    let mut samples = vec![None; 6 * 50];
    for (seq, ms) in [(99, 350), (199, 150), (250, 30)] {
        let sent = super::probes::scheduled(seq);
        samples[seq as usize] = Some(Reply::new(seq, sent, sent + Duration::from_millis(ms)));
    }
    let result = measure(&args, 28_000, &generated, &received, &samples, &samples);
    assert_eq!(result.before.video_received_packets, 1);
    assert_eq!(result.before.control.p95_ms, Some(350.0));
    assert_eq!(result.dip.video_expected_packets, packets * 2);
    assert_eq!(result.dip.control.p95_ms, Some(150.0));
    assert_eq!(result.after.audio.p95_ms, Some(30.0));
    assert_eq!(result.first_second_after.control.received, 0);
    assert_eq!(result.first_second_after.video_received_packets, 0);
    assert_eq!(result.after.video_received_packets, 1);
    assert!(result.dip_after_step.is_none());

    let stepped = Args {
        video_step: Some(super::VideoStep {
            at_secs: 3,
            mbps: 2.0,
        }),
        ..args
    };
    let next = (stepped.packets_per_frame(2.0) * FPS) as usize;
    let mut received = vec![Some(origin); 3 * (packets + next)];
    received[3 * packets - 1] = None;
    received[3 * packets + next] = None;
    let result = measure(&stepped, 28_000, &generated, &received, &samples, &samples);
    assert_eq!(result.dip.video_expected_packets, packets + next);
    assert_eq!(result.dip.video_received_packets, packets + next - 1);
    let tail = result.dip_after_step.unwrap();
    assert_eq!(tail.video_received_packets, next);
    assert_eq!(tail.control.sent, 50);
    assert_eq!(tail.control.received, 1);
    assert_eq!(result.first_second_after.video_received_packets, next - 1);
    assert_eq!(result.after.video_received_packets, 2 * next - 1);
}
