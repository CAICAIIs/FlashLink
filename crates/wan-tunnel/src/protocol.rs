// SPDX-License-Identifier: GPL-3.0-only
//! Wire framing and route tables for the `flashlink-wan/2` QUIC tunnel.

use std::io;

/// ALPN identifier negotiated over TLS 1.3 during the QUIC handshake.
pub const ALPN: &[u8] = b"flashlink-wan/2";

/// Stream framing header version byte for TCP-over-QUIC bidirectional streams.
pub const WIRE_VERSION: u8 = 1;

/// Valid GameStream base port range (matches existing WAN coordinator & bridge checks).
pub const MIN_BASE_PORT: u16 = 1032;
pub const MAX_BASE_PORT: u16 = 65514;

/// Maximum concurrent forwarded TCP streams per tunnel session.
pub const MAX_TCP_FLOWS: usize = 24;

/// Maximum local UDP payload size accepted from loopback.
pub const MAX_UDP_DATAGRAM: usize = 16384;

/// Validate that `base` keeps all GameStream port offsets within `[1024, 65535]`.
pub fn validate_base_port(base: u16) -> io::Result<u16> {
    if (MIN_BASE_PORT..=MAX_BASE_PORT).contains(&base) {
        Ok(base)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("base port {base} outside valid range {MIN_BASE_PORT}..={MAX_BASE_PORT}"),
        ))
    }
}

/// Allowlisted TCP channels forwarded over QUIC bidirectional streams.
///
/// Only pinned host control/streaming endpoints are reachable; management APIs
/// and arbitrary ports are never exposed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TcpRoute {
    /// Session-scoped mutual-TLS sidecar (`base - 8` on client, ephemeral sidecar port on host).
    Session = 0,
    /// Authenticated GameStream HTTPS endpoint (`base - 5`).
    Https = 1,
    /// GameStream RTSP handshake endpoint (`base + 21`).
    Rtsp = 2,
}

impl TcpRoute {
    pub const ALL: [Self; 3] = [Self::Session, Self::Https, Self::Rtsp];

    pub const fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Session),
            1 => Some(Self::Https),
            2 => Some(Self::Rtsp),
            _ => None,
        }
    }

    pub const fn offset(self) -> i16 {
        match self {
            Self::Session => -8,
            Self::Https => -5,
            Self::Rtsp => 21,
        }
    }

    /// Compute the loopback port for a validated `base` port.
    pub const fn port(self, base: u16) -> u16 {
        (base as i32 + self.offset() as i32) as u16
    }

    pub const fn encode_header(self) -> [u8; 2] {
        [WIRE_VERSION, self as u8]
    }

    pub const fn decode_header(header: [u8; 2]) -> Option<Self> {
        if header[0] != WIRE_VERSION {
            return None;
        }
        Self::from_wire(header[1])
    }
}

/// Scheduling priority class for forwarded UDP datagrams.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// Video media frames (`+9`): bursty, early-drop under congestion to bound latency.
    Low = 0,
    /// Audio packets (`+11`): low bandwidth, protected from video queue buildup.
    Medium = 1,
    /// ENet control, input, and RTT probes (`+10`): always scheduled first.
    High = 2,
}

/// Allowlisted UDP channels forwarded over QUIC unreliable datagrams (RFC 9221).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UdpRoute {
    /// Video RTP/FEC stream (`base + 9`).
    Video = 0,
    /// ENet control, input, and RTT stream (`base + 10`).
    Control = 1,
    /// Audio RTP/Opus stream (`base + 11`).
    Audio = 2,
}

impl UdpRoute {
    pub const ALL: [Self; 3] = [Self::Video, Self::Control, Self::Audio];

    pub const fn from_wire(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Video),
            1 => Some(Self::Control),
            2 => Some(Self::Audio),
            _ => None,
        }
    }

    pub const fn offset(self) -> i16 {
        match self {
            Self::Video => 9,
            Self::Control => 10,
            Self::Audio => 11,
        }
    }

    /// Compute the loopback port for a validated `base` port.
    pub const fn port(self, base: u16) -> u16 {
        (base as i32 + self.offset() as i32) as u16
    }

    pub const fn priority(self) -> Priority {
        match self {
            Self::Control => Priority::High,
            Self::Audio => Priority::Medium,
            Self::Video => Priority::Low,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_port_validation_bounds() {
        assert!(validate_base_port(MIN_BASE_PORT - 1).is_err());
        assert!(validate_base_port(MAX_BASE_PORT + 1).is_err());
        assert_eq!(validate_base_port(47989).unwrap(), 47989);
        assert_eq!(TcpRoute::Session.port(47989), 47981);
        assert_eq!(TcpRoute::Https.port(47989), 47984);
        assert_eq!(TcpRoute::Rtsp.port(47989), 48010);
        assert_eq!(UdpRoute::Video.port(47989), 47998);
        assert_eq!(UdpRoute::Control.port(47989), 47999);
        assert_eq!(UdpRoute::Audio.port(47989), 48000);
    }

    #[test]
    fn wire_headers_reject_unknown_versions_and_routes() {
        for route in TcpRoute::ALL {
            assert_eq!(TcpRoute::decode_header(route.encode_header()), Some(route));
        }
        assert_eq!(TcpRoute::decode_header([0, 0]), None);
        assert_eq!(TcpRoute::decode_header([2, 0]), None);
        assert_eq!(TcpRoute::decode_header([WIRE_VERSION, 3]), None);
        for route in UdpRoute::ALL {
            assert_eq!(UdpRoute::from_wire(route as u8), Some(route));
        }
        assert_eq!(UdpRoute::from_wire(3), None);
    }

    #[test]
    fn udp_route_priority_ordering() {
        assert!(UdpRoute::Control.priority() > UdpRoute::Audio.priority());
        assert!(UdpRoute::Audio.priority() > UdpRoute::Video.priority());
    }
}
