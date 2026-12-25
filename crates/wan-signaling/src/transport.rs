// SPDX-License-Identifier: GPL-3.0-only
//! Paired transport negotiation inside the signed SDP. Authenticate the envelope
//! (including the session and both identities) before interpreting this attribute.
use crate::{fingerprint, MAX_DATA};

const NAME: &str = "a=x-flashlink-transport";
pub const BRIDGE: &str = "bridge-v1";

// Reserve the namespace even for malformed and duplicate attributes. Only an
// entirely absent attribute can mean an old peer.
fn attribute(sdp: &str) -> Result<Option<&str>, &'static str> {
    if sdp.len() > MAX_DATA || sdp.contains('\0') {
        return Err("invalid transport payload");
    }
    let mut found = None;
    let mut media = false;
    for line in sdp.lines() {
        if line.contains('\r') || line.to_ascii_lowercase().contains("flashlink-quic/") {
            return Err("invalid SDP line");
        }
        media |= line
            .trim_start()
            .get(..2)
            .is_some_and(|s| s.eq_ignore_ascii_case("m="));
        if line
            .trim_start()
            .get(..NAME.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(NAME))
        {
            if media {
                return Err("transport must be a session attribute");
            }
            let value = line
                .strip_prefix(NAME)
                .and_then(|s| s.strip_prefix(':'))
                .ok_or("invalid transport attribute")?;
            if found.replace(value).is_some() {
                return Err("duplicate transport attribute");
            }
        }
    }
    Ok(found)
}

/// Temporary pairing never negotiates a streaming transport.
pub fn is_plain(sdp: &str) -> bool {
    matches!(attribute(sdp), Ok(None))
}

// Allow unknown future capabilities alongside the bridge, never in its place.
fn capabilities(list: &str) -> Result<bool, &'static str> {
    let mut seen = Vec::new();
    for name in list.split(',') {
        if name.is_empty()
            || name.len() > 32
            || seen.len() == 8
            || seen.contains(&name)
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("invalid transport capabilities");
        }
        seen.push(name);
    }
    if !seen.contains(&BRIDGE) {
        return Err("no common transport");
    }
    Ok(seen.contains(&"quic-v2"))
}

/// Advertise only the legacy carrier inside a paired SDP exchange. QUIC
/// uses its own signed descriptor; temporary pairing sends plain SDP.
pub fn bridge_offer(mut sdp: String) -> Result<String, &'static str> {
    if !is_plain(&sdp) {
        return Err("invalid local SDP");
    }
    let start = sdp.find("\nm=application ").ok_or("missing data channel")? + 1;
    sdp.insert_str(start, &format!("{NAME}:1 offer {BRIDGE}\r\n"));
    if sdp.len() > MAX_DATA {
        return Err("transport offer too large");
    }
    Ok(sdp)
}

#[derive(Clone, Debug)]
pub struct Negotiation {
    offer_hash: Option<String>,
    offered_quic: bool,
}

impl Negotiation {
    pub fn from_offer(sdp: &str) -> Result<Self, &'static str> {
        let Some(value) = attribute(sdp)? else {
            return Ok(Self {
                offer_hash: None,
                offered_quic: false,
            });
        };
        let list = value
            .strip_prefix("1 offer ")
            .ok_or("unsupported transport offer")?;
        Ok(Self {
            offered_quic: capabilities(list)?,
            offer_hash: Some(fingerprint(sdp.as_bytes())),
        })
    }

    pub fn fallback(&self) -> &'static str {
        if self.offer_hash.is_none() {
            "legacy_peer"
        } else if self.offered_quic {
            "quic_unavailable"
        } else {
            "none"
        }
    }

    /// A legacy offer must get an unmodified legacy answer. Bind a negotiated
    /// answer to the exact offer, including candidates and the personal TURN opt-in.
    pub fn answer(&self, sdp: &str) -> Result<String, &'static str> {
        if !is_plain(sdp) {
            return Err("invalid local SDP");
        }
        let Some(hash) = &self.offer_hash else {
            return Ok(sdp.to_owned());
        };
        // libdatachannel can echo unknown media attributes when it reciprocates
        // an application. Keep negotiation in the session section on both ends.
        let start = sdp.find("\nm=application ").ok_or("missing data channel")? + 1;
        let mut answer = sdp.to_owned();
        answer.insert_str(
            start,
            &format!("{NAME}:1 answer {BRIDGE} selected={BRIDGE} offer-sha256={hash}\r\n"),
        );
        if answer.len() > MAX_DATA {
            return Err("transport answer too large");
        }
        Ok(answer)
    }

    /// Old hosts sign plain answers even to extended offers. An explicit
    /// selection, however, must be supported, offered and bound to this room.
    pub fn check_answer(&self, sdp: &str) -> Result<(), &'static str> {
        let Some(value) = attribute(sdp)? else {
            return Ok(());
        };
        let hash = self
            .offer_hash
            .as_ref()
            .ok_or("unsolicited transport answer")?;
        let mut fields = value
            .strip_prefix("1 answer ")
            .ok_or("unsupported transport answer")?
            .split(' ');
        capabilities(fields.next().unwrap_or_default())?;
        if fields.next() != Some("selected=bridge-v1")
            || fields.next().and_then(|s| s.strip_prefix("offer-sha256=")) != Some(hash)
            || fields.next().is_some()
        {
            return Err("invalid transport selection");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SDP: &str = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";

    #[test]
    fn only_absence_is_legacy() {
        let legacy = Negotiation::from_offer(SDP).unwrap();
        assert_eq!(legacy.fallback(), "legacy_peer");
        assert_eq!(legacy.answer(SDP).unwrap(), SDP);
        let offer = SDP.replace("m=", &format!("{NAME}:1 offer bridge-v1\r\nm="));
        assert_eq!(bridge_offer(SDP.to_owned()).unwrap(), offer);
        assert!(bridge_offer(offer.clone()).is_err());
        assert!(bridge_offer("v=0\r\n".into()).is_err());
        assert!(Negotiation::from_offer(&format!("{SDP}{NAME}:1 offer bridge-v1\r\n")).is_err());
        let modern = Negotiation::from_offer(&offer).unwrap();
        let answer = modern.answer(SDP).unwrap();
        // Shared with FlashLinkWanTransportTest on the JVM.
        assert_eq!(
            answer,
            SDP.replace(
                "m=",
                concat!(
                    "a=x-flashlink-transport:1 answer bridge-v1 selected=bridge-v1 offer-sha256=",
                    "b64a24d331d06c22b0b0490c1b26751ad88cc958becf0fd6e84f6dc6eabeec02\r\nm="
                )
            )
        );
        assert_eq!(modern.fallback(), "none");
        assert!(modern.check_answer(&answer).is_ok());
        assert!(modern.check_answer(SDP).is_ok());
        assert!(legacy.check_answer(&answer).is_err());
        assert!(modern.answer(&answer).is_err());
        assert!(modern.answer(&"x".repeat(MAX_DATA)).is_err());
        assert!(modern
            .check_answer(&answer.replace("selected=bridge-v1", "selected=quic-v2"))
            .is_err());
        assert!(modern
            .check_answer(&format!("{answer}{NAME}:1 answer\r\n"))
            .is_err());
        for bad in [
            "2 offer bridge-v1",
            "1 answer bridge-v1",
            "1 offer quic-v2",
            "1 offer bridge-v1,bridge-v1",
            "1 offer bridge-v1,",
            "1 offer bridge-v1 extra",
            "1 offer bridge-v1\ra=candidate:",
            "1 offer bridge-v1\na=x-flashlink-transport:",
        ] {
            assert!(
                Negotiation::from_offer(&SDP.replace("m=", &format!("{NAME}:{bad}\nm="))).is_err()
            );
        }
        assert!(Negotiation::from_offer(&format!("{SDP} A=X-FlashLink-Transport:")).is_err());
    }

    #[test]
    fn select_only_a_wired_transport_and_bind_the_entire_offer() {
        let offer = SDP.replace(
            "m=",
            &format!("{NAME}:1 offer future,quic-v2,bridge-v1\nm="),
        );
        let choice = Negotiation::from_offer(&offer).unwrap();
        assert_eq!(choice.fallback(), "quic_unavailable");
        let answer = choice.answer(SDP.trim_end()).unwrap();
        assert!(!answer.contains("quic"));
        assert!(choice.check_answer(&answer).is_ok());
        let other =
            Negotiation::from_offer(&format!("{offer}a=x-flashlink-client-turn:1\n")).unwrap();
        assert!(other.check_answer(&answer).is_err());
    }
}
