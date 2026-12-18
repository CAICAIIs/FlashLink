// SPDX-License-Identifier: GPL-3.0-only
//! Phase 2C loopback lab. Only the pinned libjuice agent's complete, single
//! UDP candidate is allowed. Never pass unverified text to the ICE engine.
use super::{PairedSession, Path, TunnelError};
use crate::validate_base_port;
use flashlink_wan_signaling::{fingerprint, unix_time, Envelope, UNPAIRED_HOST_SENTINEL};
use std::net::{Ipv4Addr, SocketAddr};

const OFFER: &str = "FlashLink-QUIC/1 offer quic-v2 ice-direct\r\n";
const ANSWER: &str = "FlashLink-QUIC/1 answer quic-v2 ice-direct ";

fn ice_chars(value: &str) -> bool {
    value
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
}

fn candidate(description: &str) -> Option<SocketAddr> {
    if description.len() > 256 {
        return None;
    }
    let (ufrag, rest) = description
        .strip_prefix("a=ice-ufrag:")?
        .split_once("\r\na=ice-pwd:")?;
    let (password, rest) = rest.split_once("\r\na=candidate:")?;
    if ufrag.len() != 4 || !ice_chars(ufrag) || password.len() != 22 || !ice_chars(password) {
        return None;
    }
    let line = rest.strip_suffix("\r\na=end-of-candidates\r\na=ice-options:ice2\r\n")?;
    let fields = line
        .strip_suffix(" typ host")
        .or_else(|| line.strip_suffix(" typ srflx raddr 0.0.0.0 rport 0"))?;
    let (foundation, fields) = fields.split_once(" 1 UDP ")?;
    let (priority, port) = fields.split_once(" 127.0.0.1 ")?;
    let p = priority.parse::<u32>().ok()?;
    let n = port.parse::<u16>().ok()?;
    if !(1..=32).contains(&foundation.len())
        || !ice_chars(foundation)
        || !(1..=i32::MAX as u32).contains(&p)
        || priority != p.to_string()
        || n < 1024
        || port != n.to_string()
    {
        return None;
    }
    Some((Ipv4Addr::LOCALHOST, n).into())
}

fn signed_offer(offer: &Envelope) -> Result<&str, TunnelError> {
    if offer.op != "offer" {
        return Err(TunnelError::Protocol);
    }
    if offer.host == UNPAIRED_HOST_SENTINEL || offer.host == offer.client {
        return Err(TunnelError::Identity);
    }
    offer
        .verify(unix_time())
        .map_err(|_| TunnelError::Identity)?;
    let ice = offer
        .data
        .strip_prefix(OFFER)
        .ok_or(TunnelError::Protocol)?;
    PairedSession::ice_candidate(ice)?;
    Ok(ice)
}

fn answer_header(offer: &Envelope, base: u16) -> Result<String, TunnelError> {
    validate_base_port(base).map_err(|_| TunnelError::Protocol)?;
    Ok(format!(
        "{ANSWER}{} {base}\r\n",
        fingerprint(offer.data.as_bytes())
    ))
}

impl PairedSession {
    /// Parse the lab's one allowed loopback address. This checks the syntax
    /// only. Remote data must come from verify_ice_offer or verify_ice_pair.
    pub fn ice_candidate(description: &str) -> Result<SocketAddr, TunnelError> {
        candidate(description).ok_or(TunnelError::Protocol)
    }

    /// Produce the exact offer bytes before signing, including ICE credentials.
    pub fn ice_offer_data(client_ice: &str) -> Result<String, TunnelError> {
        Self::ice_candidate(client_ice)?;
        Ok(format!("{OFFER}{client_ice}"))
    }

    /// Validate the client and nonce before making any connectivity checks.
    /// Both pins must come from local pairing state, never the received offer.
    pub fn verify_ice_offer<'a>(
        offer: &'a Envelope,
        session: &str,
        host_pin: &str,
        client_pin: &str,
    ) -> Result<&'a str, TunnelError> {
        if offer.host != host_pin || offer.client != client_pin {
            return Err(TunnelError::Identity);
        }
        if offer.session != session {
            return Err(TunnelError::Binding);
        }
        signed_offer(offer)
    }

    /// Sign only after verify_ice_offer and local authorization. The answer
    /// commits to the entire offer data, including the client's credentials.
    pub fn ice_answer_data(
        offer: &Envelope,
        host_ice: &str,
        host_base: u16,
    ) -> Result<String, TunnelError> {
        let client_ice = signed_offer(offer)?;
        if Self::ice_candidate(client_ice)? == Self::ice_candidate(host_ice)? {
            return Err(TunnelError::Binding);
        }
        Ok(format!("{}{host_ice}", answer_header(offer, host_base)?))
    }

    /// Authenticate both messages and return the signed client and host
    /// descriptions in that order. Each peer consumes a separate session.
    pub fn verify_ice_pair<'a>(
        offer: &'a Envelope,
        answer: &'a Envelope,
        session: &str,
        host_pin: &str,
        client_pin: &str,
        host_base: u16,
    ) -> Result<(Self, &'a str, &'a str), TunnelError> {
        let client_ice = Self::verify_ice_offer(offer, session, host_pin, client_pin)?;
        if answer.op != "answer" {
            return Err(TunnelError::Protocol);
        }
        answer
            .verify(unix_time())
            .map_err(|_| TunnelError::Identity)?;
        if answer.host != host_pin || answer.client != client_pin || answer.session != session {
            return Err(TunnelError::Binding);
        }
        let host_ice = answer
            .data
            .strip_prefix(&answer_header(offer, host_base)?)
            .ok_or(TunnelError::Binding)?;
        let host = Self::ice_candidate(host_ice)?;
        let client = Self::ice_candidate(client_ice)?;
        if host == client {
            return Err(TunnelError::Binding);
        }
        let pair = Self::from_verified(offer, answer, host_base, Path::Ice { host, client })?;
        Ok((pair, client_ice, host_ice))
    }

    /// Both nominated addresses must match the signed candidates in role
    /// order. The advertised mapping can differ from the original bind address.
    pub(crate) fn check_ice(
        &self,
        host: &str,
        client: &str,
        advertised: SocketAddr,
        peer: SocketAddr,
        host_base: Option<u16>,
    ) -> Result<(), TunnelError> {
        let path = if host_base.is_some() {
            Path::Ice {
                host: advertised,
                client: peer,
            }
        } else {
            Path::Ice {
                host: peer,
                client: advertised,
            }
        };
        self.check_path(host, client, path, host_base)
    }
}
