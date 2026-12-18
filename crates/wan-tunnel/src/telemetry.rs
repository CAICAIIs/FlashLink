// SPDX-License-Identifier: GPL-3.0-only
//! Lock-free structured telemetry for WAN tunnel diagnostics and adaptive control.

use crate::protocol::UdpRoute;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Per-route atomic UDP datagram counters.
#[derive(Default)]
pub struct RouteCounters {
    pub peak_queued_packets: AtomicU64,
    pub max_queue_wait_us: AtomicU64,
    pub sent_packets: AtomicU64,
    pub recv_packets: AtomicU64,
    pub dropped_queue_full: AtomicU64,
    pub dropped_congestion: AtomicU64,
    pub dropped_expired: AtomicU64,
    pub dropped_oversize: AtomicU64,
    pub sent_bytes: AtomicU64,
    pub recv_bytes: AtomicU64,
}

impl RouteCounters {
    pub(crate) fn observe_depth(&self, packets: usize) {
        self.peak_queued_packets
            .fetch_max(packets as u64, Ordering::Relaxed);
    }

    fn snapshot(&self) -> RouteSnapshot {
        RouteSnapshot {
            peak_queued_packets: self.peak_queued_packets.load(Ordering::Relaxed),
            max_queue_wait_us: self.max_queue_wait_us.load(Ordering::Relaxed),
            sent_packets: self.sent_packets.load(Ordering::Relaxed),
            recv_packets: self.recv_packets.load(Ordering::Relaxed),
            dropped_queue_full: self.dropped_queue_full.load(Ordering::Relaxed),
            dropped_congestion: self.dropped_congestion.load(Ordering::Relaxed),
            dropped_expired: self.dropped_expired.load(Ordering::Relaxed),
            dropped_oversize: self.dropped_oversize.load(Ordering::Relaxed),
            sent_bytes: self.sent_bytes.load(Ordering::Relaxed),
            recv_bytes: self.recv_bytes.load(Ordering::Relaxed),
        }
    }
}

/// Live atomic telemetry shared across all async tasks of a tunnel session.
#[derive(Default)]
pub struct Telemetry {
    pub(crate) final_path: std::sync::OnceLock<QuicSnapshot>,
    pub video: RouteCounters,
    pub control: RouteCounters,
    pub audio: RouteCounters,
    pub unknown_datagrams: AtomicU64,
    pub tcp_streams_opened: AtomicU64,
    pub tcp_streams_active: AtomicU64,
    pub tcp_streams_rejected: AtomicU64,
}

impl Telemetry {
    pub fn route(&self, route: UdpRoute) -> &RouteCounters {
        match route {
            UdpRoute::Video => &self.video,
            UdpRoute::Control => &self.control,
            UdpRoute::Audio => &self.audio,
        }
    }

    pub fn snapshot(&self, conn: Option<&quinn::Connection>) -> TelemetrySnapshot {
        let quic = conn.map(|c| {
            let stats = c.stats();
            QuicSnapshot {
                ipv6: c.remote_address().is_ipv6(),
                rtt_us: c.rtt().as_micros() as u64,
                current_mtu: stats.path.current_mtu,
                max_datagram_size: c.max_datagram_size().unwrap_or(0) as u32,
                udp_tx_datagrams: stats.udp_tx.datagrams,
                udp_rx_datagrams: stats.udp_rx.datagrams,
                lost_packets: stats.path.lost_packets,
                congestion_events: stats.path.congestion_events,
            }
        });
        TelemetrySnapshot {
            video: self.video.snapshot(),
            control: self.control.snapshot(),
            audio: self.audio.snapshot(),
            unknown_datagrams: self.unknown_datagrams.load(Ordering::Relaxed),
            tcp_streams_opened: self.tcp_streams_opened.load(Ordering::Relaxed),
            tcp_streams_active: self.tcp_streams_active.load(Ordering::Relaxed),
            tcp_streams_rejected: self.tcp_streams_rejected.load(Ordering::Relaxed),
            quic,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSnapshot {
    /// High water mark observed by the sender, including the dequeued item.
    #[serde(default)]
    pub peak_queued_packets: u64,
    /// Maximum residence of video actually admitted to Quinn.
    #[serde(default)]
    pub max_queue_wait_us: u64,
    pub sent_packets: u64,
    pub recv_packets: u64,
    pub dropped_queue_full: u64,
    pub dropped_congestion: u64,
    #[serde(default)]
    pub dropped_expired: u64,
    pub dropped_oversize: u64,
    pub sent_bytes: u64,
    pub recv_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuicSnapshot {
    #[serde(default)]
    pub ipv6: bool,
    pub rtt_us: u64,
    pub current_mtu: u16,
    pub max_datagram_size: u32,
    pub udp_tx_datagrams: u64,
    pub udp_rx_datagrams: u64,
    pub lost_packets: u64,
    pub congestion_events: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub video: RouteSnapshot,
    pub control: RouteSnapshot,
    pub audio: RouteSnapshot,
    pub unknown_datagrams: u64,
    pub tcp_streams_opened: u64,
    pub tcp_streams_active: u64,
    pub tcp_streams_rejected: u64,
    pub quic: Option<QuicSnapshot>,
}

impl RouteSnapshot {
    fn local_drops(&self) -> u64 {
        self.dropped_queue_full
            .saturating_add(self.dropped_congestion)
            .saturating_add(self.dropped_expired)
            .saturating_add(self.dropped_oversize)
    }
}

impl TelemetrySnapshot {
    /// Same bounded fields on both devices. No peer or candidate addresses.
    /// RTT/loss describe the QUIC connection and drops are local TX counts.
    pub fn path_metrics(&self, path: &QuicSnapshot) -> String {
        format!(
            "family={} mtu={} datagram={} rtt_us={} lost={} control_drop={} audio_drop={}",
            if path.ipv6 { "ipv6" } else { "ipv4" },
            path.current_mtu,
            path.max_datagram_size,
            path.rtt_us,
            path.lost_packets,
            self.control.local_drops(),
            self.audio.local_drops()
        )
    }
}
