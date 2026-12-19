// SPDX-License-Identifier: GPL-3.0-only
//! Unified Rust QUIC tunnel for FlashLink WAN streaming (RFC #120).
//!
//! Experimental alternative to the WebRTC DataChannel bridge using a
//! single event-driven QUIC (RFC 9000) + Unreliable Datagrams (RFC 9221) tunnel
//! featuring mutual X.509 SHA-256 fingerprint authentication, BBR congestion
//! control, DPLPMTUD, strict `Control > Audio > Video` priority scheduling, and
//! lock-free structured telemetry.

pub mod auth;
mod binding;
pub mod bridge;
pub mod config;
mod first_flight;
#[cfg(feature = "native-ice")]
pub mod ice_agent;
pub use flashlink_wan_signaling::ice as ice_signaling;
mod pacing;
pub mod protocol;
mod runtime;
pub mod telemetry;
#[cfg(windows)]
mod timer;

pub use auth::{build_client_config, build_server_config, parse_fingerprint, Identity};
#[cfg(feature = "native-ice")]
pub use binding::NetworkIce;
pub use binding::{PairedSession, TunnelError};
pub use bridge::{ClientBridge, HostBridge, NominatedIce};
pub use config::{ClientBridgeConfig, CongestionControl, HostBridgeConfig, TransportTuning};
pub use protocol::{
    validate_base_port, Priority, TcpRoute, UdpRoute, ALPN, MAX_BASE_PORT, MAX_TCP_FLOWS,
    MAX_UDP_DATAGRAM, MIN_BASE_PORT, WIRE_VERSION,
};
pub use runtime::runtime_worker_threads;
pub use telemetry::{QuicSnapshot, RouteSnapshot, Telemetry, TelemetrySnapshot};
