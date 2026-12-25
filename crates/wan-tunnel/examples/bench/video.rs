// SPDX-License-Identifier: GPL-3.0-only
//! Match a frame's generation time to its unique packet arrivals after the
//! workload ends. No shared clock map, packet headers or timing locks on the path.
use super::{percentile, FPS};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub(super) struct Measurements {
    video_expected_frames: u32,
    video_complete_frames: u32,
    video_complete_pct: f64,
    video_ontime_frames: u32,
    video_ontime_pct: f64,
    video_ontime_packets: u32,
    video_frame_p50_ms: Option<f64>,
    video_frame_p95_ms: Option<f64>,
    video_packet_p50_ms: Option<f64>,
    video_packet_p95_ms: Option<f64>,
}

#[derive(Clone, Copy)]
pub(super) struct Plan {
    nominal: u32,
    factor: u32,
    step: Option<(u32, u32)>,
}

impl Plan {
    pub(super) fn new(nominal: u32, factor: u32) -> Self {
        Self {
            nominal,
            factor,
            step: None,
        }
    }

    pub(super) fn with_step(mut self, second: u32, nominal: u32) -> Self {
        self.step = Some((second, nominal));
        self
    }

    // Steps and phase boundaries are on whole seconds. Each burst redistributes
    // exactly one second of packets, so sequence offsets need no rounding.
    pub(super) fn packets_before(self, second: u32) -> u32 {
        let (at, next) = self.step.unwrap_or((second, self.nominal));
        (second.min(at) * self.nominal + second.saturating_sub(at) * next) * FPS
    }

    pub(super) fn packets(self, frame: u32) -> u32 {
        let nominal = match self.step {
            Some((at, next)) if frame / FPS >= at => next,
            _ => self.nominal,
        };
        let rest = nominal * (FPS - self.factor);
        match frame % FPS {
            0 => nominal * self.factor,
            i => rest / (FPS - 1) + u32::from(i <= rest % (FPS - 1)),
        }
    }

    pub(super) fn measure(
        self,
        start_second: u32,
        generated: &[Instant],
        mut arrivals: &[Option<Instant>],
        deadline: Duration,
    ) -> Measurements {
        let mut frames = Vec::with_capacity(generated.len());
        let mut packets = Vec::with_capacity(arrivals.len());
        let mut timely_frames = 0;
        let mut timely_packets = 0;
        for (index, &start) in generated.iter().enumerate() {
            let number = start_second * FPS + index as u32;
            let (frame, rest) = arrivals.split_at(self.packets(number) as usize);
            arrivals = rest;
            let mut last = Duration::ZERO;
            let mut complete = true;
            for arrival in frame {
                if let Some(time) = arrival {
                    let age = *time - start;
                    packets.push(age.as_secs_f64() * 1000.0);
                    timely_packets += u32::from(age <= deadline);
                    last = last.max(age);
                } else {
                    complete = false;
                }
            }
            // No FEC or decoding here. Reordered frames complete on their
            // latest arrival, and any missing shard makes a frame incomplete.
            if complete {
                frames.push(last.as_secs_f64() * 1000.0);
                timely_frames += u32::from(last <= deadline);
            }
        }
        debug_assert!(arrivals.is_empty());
        packets.sort_unstable_by(f64::total_cmp);
        frames.sort_unstable_by(f64::total_cmp);
        Measurements {
            video_expected_frames: generated.len() as u32,
            video_complete_frames: frames.len() as u32,
            video_complete_pct: frames.len() as f64 * 100.0 / generated.len() as f64,
            video_ontime_frames: timely_frames,
            video_ontime_pct: timely_frames as f64 * 100.0 / generated.len() as f64,
            video_ontime_packets: timely_packets,
            video_frame_p50_ms: percentile(&frames, 0.50),
            video_frame_p95_ms: percentile(&frames, 0.95),
            video_packet_p50_ms: percentile(&packets, 0.50),
            video_packet_p95_ms: percentile(&packets, 0.95),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bursts_keep_the_same_total_payload() {
        for factor in [1, 2, 3, 10] {
            let plan = Plan::new(74, factor);
            assert_eq!(plan.packets(0), 74 * factor);
            assert_eq!(plan.packets(FPS), 74 * factor);
            assert_eq!(
                (0..2 * FPS).map(|i| plan.packets(i)).sum::<u32>(),
                2 * FPS * 74
            );
        }
    }

    #[test]
    fn stepping_down_keeps_bursts_and_absolute_packet_offsets() {
        let plan = Plan::new(72, 3).with_step(7, 43);
        let mut offset = 0;
        for second in 0..15 {
            assert_eq!(plan.packets_before(second), offset);
            assert_eq!(
                plan.packets(second * FPS),
                3 * if second < 7 { 72 } else { 43 }
            );
            offset += (0..FPS)
                .map(|i| plan.packets(second * FPS + i))
                .sum::<u32>();
        }
        assert_eq!(offset, (7 * 72 + 8 * 43) * FPS);
        assert_eq!(plan.packets_before(15), offset);
    }

    #[test]
    fn frame_loss_reordering_and_deadlines_use_the_full_generated_load() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let deadline = Duration::from_millis(50);
        let plan = Plan::new(2, 1);
        let m = plan.measure(
            0,
            &[start, at(20), at(40), at(60)],
            &[
                Some(at(50)),
                Some(at(10)),
                Some(at(25)),
                None,
                Some(at(45)),
                Some(at(91)),
                None,
                None,
            ],
            deadline,
        );
        assert_eq!(m.video_expected_frames, 4);
        assert_eq!(m.video_complete_pct, 50.0);
        assert_eq!(m.video_ontime_pct, 25.0);
        assert_eq!(m.video_ontime_packets, 4);
        assert_eq!(
            m.video_frame_p95_ms,
            Some(Duration::from_millis(51).as_secs_f64() * 1000.0)
        );
        let lost = plan.measure(0, &[start], &[None, None], deadline);
        assert_eq!(lost.video_frame_p95_ms, None);
        assert_eq!(lost.video_packet_p95_ms, None);
        assert_eq!(lost.video_ontime_pct, 0.0);
    }
}
