// SPDX-License-Identifier: GPL-3.0-only
//! Limit video admission when the bottleneck queue grows faster than QUIC
//! reacts. Once video reaches that queue, local priority cannot protect input.

use std::time::{Duration, Instant};

const SAMPLE: Duration = Duration::from_millis(50);
const QUEUE_HIGH: Duration = Duration::from_millis(20);
const QUEUE_LOW: Duration = Duration::from_millis(10);

pub(crate) struct VideoPacer {
    sample_start: Instant,
    last_sent: Instant,
    bytes: u64,
    last_delay: Duration,
    lost_packets: u64,
    bytes_per_sec: Option<f64>,
    next: Instant,
}

impl VideoPacer {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            sample_start: now,
            last_sent: now,
            bytes: 0,
            last_delay: Duration::ZERO,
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
        if now.duration_since(self.last_sent) >= SAMPLE {
            *self = Self::new(now);
        }
        self.last_sent = now;
        self.bytes += size as u64;
    }

    fn update(&mut self, now: Instant, delay: Duration, lost_packets: u64) {
        let elapsed = now.duration_since(self.sample_start);
        let sent_rate = self.bytes as f64 / elapsed.as_secs_f64();
        let growing = delay > self.last_delay + Duration::from_millis(5);
        let draining = delay + Duration::from_millis(3) < self.last_delay;

        if delay > QUEUE_HIGH && !draining && (growing || lost_packets > self.lost_packets) {
            // On rising delay, reduce only video. Input, audio and streams bypass this gate.
            let rate = self.bytes_per_sec.unwrap_or(sent_rate);
            self.bytes_per_sec = Some((rate * 0.75).max(64_000.0));
        } else if let Some(rate) = self.bytes_per_sec {
            if delay < QUEUE_LOW || lost_packets == self.lost_packets {
                // Probe for recovery. Stop pacing entirely once the source is limiting.
                self.bytes_per_sec = (rate < 1.5 * sent_rate).then_some(rate * 1.10);
            }
        }
        self.sample_start = now;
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
        assert_eq!(step(31, 11), Some(limited * 1.10));
        assert!(step(4, 12).unwrap() > limited);
        for _ in 0..6 {
            step(3, 12);
        }
        assert_eq!(step(3, 12), None);
    }

    #[test]
    fn idle_time_is_not_a_rate_sample() {
        let start = Instant::now();
        let mut pacer = VideoPacer::new(start);
        pacer.bytes_per_sec = Some(1_000_000.0);
        pacer.bytes = 1200;
        pacer.record(start + SAMPLE * 2, 1100);
        assert_eq!(pacer.bytes_per_sec, None);
        assert_eq!(pacer.bytes, 1100);
        assert_eq!(pacer.sample_start, start + SAMPLE * 2);
    }
}
