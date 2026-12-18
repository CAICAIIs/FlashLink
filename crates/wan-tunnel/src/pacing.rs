// SPDX-License-Identifier: GPL-3.0-only
//! Limit video admission when the bottleneck queue grows faster than QUIC
//! reacts. Once video reaches that queue, local priority cannot protect input.

use std::time::{Duration, Instant};

const SAMPLE: Duration = Duration::from_millis(50);
const QUEUE_HIGH: Duration = Duration::from_millis(18);
const QUEUE_SEVERE: Duration = Duration::from_millis(32);
const QUEUE_LOW: Duration = Duration::from_millis(7);

pub(crate) struct VideoPacer {
    sample_start: Instant,
    last_sent: Option<Instant>,
    bytes: u64,
    last_delay: Duration,
    last_rate: f64,
    stable_samples: u8,
    lost_packets: u64,
    bytes_per_sec: Option<f64>,
    next: Instant,
}

impl VideoPacer {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            sample_start: now,
            last_sent: None,
            bytes: 0,
            last_delay: Duration::ZERO,
            last_rate: 0.0,
            stable_samples: 0,
            lost_packets: 0,
            bytes_per_sec: None,
            next: now,
        }
    }

    pub(crate) async fn ready(&self) {
        if self.next > Instant::now() {
            tokio::time::sleep_until(self.next.into()).await;
        }
    }

    /// Spend less time buffering locally when the path is already backed up.
    /// A quiet source starts fresh. Retain a small scheduling allowance even
    /// if the preceding RTT sample was worse than the whole local budget.
    pub(crate) fn queue_age(&self, limit: Duration, now: Instant) -> Duration {
        if self
            .last_sent
            .is_none_or(|t| now.duration_since(t) >= SAMPLE)
        {
            return limit;
        }
        // Leave at least one 60 Hz frame period for a paced burst. Less
        // than that can make a backlogged sender look application limited.
        let extra = self.last_delay.saturating_sub(QUEUE_LOW).saturating_mul(2);
        limit
            .saturating_sub(extra)
            .max(limit.min(Duration::from_millis(20)))
    }

    pub(crate) fn on_sent(&mut self, conn: &quinn::Connection, size: usize) {
        let now = Instant::now();
        self.record(now, size);
        if now.duration_since(self.sample_start) >= SAMPLE {
            let path = conn.stats().path;
            self.update(
                now,
                path.rtt.saturating_sub(path.min_rtt),
                path.lost_packets,
            );
        }
        if let Some(rate) = self.bytes_per_sec {
            // Allow short batches to absorb timer granularity, never bank idle time.
            self.next = self.next.max(now - Duration::from_millis(3))
                + Duration::from_secs_f64(size as f64 / rate);
        }
    }

    fn record(&mut self, now: Instant, size: usize) {
        // Do not use a pause between frames as a bandwidth sample.
        if self
            .last_sent
            .is_none_or(|t| now.duration_since(t) >= SAMPLE)
        {
            *self = Self::new(now);
        }
        self.last_sent = Some(now);
        self.bytes += size as u64;
    }

    fn update(&mut self, now: Instant, delay: Duration, lost_packets: u64) {
        let elapsed = now.duration_since(self.sample_start);
        let sent_rate = self.bytes as f64 / elapsed.as_secs_f64();
        // Random loss is common even on an uncongested path. It can
        // corroborate a growing RTT, but cannot by itself reset recovery.
        let threshold = if lost_packets > self.lost_packets {
            3
        } else {
            5
        };
        let growth = delay.saturating_sub(self.last_delay);
        let growing = growth > Duration::from_millis(threshold);
        let recent = sent_rate.max(self.last_rate * 0.75);
        self.stable_samples = if !growing && delay > QUEUE_HIGH {
            self.stable_samples.saturating_add(1)
        } else {
            0
        };
        // A full bottleneck queue stops growing once it starts dropping
        // packets. Drain it for a bounded number of samples, then probe:
        // the RTT floor may itself have changed.
        let backed_up = delay > QUEUE_SEVERE
            && delay + Duration::from_millis(3) >= self.last_delay
            && self.stable_samples < 4;
        if delay > QUEUE_HIGH && (growing || backed_up) {
            // New queueing inflates the time needed to drain this sample.
            // Do not halve throughput on reordering or an isolated loss.
            let multiplier = (elapsed.as_secs_f64() / (elapsed + growth).as_secs_f64())
                .clamp(0.75, if backed_up { 0.86 } else { 0.96 });
            let rate = self.bytes_per_sec.unwrap_or(recent);
            // One sparse sample cannot collapse an established budget.
            let reduced = (rate.min(sent_rate * 1.1) * multiplier).max(rate * 0.75);
            self.bytes_per_sec = Some(reduced.max(64_000.0));
        } else if delay >= QUEUE_LOW {
            // Smooth frame bursts while queueing persists. A slow sample
            // alone must not ratchet down the rate without congestion.
            let target = (recent * 1.25).max(64_000.0);
            self.bytes_per_sec = Some(match self.bytes_per_sec {
                // min_rtt can predate a mobile path change. After three
                // quiet samples probe again, but only if using the budget.
                Some(rate) if delay > QUEUE_HIGH && self.stable_samples < 3 => rate,
                Some(rate) if delay > QUEUE_HIGH => rate.max((rate * 1.04).min(target)),
                Some(rate) => rate.max((rate * 1.08).min(target)),
                None => target,
            });
        } else if let Some(rate) = self.bytes_per_sec {
            self.bytes_per_sec = (rate < 1.3 * sent_rate).then_some(rate * 1.12);
        }
        self.sample_start = now;
        self.last_rate = sent_rate;
        self.last_delay = delay;
        self.lost_packets = lost_packets;
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_loss_does_not_throttle_and_a_drained_queue_recovers() {
        let mut now = Instant::now();
        let mut pacer = VideoPacer::new(now);
        let mut step = |delay, lost| {
            now += SAMPLE;
            pacer.bytes = 100_000;
            pacer.update(now, Duration::from_millis(delay), lost);
            pacer.bytes_per_sec
        };
        assert_eq!(step(2, 10), None);
        let limited = step(30, 11).unwrap();
        assert!(limited < 2_000_000.0);
        assert_eq!(step(31, 11), Some(limited));
        assert!(step(4, 12).unwrap() > limited);
        for _ in 0..12 {
            step(3, 12);
        }
        assert_eq!(step(3, 12), None);
    }

    #[test]
    fn a_higher_rtt_floor_cannot_pin_the_rate_to_a_sparse_first_sample() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        let delay = Duration::from_millis(20);
        pacer.bytes = 3 * 1100;
        pacer.update(start + SAMPLE, delay, 0);
        assert_eq!(pacer.bytes_per_sec, Some(64_000.0));
        for i in 2..=4 {
            pacer.bytes = 3300;
            pacer.update(start + SAMPLE * i, delay, i.into());
        }
        let probe = pacer.bytes_per_sec.unwrap();
        assert!(probe > 64_000.0);
        pacer.bytes = 3300;
        pacer.update(start + SAMPLE * 5, delay + Duration::from_millis(4), 5);
        assert!(pacer.bytes_per_sec.unwrap() < probe);
    }

    #[test]
    fn repeated_random_loss_at_stable_delay_does_not_ratchet_down_the_rate() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        pacer.bytes_per_sec = Some(2_000_000.0);
        pacer.last_delay = Duration::from_millis(20);
        for i in 1..=20 {
            pacer.bytes = if i == 7 { 1100 } else { 100_000 };
            let delay = Duration::from_millis(20 + u64::from(i % 3));
            pacer.update(start + SAMPLE * i, delay, i.into());
            assert!(pacer.bytes_per_sec.unwrap() >= 2_000_000.0);
        }
        assert!(pacer.bytes_per_sec.unwrap() > 2_000_000.0);
        pacer.bytes = 1100;
        let rate = pacer.bytes_per_sec.unwrap();
        pacer.update(start + SAMPLE * 21, Duration::from_millis(50), 21);
        assert!(pacer.bytes_per_sec.unwrap() >= rate * 0.75);
    }

    #[test]
    fn a_full_queue_drains_but_a_permanently_higher_rtt_still_recovers() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        let mut sample = |i: u32| {
            pacer.bytes = 100_000;
            pacer.update(start + SAMPLE * i, Duration::from_millis(60), i.into());
            pacer.bytes_per_sec.unwrap()
        };
        let initial = sample(1);
        sample(2);
        sample(3);
        let drained = sample(4);
        assert!(drained < initial);
        assert!(sample(5) > drained);
    }

    #[test]
    fn idle_time_is_not_a_rate_sample() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        pacer.record(start + SAMPLE, 1200);
        assert_eq!(pacer.sample_start, start + SAMPLE);
        pacer.bytes_per_sec = Some(1_000_000.0);
        pacer.record(start + SAMPLE * 2, 1100);
        assert_eq!(pacer.bytes_per_sec, None);
        assert_eq!(pacer.bytes, 1100);
        assert_eq!(pacer.sample_start, start + SAMPLE * 2);
    }

    #[test]
    fn a_busy_path_shortens_but_cannot_extend_the_video_deadline() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        let limit = Duration::from_millis(50);
        pacer.record(start, 1100);
        pacer.last_delay = QUEUE_LOW;
        assert_eq!(pacer.queue_age(limit, start), limit);
        pacer.last_delay += Duration::from_millis(12);
        assert_eq!(pacer.queue_age(limit, start), Duration::from_millis(26));
        pacer.last_delay = Duration::from_secs(1);
        assert_eq!(pacer.queue_age(limit, start), Duration::from_millis(20));
        assert_eq!(pacer.queue_age(Duration::ZERO, start), Duration::ZERO);
        assert_eq!(pacer.queue_age(limit, start + SAMPLE), limit);
    }

    #[test]
    fn a_sparse_sample_without_congestion_does_not_reduce_the_video_rate() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        let moderate = Duration::from_millis(10);
        pacer.bytes = 200_000;
        pacer.update(start + SAMPLE, moderate, 0);
        let before = pacer.bytes_per_sec.unwrap();
        pacer.bytes = 1100;
        pacer.update(start + SAMPLE * 2, moderate, 0);
        assert_eq!(pacer.bytes_per_sec, Some(before));
    }
}
