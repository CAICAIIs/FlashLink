// SPDX-License-Identifier: GPL-3.0-only
//! Probe RTT starts at the actual UDP send. These extra measurements also
//! count periods lost before a busy load generator got to make that call.

use flashlink_wan_tunnel::RouteSnapshot;
use serde::Serialize;
use std::time::Duration;

pub(super) fn scheduled(seq: u32) -> Duration {
    Duration::from_millis(u64::from(seq) * 20)
}

pub(super) fn on_time(seq: u32, arrival: Duration) -> bool {
    arrival <= scheduled(seq) + Duration::from_millis(200)
}

#[derive(Clone, Copy)]
pub(super) struct Reply {
    pub rtt_ms: f64,
    pub elapsed: Duration,
}

impl Reply {
    pub fn new(seq: u32, sent: Duration, arrival: Duration) -> Self {
        Self {
            rtt_ms: arrival.saturating_sub(sent).as_secs_f64() * 1000.0,
            elapsed: arrival.saturating_sub(scheduled(seq)),
        }
    }
}

#[derive(Serialize)]
pub(super) struct Report {
    pub workers: usize,
    pub control: Timing,
    pub audio: Timing,
}

#[derive(Default, Serialize)]
pub(super) struct Timing {
    max_send_lag_us: u64,
    sends_late_100ms: u32,
    pub replies_within_200ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    tunnel: Option<Counters>,
}

#[derive(Serialize)]
struct Counters {
    client_tx: u64,
    host_rx: u64,
    host_tx: u64,
    client_rx: u64,
}

impl Timing {
    pub(super) fn sent(&mut self, delay: Duration) {
        self.max_send_lag_us = self.max_send_lag_us.max(delay.as_micros() as u64);
        self.sends_late_100ms += u32::from(delay >= Duration::from_millis(100));
    }

    pub(super) fn counters(&mut self, client: &RouteSnapshot, host: &RouteSnapshot) {
        self.tunnel = Some(Counters {
            client_tx: client.sent_packets,
            host_rx: host.recv_packets,
            host_tx: host.sent_packets,
            client_rx: client.recv_packets,
        });
    }
}

#[test]
fn fast_echo_after_late_send_still_misses_the_probe_deadline() {
    let mut timing = Timing::default();
    let period = scheduled(1);
    timing.sent(period);
    timing.sent(9 * period);
    assert_eq!(timing.sends_late_100ms, 1);
    assert_eq!(timing.max_send_lag_us, 180_000);
    assert!(on_time(2, scheduled(2) + 10 * period));
    assert!(!on_time(
        2,
        scheduled(2) + 9 * period + Duration::from_millis(21)
    ));
}
