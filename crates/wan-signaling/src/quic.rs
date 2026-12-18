// SPDX-License-Identifier: GPL-3.0-only
//! Narrow WAN/2 descriptor for the paired direct-UDP experiment. No SDP,
//! candidates, TURN credentials or arbitrary data are carried in this format.
use crate::fingerprint;
use std::net::SocketAddr;

/// A signaling parser capability, never a claim that a tunnel exists.
pub const CAPABILITY: &str = "paired-transport-v2";
pub const OFFER: &str = "FlashLink-QUIC/1 offer quic-v2 direct";
const MAX_ANSWER_BYTES: usize = 160;

/// Only valid after exact equality with OFFER and authorization by the host.
pub fn answer_data(endpoint: SocketAddr, base: u16) -> Result<String, &'static str> {
    if !(1032..=65514).contains(&base)
        || endpoint.port() == 0
        || endpoint.ip().is_unspecified()
        || endpoint.ip().is_multicast()
        || matches!(endpoint, SocketAddr::V4(a) if a.ip().is_broadcast())
        || matches!(endpoint, SocketAddr::V6(a) if a.scope_id() != 0 || a.flowinfo() != 0 || a.ip().to_ipv4_mapped().is_some())
    {
        return Err("invalid paired UDP endpoint or base");
    }
    Ok(format!(
        "FlashLink-QUIC/1 answer quic-v2 direct {} {endpoint} {base}",
        fingerprint(OFFER.as_bytes())
    ))
}

/// Require a canonical numeric endpoint and an exact byte-for-byte answer.
/// The coordinator must never resolve, probe or forward to the parsed address.
/// Clients separately compare it with their independently configured endpoint.
pub fn parse_answer(data: &str) -> Result<(SocketAddr, u16), &'static str> {
    const BAD: &str = "invalid paired QUIC answer";
    if data.len() > MAX_ANSWER_BYTES || !data.is_ascii() {
        return Err(BAD);
    }
    let (prefix, base) = data.rsplit_once(' ').ok_or(BAD)?;
    let (_, addr) = prefix.rsplit_once(' ').ok_or(BAD)?;
    let base = base.parse().map_err(|_| BAD)?;
    let endpoint = addr.parse().map_err(|_| BAD)?;
    // There is a single legal offer. Rebuilding also checks its full hash,
    // the version, role, transport, route policy and absence of extensions.
    if data != answer_data(endpoint, base)? {
        return Err(BAD);
    }
    Ok((endpoint, base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_never_enter_the_legacy_or_pairing_sdp_paths() {
        use crate::{
            transport::{is_plain, Negotiation},
            valid_sdp,
        };
        let mixed =
            format!("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n  {OFFER}\r\n");
        for data in [OFFER, &mixed, &mixed.to_ascii_lowercase()] {
            assert!(!valid_sdp(data.as_bytes(), true));
            assert!(!is_plain(data));
            assert!(Negotiation::from_offer(data).is_err());
        }
    }

    #[test]
    fn canonical_ipv4_and_ipv6_only() {
        for addr in [
            "127.0.0.1:1",
            "[2001:db8::fe]:443",
            "[abcd:abcd:abcd:abcd:abcd:abcd:abcd:abcd]:65535",
        ] {
            let addr = addr.parse().unwrap();
            for base in [1032, 65514] {
                let data = answer_data(addr, base).unwrap();
                assert_eq!(parse_answer(&data), Ok((addr, base)));
            }
        }
        let addr = "127.0.0.1:443".parse().unwrap();
        let answer = answer_data(addr, 47989).unwrap();
        for endpoint in [
            "[::]:1",
            "[::ffff:127.0.0.1]:1",
            "[fe80::1%2]:1",
            "0.0.0.0:1",
            "localhost:443",
            "https://example.test",
            "127.0.0.1:0",
            "127.0.0.1:0443",
            "224.0.0.1:443",
            "[ff02::1]:443",
            "255.255.255.255:443",
        ] {
            assert!(parse_answer(&answer.replace("127.0.0.1:443", endpoint)).is_err());
        }
        for modified in [
            answer.replace(&fingerprint(OFFER.as_bytes()), &"0".repeat(64)),
            answer.replace("direct", "relay"),
            answer.replace("quic-v2", "bridge-v1"),
            answer.replace("47989", "65515"),
            answer.replace(' ', "  "),
            format!("{answer}\n"),
            format!("{answer} extra"),
            format!("{} {answer}", "x".repeat(128)),
        ] {
            assert!(parse_answer(&modified).is_err());
        }
    }
}
