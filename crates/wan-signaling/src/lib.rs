//! Signed rendezvous messages. The signer's DER fingerprint is the same pin used during LAN pairing.
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::sign::Signer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub mod ice;
pub mod quic;
pub mod transport;

pub const CLOCK_SKEW_SECS: u64 = 90;
pub const MAX_DATA: usize = 32 * 1024;
pub const PROTOCOL_VERSION: u8 = 2;
/// A pinned HTTPS presence reply may advertise one extra, read-only wait.
/// Old clients ignore the header. Old servers still see the original polls.
pub const OFFER_WAIT_HEADER: &str = "flashlink-offer-wait";
pub const OFFER_WAIT_SECS: u64 = 8;
pub const SERVER_CAPABILITIES: &[&str] = &[
    "paired-v2",
    "client-turn",
    "pair-code-v1",
    "paired-transport-v1",
    quic::CAPABILITY,
    ice::CAPABILITY,
    ice::TURN_CAPABILITY,
    ice::ONLY_CAPABILITY,
];
pub const PAIR_CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const PAIR_CODE_LEN: usize = 8;
pub const UNPAIRED_HOST_SENTINEL: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Typed signaling operations over `/v2/exchange`.
/// Keeping operation dispatch centralized makes adding future cross-platform
/// capabilities (e.g. macOS/iOS/Android hosts) explicit and backward compatible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Poll,
    PollTurn,
    PollTransportV2,
    PollTurnTransportV2,
    PollQuicIce,
    PollTurnQuicIce,
    PollTurnQuicRelay,
    PollQuicOnly,
    WaitOffer,
    Locate,
    Offer,
    Answer,
    Read,
    PairOpen,
    PairClose,
    PairLocate,
    PairOffer,
    PairAnswer,
    PairRead,
}

impl Operation {
    pub fn parse(op: &str) -> Option<Self> {
        match op {
            "poll" => Some(Self::Poll),
            "poll-turn" => Some(Self::PollTurn),
            "poll-transport-v2" => Some(Self::PollTransportV2),
            "poll-turn-transport-v2" => Some(Self::PollTurnTransportV2),
            "poll-quic-ice" => Some(Self::PollQuicIce),
            "poll-turn-quic-ice" => Some(Self::PollTurnQuicIce),
            "poll-turn-quic-relay" => Some(Self::PollTurnQuicRelay),
            "poll-quic-only" => Some(Self::PollQuicOnly),
            "wait-offer" => Some(Self::WaitOffer),
            "locate" => Some(Self::Locate),
            "offer" => Some(Self::Offer),
            "answer" => Some(Self::Answer),
            "read" => Some(Self::Read),
            "pair-open" => Some(Self::PairOpen),
            "pair-close" => Some(Self::PairClose),
            "pair-locate" => Some(Self::PairLocate),
            "pair-offer" => Some(Self::PairOffer),
            "pair-answer" => Some(Self::PairAnswer),
            "pair-read" => Some(Self::PairRead),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Poll => "poll",
            Self::PollTurn => "poll-turn",
            Self::PollTransportV2 => "poll-transport-v2",
            Self::PollTurnTransportV2 => "poll-turn-transport-v2",
            Self::PollQuicIce => "poll-quic-ice",
            Self::PollTurnQuicIce => "poll-turn-quic-ice",
            Self::PollTurnQuicRelay => "poll-turn-quic-relay",
            Self::PollQuicOnly => "poll-quic-only",
            Self::WaitOffer => "wait-offer",
            Self::Locate => "locate",
            Self::Offer => "offer",
            Self::Answer => "answer",
            Self::Read => "read",
            Self::PairOpen => "pair-open",
            Self::PairClose => "pair-close",
            Self::PairLocate => "pair-locate",
            Self::PairOffer => "pair-offer",
            Self::PairAnswer => "pair-answer",
            Self::PairRead => "pair-read",
        }
    }

    pub fn is_presence(self) -> bool {
        matches!(self, Self::Poll | Self::PollTurn)
            || self.supports_transport_v2()
            || self.supports_quic_ice()
    }

    /// Exactly one signed presence operation per poll. A host that cannot
    /// serve direct QUIC must use its ordinary presence even on a new server.
    pub fn presence(client_turn: bool, transport_v2: bool) -> Self {
        match (client_turn, transport_v2) {
            (false, false) => Self::Poll,
            (true, false) => Self::PollTurn,
            (false, true) => Self::PollTransportV2,
            (true, true) => Self::PollTurnTransportV2,
        }
    }

    pub fn supports_transport_v2(self) -> bool {
        matches!(self, Self::PollTransportV2 | Self::PollTurnTransportV2)
    }

    /// ICE discovery and the configured direct endpoint use distinct signed
    /// registrations. Neither implies the other, or an established tunnel.
    pub fn ice_presence(client_turn: bool) -> Self {
        if client_turn {
            Self::PollTurnQuicIce
        } else {
            Self::PollQuicIce
        }
    }

    pub fn supports_quic_ice(self) -> bool {
        matches!(
            self,
            Self::PollQuicIce
                | Self::PollTurnQuicIce
                | Self::PollTurnQuicRelay
                | Self::PollQuicOnly
        )
    }

    /// The older poll-turn-quic-ice supports direct ICE plus personal TURN
    /// for bridge SDP. It cannot consume a relay-only QUIC offer.
    pub fn supports_quic_relay(self) -> bool {
        matches!(self, Self::PollTurnQuicRelay | Self::PollQuicOnly)
    }

    /// The client supplies its own TURN service. The coordinator only signals.
    pub fn supports_client_turn(self) -> bool {
        matches!(
            self,
            Self::PollTurn
                | Self::PollTurnTransportV2
                | Self::PollTurnQuicIce
                | Self::PollTurnQuicRelay
                | Self::PollQuicOnly
        )
    }

    pub fn is_pairing(self) -> bool {
        matches!(
            self,
            Self::PairOpen
                | Self::PairClose
                | Self::PairLocate
                | Self::PairOffer
                | Self::PairAnswer
                | Self::PairRead
        )
    }
}

pub fn normalize_pair_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(PAIR_CODE_LEN);
    for ch in input.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        let upper = ch.to_ascii_uppercase();
        if !upper.is_ascii() || !PAIR_CODE_ALPHABET.contains(&(upper as u8)) {
            return None;
        }
        out.push(upper);
        if out.len() > PAIR_CODE_LEN {
            return None;
        }
    }
    (out.len() == PAIR_CODE_LEN).then_some(out)
}

pub fn format_pair_code(code: &str) -> String {
    if code.len() == PAIR_CODE_LEN {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_owned()
    }
}

pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn fingerprint(der: &[u8]) -> String {
    format!("{:x}", Sha256::digest(der))
}

pub fn lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// The paired phone explicitly opted into its own TURN server for this offer.
pub fn uses_personal_turn(sdp: &str) -> bool {
    sdp.lines()
        .any(|line| line == "a=x-flashlink-client-turn:1")
}

/// Validate a single data-channel SDP, permitting relay candidates only for a personal TURN offer.
pub fn valid_sdp(bytes: &[u8], allow_relay: bool) -> bool {
    let Ok(sdp) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut lines = sdp.lines();
    if lines.next() != Some("v=0") || sdp.contains('\0') {
        return false;
    }
    let mut app = false;
    for raw in lines {
        let line = raw.trim().to_ascii_lowercase();
        if line.contains("flashlink-quic/") {
            return false;
        }
        if line.starts_with("m=") {
            if app || !line.starts_with("m=application ") {
                return false;
            }
            app = true;
        }
        if line.starts_with("a=candidate:") {
            let mut fields = line.split_ascii_whitespace().skip(6);
            let marker = fields.next();
            let kind = fields.next();
            if marker != Some("typ")
                || !(matches!(kind, Some("host" | "srflx" | "prflx"))
                    || allow_relay && kind == Some("relay"))
            {
                return false;
            }
        }
    }
    app
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub op: String,
    pub host: String,
    pub client: String,
    pub session: String,
    pub time: u64,
    pub data: String,
    pub cert: String,
    pub sig: String,
}

impl Envelope {
    pub fn operation(&self) -> Option<Operation> {
        Operation::parse(&self.op)
    }

    /// Bind the wait to the exact host registration, independently of
    /// the wait request's own timestamp. A wait can never update the roster.
    pub fn wait_registration(&self) -> Option<u64> {
        if self.operation() != Some(Operation::WaitOffer)
            || !self.client.is_empty()
            || !self.session.is_empty()
        {
            return None;
        }
        let registered = self.data.parse::<u64>().ok()?;
        (registered != 0 && registered <= self.time && registered.to_string() == self.data)
            .then_some(registered)
    }

    fn signer_id(&self) -> Result<&str, String> {
        if !lower_hex(&self.host, 64) || self.data.len() > MAX_DATA {
            return Err("invalid host or payload length".into());
        }
        let client_ok = lower_hex(&self.client, 64);
        let session_ok = lower_hex(&self.session, 32);
        match self.operation() {
            Some(Operation::WaitOffer) if self.wait_registration().is_some() => Ok(&self.host),
            Some(op)
                if (op.is_presence()
                    || matches!(op, Operation::PairOpen | Operation::PairClose))
                    && self.client.is_empty()
                    && self.session.is_empty() =>
            {
                Ok(&self.host)
            }
            Some(Operation::Locate | Operation::Read | Operation::PairRead)
                if client_ok && session_ok && self.data.is_empty() =>
            {
                Ok(&self.client)
            }
            Some(Operation::PairLocate)
                if self.host == UNPAIRED_HOST_SENTINEL && client_ok && session_ok =>
            {
                Ok(&self.client)
            }
            Some(Operation::Offer | Operation::PairOffer) if client_ok && session_ok => {
                Ok(&self.client)
            }
            Some(Operation::Answer | Operation::PairAnswer) if client_ok && session_ok => {
                Ok(&self.host)
            }
            _ => Err("invalid signaling operation or identity".into()),
        }
    }

    fn message(&self) -> String {
        format!(
            "FlashLink-WAN/2\n{}\n{}\n{}\n{}\n{}\n{}",
            self.op,
            self.host,
            self.client,
            self.session,
            self.time,
            fingerprint(self.data.as_bytes())
        )
    }

    pub fn verify(&self, now: u64) -> Result<(), String> {
        let expected = self.signer_id()?;
        if now.abs_diff(self.time) > CLOCK_SKEW_SECS
            || self.cert.len() > 8192
            || self.sig.len() > 1400
        {
            return Err("expired or oversized signature".into());
        }
        let der = CertificateDer::from(STANDARD.decode(&self.cert).map_err(|e| e.to_string())?);
        if fingerprint(der.as_ref()) != expected {
            return Err("signer certificate differs from its fingerprint".into());
        }
        let sig = STANDARD.decode(&self.sig).map_err(|e| e.to_string())?;
        webpki::EndEntityCert::try_from(&der)
            .and_then(|cert| {
                cert.verify_signature(
                    webpki::ring::RSA_PKCS1_2048_8192_SHA256,
                    self.message().as_bytes(),
                    &sig,
                )
            })
            .map_err(|e| e.to_string())
    }
}

pub struct Identity {
    id: String,
    cert: String,
    signer: Box<dyn Signer>,
}

impl Identity {
    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self, String> {
        let cert = CertificateDer::from_pem_slice(cert).map_err(|e| e.to_string())?;
        let der = PrivateKeyDer::from_pem_slice(key).map_err(|e| e.to_string())?;
        let key =
            rustls::crypto::ring::sign::any_supported_type(&der).map_err(|e| e.to_string())?;
        let signer = key
            .choose_scheme(&[rustls::SignatureScheme::RSA_PKCS1_SHA256])
            .ok_or("expected an RSA pairing key")?;
        Ok(Self {
            id: fingerprint(cert.as_ref()),
            cert: STANDARD.encode(cert.as_ref()),
            signer,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn sign(
        &self,
        op: &str,
        host: &str,
        client: &str,
        session: &str,
        data: &str,
    ) -> Result<Envelope, String> {
        let mut envelope = Envelope {
            op: op.into(),
            host: host.into(),
            client: client.into(),
            session: session.into(),
            time: unix_time(),
            data: data.into(),
            cert: self.cert.clone(),
            sig: String::new(),
        };
        if envelope.signer_id()? != self.id {
            return Err("signing identity does not match operation".into());
        }
        envelope.sig = STANDARD.encode(
            self.signer
                .sign(envelope.message().as_bytes())
                .map_err(|e| e.to_string())?,
        );
        Ok(envelope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_signed_personal_turn_offer_allows_relay_candidates() {
        let host = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 UDP 1 192.0.2.1 12345 typ host\r\n";
        let relay = "a=candidate:2 1 UDP 2 192.0.2.2 54321 typ relay\r\n";
        let legacy = format!("{host}{relay}a=x-flashlink-relay:1\r\n");
        let personal = format!("{legacy}a=x-flashlink-client-turn:1\r\n");
        for (offer, allowed) in [
            (host, true),
            (legacy.as_str(), false),
            (personal.as_str(), true),
        ] {
            assert_eq!(
                valid_sdp(offer.as_bytes(), uses_personal_turn(offer)),
                allowed
            );
        }
        assert!(!valid_sdp(personal.as_bytes(), false));
    }

    #[test]
    fn pair_code_normalization_and_formatting() {
        assert_eq!(
            normalize_pair_code(" abcd-efgh ").as_deref(),
            Some("ABCDEFGH")
        );
        assert_eq!(format_pair_code("ABCDEFGH"), "ABCD-EFGH");
        // Ambiguous characters (0, 1, I, O) and wrong lengths are rejected.
        assert_eq!(normalize_pair_code("ABCD-EFG0"), None);
        assert_eq!(normalize_pair_code("ABCD-EFG1"), None);
        assert_eq!(normalize_pair_code("ABCD-EFGI"), None);
        assert_eq!(normalize_pair_code("ABCD-EFGO"), None);
        assert_eq!(normalize_pair_code("ABCD-EFG"), None);
    }

    #[test]
    fn wait_is_host_signed_for_one_canonical_registration_time() {
        let mut request: Envelope =
            serde_json::from_str(include_str!("../tests/offer.json")).unwrap();
        request.op = "wait-offer".into();
        request.client.clear();
        request.session.clear();
        request.time = 123;
        for stamp in ["123", "122"] {
            request.data = stamp.into();
            assert_eq!(request.wait_registration(), Some(stamp.parse().unwrap()));
            assert_eq!(request.signer_id().unwrap(), request.host);
        }
        for invalid in ["", "0", "0123", "+123", "123 ", "123\n", "124", "poll"] {
            request.data = invalid.into();
            assert!(request.signer_id().is_err());
        }
        request.data = "123".into();
        request.session = "b".repeat(32);
        assert!(request.signer_id().is_err());
        request.session.clear();
        request.client = "c".repeat(64);
        assert!(request.signer_id().is_err());
    }

    #[test]
    fn operation_parsing_roundtrips_all_supported_ops() {
        for op in [
            Operation::Poll,
            Operation::PollTurn,
            Operation::PollTransportV2,
            Operation::PollTurnTransportV2,
            Operation::PollQuicIce,
            Operation::PollTurnQuicIce,
            Operation::PollTurnQuicRelay,
            Operation::PollQuicOnly,
            Operation::WaitOffer,
            Operation::Locate,
            Operation::Offer,
            Operation::Answer,
            Operation::Read,
            Operation::PairOpen,
            Operation::PairClose,
            Operation::PairLocate,
            Operation::PairOffer,
            Operation::PairAnswer,
            Operation::PairRead,
        ] {
            assert_eq!(Operation::parse(op.as_str()), Some(op));
            assert_eq!(
                op.supports_quic_relay(),
                matches!(op, Operation::PollTurnQuicRelay | Operation::PollQuicOnly)
            );
        }
        let relay = Operation::PollTurnQuicRelay;
        assert!(relay.is_presence() && relay.supports_quic_ice() && relay.supports_client_turn());
        assert!(!relay.is_pairing() && !relay.supports_transport_v2());
        assert_eq!(Operation::parse("unknown-op"), None);
        assert!(Operation::PollTurn.is_presence());
        for turn in [true, false] {
            let ice = Operation::ice_presence(turn);
            assert!(ice.is_presence());
            assert!(!ice.is_pairing());
            assert!(ice.supports_quic_ice());
            assert!(!ice.supports_transport_v2());
            assert_eq!(ice.supports_client_turn(), turn);
            for v2 in [true, false] {
                let op = Operation::presence(turn, v2);
                assert!(!op.supports_quic_ice());
                assert!(op.is_presence());
                assert!(!op.is_pairing());
                assert_eq!(op.supports_client_turn(), turn);
                assert_eq!(op.supports_transport_v2(), v2);
            }
        }
        assert!(!Operation::PairOpen.is_presence());
        assert!(!Operation::WaitOffer.is_presence());
        assert!(!Operation::WaitOffer.is_pairing());
        assert!(Operation::PairLocate.is_pairing());
        assert!(!Operation::Locate.is_pairing());
    }
}
