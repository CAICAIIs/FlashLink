// SPDX-License-Identifier: GPL-3.0-only
//! Complete, non-trickle UDP descriptions for paired QUIC discovery.
//! These functions check syntax and offer binding only. Authenticate the
//! envelope and authorize the peer before giving any description to ICE.
use crate::fingerprint;
use std::net::{IpAddr, SocketAddr};

/// Coordinator parser capability. The host must separately sign its presence.
pub const CAPABILITY: &str = "paired-quic-ice-v1";
pub const TURN_CAPABILITY: &str = "paired-quic-ice-turn-v1";
/// An ICE + personal TURN host that cannot accept compatibility SDP.
pub const ONLY_CAPABILITY: &str = "paired-quic-only-v1";
pub const MAX_CANDIDATES: usize = 16;
const OFFER: &str = "FlashLink-QUIC/1 offer quic-v2 ice-udp\r\n";
const ANSWER: &str = "FlashLink-QUIC/1 answer quic-v2 ice-udp ";
const TURN_OFFER: &str = "FlashLink-QUIC/1 offer quic-v2 ice-turn-udp\r\n";
const TURN_ANSWER: &str = "FlashLink-QUIC/1 answer quic-v2 ice-turn-udp ";
const BAD: &str = "invalid paired QUIC ICE description";

/// Applied both when gathering locally and before accepting a remote address.
/// Allow private LAN addresses and IPv6 global unicast/ULA. Never resolve names.
pub fn valid_candidate(addr: SocketAddr) -> bool {
    if addr.port() < 1024 {
        return false;
    }
    match addr {
        SocketAddr::V4(a) => {
            let ip = a.ip();
            matches!(ip.octets()[0], 1..=223) && !ip.is_loopback() && !ip.is_link_local()
        }
        SocketAddr::V6(a) => {
            a.scope_id() == 0
                && a.flowinfo() == 0
                && matches!(a.ip().octets()[0], 0x20..=0x3f | 0xfc..=0xfd)
        }
    }
}

fn credential<'a>(
    line: Option<&'a str>,
    prefix: &str,
    len: usize,
) -> Result<&'a str, &'static str> {
    let token = line.and_then(|s| s.strip_prefix(prefix)).ok_or(BAD)?;
    if token.len() != len
        || !token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
    {
        return Err(BAD);
    }
    Ok(token)
}

// Match the pinned libjuice serializer, including its srflx privacy placeholder.
// Extra attributes, multiple components and alternate spellings are disallowed.
fn candidate(line: &str) -> Result<SocketAddr, &'static str> {
    let fields = line.strip_prefix("a=candidate:").ok_or(BAD)?;
    let (foundation, fields) = fields.split_once(" 1 UDP ").ok_or(BAD)?;
    let (priority, fields) = fields.split_once(' ').ok_or(BAD)?;
    let (ip, port) = fields.split_once(' ').ok_or(BAD)?;
    let addr = SocketAddr::new(
        ip.parse::<IpAddr>().map_err(|_| BAD)?,
        port.parse().map_err(|_| BAD)?,
    );
    for number in [foundation, priority] {
        let n = number.parse::<i32>().map_err(|_| BAD)?;
        if n <= 0 || number != n.to_string() {
            return Err(BAD);
        }
    }
    if !valid_candidate(addr) || ip != addr.ip().to_string() || port != addr.port().to_string() {
        return Err(BAD);
    }
    Ok(addr)
}

fn parts(description: &str) -> Result<(&str, impl Iterator<Item = &str>), &'static str> {
    if description.len() > 4096 || !description.is_ascii() {
        return Err(BAD);
    }
    let mut lines = description
        .strip_suffix("\r\na=end-of-candidates\r\na=ice-options:ice2\r\n")
        .ok_or(BAD)?
        .split("\r\n");
    credential(lines.next(), "a=ice-ufrag:", 4)?;
    let password = credential(lines.next(), "a=ice-pwd:", 22)?;
    Ok((password, lines))
}

fn parse(description: &str) -> Result<(&str, Vec<SocketAddr>), &'static str> {
    let (password, lines) = parts(description)?;
    let mut addresses = Vec::new();
    for line in lines {
        let fields = line
            .strip_suffix(" typ host")
            .or_else(|| line.strip_suffix(" typ srflx raddr 0.0.0.0 rport 0"))
            .ok_or(BAD)?;
        let addr = candidate(fields)?;
        if addresses.len() == MAX_CANDIDATES || addresses.contains(&addr) {
            return Err(BAD);
        }
        addresses.push(addr);
    }
    if addresses.is_empty() {
        return Err(BAD);
    }
    Ok((password, addresses))
}

// The client owns the allocation. Only its IPv4 relay endpoint and session
// ICE credentials are signed. No direct candidate, related address, TURN
// server, username or password is part of the relay offer.
fn parse_relay(description: &str) -> Result<(&str, SocketAddr), &'static str> {
    let (password, mut lines) = parts(description)?;
    let fields = lines
        .next()
        .and_then(|line| line.strip_suffix(" typ relay raddr 0.0.0.0 rport 0"))
        .ok_or(BAD)?;
    let addr = candidate(fields)?;
    if !addr.is_ipv4() || lines.next().is_some() {
        return Err(BAD);
    }
    Ok((password, addr))
}

pub fn relay_candidate(description: &str) -> Result<SocketAddr, &'static str> {
    Ok(parse_relay(description)?.1)
}

pub fn candidates(description: &str) -> Result<Vec<SocketAddr>, &'static str> {
    Ok(parse(description)?.1)
}

pub fn offer_data(description: &str) -> Result<String, &'static str> {
    parse(description)?;
    Ok(format!("{OFFER}{description}"))
}

pub fn parse_offer(data: &str) -> Result<&str, &'static str> {
    let description = data.strip_prefix(OFFER).ok_or(BAD)?;
    parse(description)?;
    Ok(description)
}

pub fn turn_offer_data(description: &str) -> Result<String, &'static str> {
    parse_relay(description)?;
    Ok(format!("{TURN_OFFER}{description}"))
}

pub fn parse_turn_offer(data: &str) -> Result<&str, &'static str> {
    let description = data.strip_prefix(TURN_OFFER).ok_or(BAD)?;
    parse_relay(description)?;
    Ok(description)
}

enum Route {
    Direct,
    ClientRelay,
}

fn answer_header(
    route: Route,
    offer_data: &str,
    description: &str,
    base: u16,
) -> Result<String, &'static str> {
    let (host_pwd, host_addrs) = parse(description)?;
    let (prefix, client_pwd) = match route {
        Route::Direct => (ANSWER, parse(offer_data.strip_prefix(OFFER).ok_or(BAD)?)?.0),
        Route::ClientRelay => {
            if !host_addrs.iter().any(SocketAddr::is_ipv4) {
                return Err(BAD);
            }
            (
                TURN_ANSWER,
                parse_relay(offer_data.strip_prefix(TURN_OFFER).ok_or(BAD)?)?.0,
            )
        }
    };
    if !(1032..=65514).contains(&base) || client_pwd == host_pwd {
        return Err(BAD);
    }
    Ok(format!(
        "{prefix}{} {base}\r\n",
        fingerprint(offer_data.as_bytes())
    ))
}

pub fn answer_data(offer_data: &str, description: &str, base: u16) -> Result<String, &'static str> {
    let header = answer_header(Route::Direct, offer_data, description, base)?;
    Ok(format!("{header}{description}"))
}

pub fn parse_answer<'a>(
    offer_data: &str,
    data: &'a str,
    base: u16,
) -> Result<&'a str, &'static str> {
    let (_, description) = data.split_once("\r\n").ok_or(BAD)?;
    let header = answer_header(Route::Direct, offer_data, description, base)?;
    data.strip_prefix(&header).ok_or(BAD)
}

pub fn turn_answer_data(
    offer_data: &str,
    description: &str,
    base: u16,
) -> Result<String, &'static str> {
    let header = answer_header(Route::ClientRelay, offer_data, description, base)?;
    Ok(format!("{header}{description}"))
}

pub fn parse_turn_answer<'a>(
    offer_data: &str,
    data: &'a str,
    base: u16,
) -> Result<&'a str, &'static str> {
    let (_, description) = data.split_once("\r\n").ok_or(BAD)?;
    let header = answer_header(Route::ClientRelay, offer_data, description, base)?;
    data.strip_prefix(&header).ok_or(BAD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{quic, transport, valid_sdp};

    const CLIENT: &str = "a=ice-ufrag:Ab+/\r\na=ice-pwd:0123456789abcdefghij+/\r\n\
        a=candidate:1 1 UDP 2130706431 10.0.0.2 45000 typ host\r\n\
        a=candidate:2 1 UDP 1694498815 192.0.2.2 45001 typ srflx raddr 0.0.0.0 rport 0\r\n\
        a=candidate:3 1 UDP 1234 2001:db8::2 65535 typ host\r\n\
        a=end-of-candidates\r\na=ice-options:ice2\r\n";
    const RELAY: &str = "a=ice-ufrag:tuRN\r\na=ice-pwd:0123456789abcdefghijXY\r\n\
        a=candidate:1 1 UDP 16777215 192.0.2.9 51000 typ relay raddr 0.0.0.0 rport 0\r\n\
        a=end-of-candidates\r\na=ice-options:ice2\r\n";

    #[test]
    fn client_relay_is_exactly_one_udp_allocation_with_no_related_address_or_turn_config() {
        assert_eq!(
            relay_candidate(RELAY),
            Ok("192.0.2.9:51000".parse().unwrap())
        );
        assert!(candidates(RELAY).is_err());
        assert!(relay_candidate(CLIENT).is_err());
        for (before, after) in [
            ("192.0.2.9", "2001:db8::4"),
            ("192.0.2.9", "127.0.0.1"),
            ("192.0.2.9", "turn.example"),
            ("51000", "80"),
            ("51000", "051000"),
            ("UDP", "TCP"),
            ("typ relay", "typ srflx"),
            ("raddr 0.0.0.0", "raddr 10.0.0.2"),
            ("rport 0", "rport 5000"),
            ("rport 0", "rport 0\r\na=turn-user:private"),
            (
                "rport 0",
                "rport 0\r\na=candidate:2 1 UDP 1 192.0.2.1 5000 typ host",
            ),
            (
                "rport 0",
                "rport 0\r\na=candidate:2 1 UDP 1 192.0.2.1 5000 typ relay raddr 0.0.0.0 rport 0",
            ),
        ] {
            let invalid = RELAY.replace(before, after);
            assert!(turn_offer_data(&invalid).is_err(), "{before} -> {after}");
            assert!(parse_turn_offer(&format!("{TURN_OFFER}{invalid}")).is_err());
        }
    }

    #[test]
    fn client_relay_requires_a_bound_direct_host_answer() {
        let offer = turn_offer_data(RELAY).unwrap();
        assert_eq!(parse_turn_offer(&offer), Ok(RELAY));
        assert!(parse_offer(&offer).is_err());
        assert!(parse_offer(&offer.replace("ice-turn-udp", "ice-udp")).is_err());
        assert!(parse_turn_offer(&offer_data(CLIENT).unwrap()).is_err());
        assert!(answer_data(&offer, CLIENT, 47989).is_err());
        assert!(turn_answer_data(&offer, RELAY, 47989).is_err());
        assert!(turn_answer_data(&offer, &CLIENT.replace("ij+/", "ijXY"), 47989).is_err());
        let ipv6_only = CLIENT
            .replace("10.0.0.2", "fd00::1")
            .replace("192.0.2.2", "fd00::2");
        assert!(turn_answer_data(&offer, &ipv6_only, 47989).is_err());
        let answer = turn_answer_data(&offer, CLIENT, 47989).unwrap();
        assert_eq!(parse_turn_answer(&offer, &answer, 47989), Ok(CLIENT));
        assert!(parse_answer(&offer, &answer, 47989).is_err());
        assert!(
            parse_turn_answer(&offer, &answer.replace("ice-turn-udp", "ice-udp"), 47989).is_err()
        );
        assert!(parse_turn_answer(&offer, &answer, 47990).is_err());
        assert!(parse_turn_answer(&offer.replace("51000", "51001"), &answer, 47989).is_err());
        assert!(parse_turn_answer(&offer, &answer.replace("srflx", "relay"), 47989).is_err());
        for data in [offer, answer] {
            let mixed =
                format!("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n{data}");
            assert!(!valid_sdp(mixed.as_bytes(), true));
            assert!(!transport::is_plain(&mixed));
        }
    }

    #[test]
    fn exact_signed_bytes_bind_both_descriptions_and_base() {
        let offer = offer_data(CLIENT).unwrap();
        assert_eq!(parse_offer(&offer), Ok(CLIENT));
        assert_eq!(
            candidates(CLIENT).unwrap(),
            ["10.0.0.2:45000", "192.0.2.2:45001", "[2001:db8::2]:65535"]
                .map(|s| s.parse::<SocketAddr>().unwrap())
        );
        let host = CLIENT
            .replace("Ab+/", "Cd+/")
            .replace("ij+/", "kl+/")
            .replace("4500", "4600");
        let answer = answer_data(&offer, &host, 47989).unwrap();
        assert_eq!(parse_answer(&offer, &answer, 47989), Ok(host.as_str()));
        assert!(parse_answer(&offer, &answer, 47990).is_err());
        assert!(parse_answer(&offer.replace("45001", "45002"), &answer, 47989).is_err());
        assert!(parse_answer(&offer.replace("ij+/", "xy+/"), &answer, 47989).is_err());
        assert!(parse_answer(&offer, &answer.replace("UDP", "TCP"), 47989).is_err());
        assert!(answer_data(&offer, &CLIENT.replace("Ab+/", "Cd+/"), 47989).is_err());
        assert!(answer_data(&offer, &host, 1031).is_err());
        assert!(answer_data(&offer, &host, 65515).is_err());
        assert!(answer_data(quic::OFFER, &host, 47989).is_err());
        assert!(parse_offer(&offer.replace("ice-udp", "ice-direct")).is_err());
        assert!(quic::parse_answer(&answer).is_err());
        for data in [offer, answer] {
            let mixed =
                format!("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n{data}");
            for payload in [&data, &mixed] {
                assert!(!valid_sdp(payload.as_bytes(), true));
                assert!(!transport::is_plain(payload));
            }
        }
    }

    #[test]
    fn only_complete_canonical_single_component_udp_descriptions() {
        for (before, after) in [
            ("\r\n", "\n"),
            ("Ab+/", "Ab+"),
            ("Ab+/", "Ab=+"),
            ("ij+/", "ij+"),
            ("Ab+/", "Ab+/\r\na=ice-ufrag:xxxx"),
            ("candidate:1", "candidate:01"),
            ("1 UDP", "2 UDP"),
            ("UDP", "udp"),
            ("UDP", "TCP"),
            ("UDP", "UDP "),
            ("2130706431", "2147483648"),
            ("2130706431", "0"),
            ("1234", "+1234"),
            ("45000", "045000"),
            ("45000", "65536"),
            ("45000", "1023"),
            ("host", "host generation 0"),
            ("host", "prflx"),
            ("srflx", "relay"),
            (" raddr 0.0.0.0 rport 0", ""),
            ("rport 0", "rport 9999"),
            ("end-of-candidates", "x-flashlink-client-turn:1"),
            ("ice2", "ice2 trickle"),
            ("ice2", "ice2\0"),
            ("ice2", "ice2\r\n"),
            (
                "ice2",
                "ice2\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel",
            ),
            ("192.0.2.2 45001", "10.0.0.2 45000"),
        ] {
            assert!(
                offer_data(&CLIENT.replace(before, after)).is_err(),
                "{before} -> {after}"
            );
        }
    }

    #[test]
    fn only_unambiguous_unicast_addresses_and_bounded_lists() {
        for bad in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.2",
            "169.254.1.1",
            "224.0.0.1",
            "255.255.255.255",
            "10.0.0.02",
            "localhost",
            "127.1",
            "::",
            "::1",
            "fe80::1",
            "ff02::1",
            "2001:DB8::1",
            "2001:db8::1%2",
            "::ffff:10.0.0.2",
            "::a00:2",
            "[2001:db8::2]",
        ] {
            assert!(
                offer_data(&CLIENT.replace("10.0.0.2", bad)).is_err(),
                "{bad}"
            );
        }
        let (start, _) = CLIENT.split_once("a=candidate:").unwrap();
        let mut list = start.to_owned();
        for count in 0..=MAX_CANDIDATES + 1 {
            let description = format!("{list}a=end-of-candidates\r\na=ice-options:ice2\r\n");
            assert_eq!(
                offer_data(&description).is_ok(),
                (1..=MAX_CANDIDATES).contains(&count)
            );
            let index = count + 1;
            list.push_str(&format!(
                "a=candidate:{index} 1 UDP {index} fd00::{index} 1024 typ host\r\n"
            ));
        }
    }
}
