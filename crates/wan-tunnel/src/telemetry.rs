// SPDX-License-Identifier: GPL-3.0-only
//! Lock-free structured telemetry for WAN tunnel diagnostics and adaptive control.

use crate::protocol::UdpRoute;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Per-route atomic UDP datagram counters.
#[derive(Default)]
pub struct RouteCounters {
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
    fn snapshot(&self) -> RouteSnapshot {
        RouteSnapshot {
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
