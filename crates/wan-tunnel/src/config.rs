// SPDX-License-Identifier: GPL-3.0-only
//! Configuration and transport tuning for the FlashLink QUIC WAN tunnel.

use crate::protocol::MAX_TCP_FLOWS;
use quinn::congestion::{BbrConfig, CubicConfig, NewRenoConfig};
use quinn::{MtuDiscoveryConfig, TransportConfig, VarInt};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

/// QUIC congestion controller selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CongestionControl {
    /// BBRv1: avoids halving cwnd on isolated packet loss (default for real-time streaming).
    #[default]
    Bbr,
    /// CUBIC: standard loss-based congestion control.
    Cubic,
    /// NewReno: conservative RFC 9002 baseline (useful for A/B benchmarks).
    NewReno,
}

/// Transport, scheduling, and loopback buffer tuning parameters.
#[derive(Clone, Debug)]
pub struct TransportTuning {
    pub congestion_control: CongestionControl,
    /// Initial UDP payload MTU before DPLPMTUD probes higher (default: 1350 bytes).
    pub initial_mtu: u16,
    /// Minimum fallback MTU if DPLPMTUD detects blackholing (default: 1200 bytes).
    pub min_mtu: u16,
    /// Enable RFC 8899 DPLPMTUD to discover the largest non-fragmenting path MTU.
    pub enable_mtu_discovery: bool,
    /// Maximum idle duration before closing a dead session.
    pub max_idle_timeout: Duration,
    /// Periodic QUIC ping interval to keep NAT bindings alive.
    pub keep_alive_interval: Duration,
    /// QUIC datagram receive buffer capacity in bytes.
    pub datagram_receive_buffer_size: usize,
    /// Actual Quinn FIFO limit. Keep this small so queued video cannot delay input.
    /// Control and audio retain their own priority queues outside Quinn.
    pub datagram_send_buffer_size: usize,
    /// Bounded queue capacity for Control (+10) datagrams awaiting transmission.
    pub control_queue_capacity: usize,
    /// Bounded queue capacity for Audio (+11) datagrams awaiting transmission.
    pub audio_queue_capacity: usize,
    /// Video ring capacity in packets, rounded up to a power of two by Tokio.
    pub video_queue_capacity: usize,
    /// Upper bound on unsent video age. Path queueing can shorten this deadline.
    pub video_max_queue_age: Duration,
    /// Socket `SO_RCVBUF` and `SO_SNDBUF` size for local loopback UDP sockets.
    pub loopback_udp_buf_size: usize,
    /// Maximum concurrent forwarded TCP flows.
    pub max_tcp_flows: usize,
    /// Preferred host loopback source IP for peer isolation (`127.0.0.2` where supported).
    pub host_loopback_source: Ipv4Addr,
    /// A host using the source as an authorization boundary must fail closed.
    pub require_host_loopback_source: bool,
}

impl Default for TransportTuning {
    fn default() -> Self {
        Self {
            congestion_control: CongestionControl::Bbr,
            initial_mtu: 1350,
            min_mtu: 1200,
            enable_mtu_discovery: true,
            max_idle_timeout: Duration::from_secs(15),
            keep_alive_interval: Duration::from_secs(4),
            datagram_receive_buffer_size: 2 * 1024 * 1024,
            datagram_send_buffer_size: 8 * 1024,
            control_queue_capacity: 256,
            audio_queue_capacity: 256,
            // Keep a multi-frame keyframe burst intact while the bottleneck
            // drains. Time, rather than a fixed number of frames, limits lag.
            video_queue_capacity: 512,
            video_max_queue_age: Duration::from_millis(50),
            loopback_udp_buf_size: 2 * 1024 * 1024,
            max_tcp_flows: MAX_TCP_FLOWS,
            host_loopback_source: Ipv4Addr::new(127, 0, 0, 2),
            require_host_loopback_source: false,
        }
    }
}

impl TransportTuning {
    /// Paired streaming peers need a prompt transport failure even when
    /// the decoder has stopped producing samples. QUIC's idle timer is
    /// negotiated with the peer and reset by authenticated traffic. A ping
    /// can extend the silent interval by one keep-alive period.
    pub fn paired_streaming() -> Self {
        Self {
            max_idle_timeout: Duration::from_secs(5),
            keep_alive_interval: Duration::from_secs(1),
            ..Self::default()
        }
    }

    /// The client has a separate, configured backup path. Keep enough time
    /// for a brief outage on the primary and avoid waking idle peers faster
    /// on connections where a handoff would not be possible.
    pub fn direct_with_backup() -> Self {
        Self {
            // Budget one unanswered ping plus idle detection for ~4 s,
            // leaving ~1 s for the player check and a fresh TURN room.
            // Keep the ping cadence and allow a 2 s outage plus a ping.
            max_idle_timeout: Duration::from_millis(3250),
            keep_alive_interval: Duration::from_millis(750),
            ..Self::paired_streaming()
        }
    }

    pub fn build_quinn_transport(&self) -> io::Result<Arc<TransportConfig>> {
        self.quinn_transport().map(Arc::new)
    }

    pub(crate) fn streaming_bidi_limit(&self) -> VarInt {
        VarInt::from_u32((self.max_tcp_flows as u32).saturating_add(8))
    }

    pub(crate) fn quinn_transport(&self) -> io::Result<TransportConfig> {
        if self.min_mtu < 1200 || self.initial_mtu < self.min_mtu {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid MTU bounds (require 1200 <= min_mtu <= initial_mtu)",
            ));
        }
        if self.datagram_send_buffer_size < usize::from(self.initial_mtu) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "datagram send buffer must fit an initial MTU",
            ));
        }
        let mut transport = TransportConfig::default();
        match self.congestion_control {
            CongestionControl::Bbr => {
                // The Quinn default opens with 200 datagrams, enough to overflow
                // a 10 Mbps uplink before the first RTT sample comes back.
                let mut bbr = BbrConfig::default();
                bbr.initial_window(64 * 1024);
                transport.congestion_controller_factory(Arc::new(bbr));
            }
            CongestionControl::Cubic => {
                transport.congestion_controller_factory(Arc::new(CubicConfig::default()));
            }
            CongestionControl::NewReno => {
                transport.congestion_controller_factory(Arc::new(NewRenoConfig::default()));
            }
        }
        // A frame burst can have a full FIFO reordered within a few milliseconds.
        // Leave the RTT-based loss threshold intact for sparse control traffic.
        transport.packet_threshold(16);
        transport.initial_mtu(self.initial_mtu);
        transport.min_mtu(self.min_mtu);
        if self.enable_mtu_discovery {
            transport.mtu_discovery_config(Some(MtuDiscoveryConfig::default()));
        } else {
            transport.mtu_discovery_config(None);
        }
        let idle = self
            .max_idle_timeout
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid idle timeout"))?;
        transport.max_idle_timeout(Some(idle));
        transport.keep_alive_interval(Some(self.keep_alive_interval));
        transport.datagram_receive_buffer_size(Some(self.datagram_receive_buffer_size));
        transport.datagram_send_buffer_size(self.datagram_send_buffer_size);
        transport.max_concurrent_bidi_streams(self.streaming_bidi_limit());
        // Reserve 1 unidirectional stream for the host-to-client session readiness signal.
        transport.max_concurrent_uni_streams(VarInt::from_u32(1));
        Ok(transport)
    }
}

/// Configuration for the host-side WAN tunnel bridge.
#[derive(Clone, Debug)]
pub struct HostBridgeConfig {
    /// GameStream base port on the local host (e.g. `47989`).
    pub base_port: u16,
    /// Ephemeral local sidecar control port (`Session` TCP route target).
    pub sidecar_port: u16,
    /// Local UDP bind address for the QUIC server endpoint.
    pub bind_addr: SocketAddr,
    /// Authorized paired client's 64-char lowercase hex SHA-256 certificate fingerprint.
    pub expected_client_fingerprint: String,
    pub tuning: TransportTuning,
}

/// Configuration for the client-side WAN tunnel bridge.
#[derive(Clone, Debug)]
pub struct ClientBridgeConfig {
    /// Local GameStream base port exposed on `127.0.0.1` for the player.
    pub base_port: u16,
    /// Local UDP bind address for the QUIC client endpoint (e.g. `0.0.0.0:0`).
    pub bind_addr: SocketAddr,
    /// Remote host QUIC UDP endpoint address.
    pub remote_addr: SocketAddr,
    /// Authorized paired host's 64-char lowercase hex SHA-256 certificate fingerprint.
    pub expected_host_fingerprint: String,
    pub tuning: TransportTuning,
}
