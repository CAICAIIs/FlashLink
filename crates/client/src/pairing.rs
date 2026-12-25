//! Authorization policy for a selected host. Credentials, TLS, the signed
//! GameStream exchange and durable storage belong to the platform.
use crate::lifecycle::{SessionAction, SessionEvent};
use crate::session::{Failure, Playback, Request, Status};
pub use flashlink_wan_signaling::{
    format_pair_code as format_code, normalize_pair_code as normalize_code, UNPAIRED_HOST_SENTINEL,
};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub fn fingerprint(der: &[u8]) -> String {
    format!("{:x}", Sha256::digest(der))
}

pub fn verify_certificate(id: &str, der: &[u8]) -> Result<(), Failure> {
    if !der.is_empty() && fingerprint(der) == id {
        Ok(())
    } else {
        Err(Failure::Identity)
    }
}

pub fn confirmation_code(id: &str, pin: &str) -> Option<String> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || pin.len() != 4
        || !pin.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let prefix = id[..12].to_ascii_uppercase();
    Some(format!(
        "{} {} {} {}",
        &prefix[..4],
        &prefix[4..8],
        &prefix[8..],
        pin
    ))
}

pub fn verify_peer(expected_uuid: &str, actual_uuid: &str, paired: bool) -> Result<(), Failure> {
    verify_status(
        !expected_uuid.is_empty() && expected_uuid == actual_uuid,
        paired,
    )
}

/// Only called after the adapter has validated the pinned connection.
pub(crate) fn verify_status(same_device: bool, paired: bool) -> Result<(), Failure> {
    if !paired {
        Err(Failure::Revoked)
    } else if !same_device {
        Err(Failure::Identity)
    } else {
        Ok(())
    }
}

/// A code is consumed by a single signaling exchange. It cannot be cloned,
/// formatted for diagnostics or carried in a retry target.
pub struct OneTimeCode(String);

impl OneTimeCode {
    pub fn new(code: String) -> Self {
        Self(code)
    }

    pub fn redeem<T>(self, open: impl FnOnce(&str) -> T) -> T {
        open(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Lan {
        id: String,
        name: String,
        address: String,
        port: u16,
    },
    Manual {
        address: String,
        port: Option<u16>,
    },
    Paired {
        id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Retry {
    Connect(Target),
    EnterNewCode,
}

impl Retry {
    pub fn after_commit(id: String) -> Self {
        Self::Connect(Target::Paired { id })
    }
}

pub enum Channel<'a> {
    Lan,
    /// The host certificate returned by the signed signaling exchange.
    TemporaryBridge {
        certificate: &'a [u8],
        saved_uuid: Option<&'a str>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    VerifyLan,
    OpenPairedBridge,
}

pub struct Consent {
    pub certificate: Vec<u8>,
    pub pin: String,
}

pub trait Platform {
    type Record;

    /// Probe the pinned HTTPS endpoint on a temporary bridge. An unpaired
    /// client can be refused before serverinfo (HTTP 401/403).
    fn probe(
        &mut self,
        certificate: &[u8],
        timeout: Duration,
    ) -> Result<Status<Self::Record>, Failure>;
    fn consent(&mut self) -> Result<Consent, Failure>;
    fn waiting(&mut self, confirmation: String);
    /// Verify the challenge, host signature and exact consent certificate before
    /// sending the client secret. Success means the host committed the pairing.
    fn authorize(&mut self, certificate: &[u8]) -> Result<Self::Record, Failure>;
    fn save(&mut self, record: Self::Record) -> Result<(), Failure>;
    fn confirm_lan(&mut self) -> Result<(), Failure>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeProbe {
    Restore,
    Authorize,
}

/// Decide how to proceed after probing a temporary WAN pairing bridge.
/// Never silently reauthorize a previously paired record or downgrade an
/// identity/signature error into fresh authorization.
pub fn decide_bridge_probe(
    saved_uuid: Option<&str>,
    status: Result<(&str, bool), Failure>,
) -> Result<BridgeProbe, Failure> {
    match status {
        Ok((actual_uuid, true)) => {
            verify_peer(saved_uuid.unwrap_or(actual_uuid), actual_uuid, true)?;
            Ok(BridgeProbe::Restore)
        }
        Ok((_, false)) if saved_uuid.is_some() => Err(Failure::Revoked),
        Err(error) if saved_uuid.is_some() => Err(error),
        Ok((_, false)) | Err(Failure::Revoked | Failure::Transport(_)) => {
            Ok(BridgeProbe::Authorize)
        }
        Err(error) => Err(error),
    }
}

/// Bounded retry delay while waiting for a newly paired host to publish its
/// updated grant on the signaling coordinator. Only applies to HTTP 404.
pub fn registration_retry_delay(
    just_paired: bool,
    status: Option<u16>,
    elapsed: Duration,
) -> Option<Duration> {
    let remaining = Duration::from_secs(30).checked_sub(elapsed)?;
    if !just_paired || status != Some(404) || remaining.is_zero() {
        return None;
    }
    let delay = if elapsed < Duration::from_secs(2) {
        Duration::from_millis(400)
    } else {
        Duration::from_millis(1500)
    };
    Some(delay.min(remaining))
}

pub fn pair(
    request: &Request,
    id: &str,
    channel: Channel<'_>,
    platform: &mut impl Platform,
) -> Result<Next, Failure> {
    let _driver = request.driver()?;
    request.preflight(|attempt| pair_selected(request, attempt, id, channel, platform))
}

fn pair_selected(
    request: &Request,
    attempt: &Playback<'_>,
    id: &str,
    channel: Channel<'_>,
    platform: &mut impl Platform,
) -> Result<Next, Failure> {
    if let Channel::TemporaryBridge {
        certificate: cert,
        saved_uuid,
    } = channel
    {
        verify_certificate(id, cert)?;
        // A restore bridge has no pairing HTTP endpoint. Give a lost status
        // response one more chance on the same bridge without reusing the code.
        let mut status = platform.probe(cert, Duration::from_secs(4));
        request.check()?;
        if matches!(status, Err(Failure::Transport(_))) {
            status = platform.probe(cert, Duration::from_secs(8));
            request.check()?;
        }
        let mut handle = None;
        let decision = match status {
            Ok(peer) => {
                let uuid = peer.uuid;
                let paired = peer.paired;
                handle = Some(peer.handle);
                decide_bridge_probe(saved_uuid, Ok((&uuid, paired)))
            }
            Err(error) => decide_bridge_probe(saved_uuid, Err(error)),
        }?;
        if decision == BridgeProbe::Restore {
            platform.save(handle.expect("restored peer handle"))?;
            return Ok(Next::OpenPairedBridge);
        }
    }

    if attempt.send(SessionEvent::Authorize) != SessionAction::RequestAuthorization {
        return request.check().and(Err(Failure::Busy));
    }
    let consent = platform.consent()?;
    request.check()?;
    verify_certificate(id, &consent.certificate)?;
    let code = confirmation_code(id, &consent.pin).ok_or(Failure::Identity)?;
    platform.waiting(code);
    request.check()?;
    let record = platform.authorize(&consent.certificate)?;
    // Sunshine commits before the final mTLS challenge. Even cancellation at
    // this boundary must leave a recoverable record, never a replayable code.
    platform.save(record)?;
    request.check()?;
    match channel {
        Channel::TemporaryBridge { .. } => Ok(Next::OpenPairedBridge),
        Channel::Lan => {
            platform.confirm_lan()?;
            request.check()?;
            Ok(Next::VerifyLan)
        }
    }
}
