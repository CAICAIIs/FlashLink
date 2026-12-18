// SPDX-License-Identifier: GPL-3.0-only
//! Paired direct-UDP and experimental ICE transcripts. Existing SDP offers
//! never enter either path.
mod ice;
#[cfg(feature = "native-ice")]
mod network_ice;
#[cfg(feature = "native-ice")]
pub use network_ice::NetworkIce;

use crate::parse_fingerprint;
use flashlink_wan_signaling::{quic, unix_time, Envelope, CLOCK_SKEW_SECS};
use quinn::Connection;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

const BIND: &[u8] = b"EXPORTER-FlashLink-paired-client-v1";
const READY: &[u8] = b"EXPORTER-FlashLink-paired-host-v1";
pub(crate) const REJECT_BINDING: u32 = 0x101;
pub(crate) const REVOKED: u32 = 0x102;

/// Stable diagnostics. No category here grants permission to switch routes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TunnelError {
    Identity,
    Binding,
    Revoked,
    Protocol,
    Timeout,
    /// Auto mode only: an Initial was sent to the pinned endpoint but no
    /// bytes arrived from it. Never used for TLS, BIND/READY or idle timeouts.
    NoResponse,
    Network,
    Local,
    Cancelled,
    Closed,
    Unknown,
}

impl std::fmt::Display for TunnelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "paired QUIC: {self:?}")
    }
}

impl std::error::Error for TunnelError {}

impl From<quinn::ConnectionError> for TunnelError {
    fn from(error: quinn::ConnectionError) -> Self {
        use quinn::ConnectionError::*;
        let no_alpn = quinn::TransportErrorCode::crypto(
            rustls::AlertDescription::NoApplicationProtocol.into(),
        );
        match error {
            TimedOut => Self::Timeout,
            Reset => Self::Network,
            VersionMismatch => Self::Protocol,
            CidsExhausted => Self::Local,
            ApplicationClosed(close) if close.error_code == REVOKED.into() => Self::Revoked,
            ApplicationClosed(close) if close.error_code == REJECT_BINDING.into() => Self::Binding,
            ApplicationClosed(close) if close.error_code == 0u32.into() => Self::Closed,
            LocallyClosed => Self::Cancelled,
            TransportError(err) if err.code == no_alpn => Self::Protocol,
            ConnectionClosed(close) if close.error_code == no_alpn => Self::Protocol,
            // Quinn can report a local signing failure without a TLS alert.
            // Never flatten an incomplete handshake to a network refusal.
            TransportError(_) => Self::Identity,
            ConnectionClosed(close) if (0x100..0x200).contains(&u64::from(close.error_code)) => {
                Self::Identity
            }
            ConnectionClosed(_) => Self::Unknown,
            ApplicationClosed(_) => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    Direct(SocketAddr),
    Ice {
        host: SocketAddr,
        client: SocketAddr,
    },
}

/// A verified, short-lived transcript consumed by one connection attempt.
/// The caller supplies an independently remembered nonce and paired pins.
/// Host admission and replay protection remain with the roster owner.
pub struct PairedSession {
    host: String,
    client: String,
    path: Path,
    base: u16,
    context: [u8; 32],
    expires: u64,
    admission_deadline: Option<Instant>,
}

impl PairedSession {
    /// Experimental WAN/2 data. Deliberately distinct from SDP and pair-*.
    pub const OFFER: &'static str = quic::OFFER;

    fn check_offer(offer: &Envelope) -> Result<(), TunnelError> {
        if offer.op != "offer" || offer.data != Self::OFFER {
            return Err(TunnelError::Protocol);
        }
        offer.verify(unix_time()).map_err(|_| TunnelError::Identity)
    }

    /// Construct the exact data to sign for an already authorized, paired offer.
    pub fn answer_data(
        offer: &Envelope,
        endpoint: SocketAddr,
        base_port: u16,
    ) -> Result<String, TunnelError> {
        Self::check_offer(offer)?;
        quic::answer_data(endpoint, base_port).map_err(|_| TunnelError::Protocol)
    }

    /// Verify both WAN/2 messages, including their signatures and clocks. Re-signing
    /// unchanged data after a lost POST must not change the TLS binding.
    pub fn verify(
        offer: &Envelope,
        answer: &Envelope,
        expected_session: &str,
    ) -> Result<Self, TunnelError> {
        Self::check_offer(offer)?;
        if answer.op != "answer" {
            return Err(TunnelError::Protocol);
        }
        answer
            .verify(unix_time())
            .map_err(|_| TunnelError::Identity)?;
        if offer.session != expected_session
            || offer.session != answer.session
            || offer.host != answer.host
            || offer.client != answer.client
        {
            return Err(TunnelError::Binding);
        }
        let (endpoint, base) =
            quic::parse_answer(&answer.data).map_err(|_| TunnelError::Protocol)?;
        Self::from_verified(offer, answer, base, Path::Direct(endpoint))
    }

    fn from_verified(
        offer: &Envelope,
        answer: &Envelope,
        base: u16,
        path: Path,
    ) -> Result<Self, TunnelError> {
        // Fixed-width decoded pins, 32 ASCII nonce bytes and two full payload hashes.
        // Both payloads include the purpose, protocol version and direct-only policy.
        let mut digest = Sha256::new();
        match path {
            Path::Direct(_) => digest.update(b"FlashLink-WAN/2 paired-quic binding 1\0"),
            Path::Ice { .. } => digest.update(b"FlashLink-WAN/2 paired-quic-ice binding 1\0"),
        }
        digest.update(parse_fingerprint(&offer.host).map_err(|_| TunnelError::Identity)?);
        digest.update(parse_fingerprint(&offer.client).map_err(|_| TunnelError::Identity)?);
        digest.update(offer.session.as_bytes());
        digest.update(Sha256::digest(offer.data.as_bytes()));
        digest.update(Sha256::digest(answer.data.as_bytes()));
        Ok(Self {
            host: offer.host.clone(),
            client: offer.client.clone(),
            path,
            base,
            context: digest.finalize().into(),
            expires: offer.time.min(answer.time).saturating_add(CLOCK_SKEW_SECS),
            admission_deadline: None,
        })
    }

    /// Shorten the local admission window without changing either signed
    /// message. A completed binding has no such lifetime limit.
    pub fn with_admission_deadline(mut self, deadline: Instant) -> Self {
        self.admission_deadline = Some(
            self.admission_deadline
                .map_or(deadline, |d| d.min(deadline)),
        );
        self
    }

    pub(crate) fn check(
        &self,
        host: &str,
        client: &str,
        endpoint: SocketAddr,
        host_base: Option<u16>,
    ) -> Result<(), TunnelError> {
        self.check_path(host, client, Path::Direct(endpoint), host_base)
    }

    fn check_path(
        &self,
        host: &str,
        client: &str,
        path: Path,
        host_base: Option<u16>,
    ) -> Result<(), TunnelError> {
        if self.host != host || self.client != client {
            return Err(TunnelError::Identity);
        }
        if self.path != path || host_base.is_some_and(|base| self.base != base) {
            return Err(TunnelError::Binding);
        }
        self.remaining().map(|_| ())
    }

    pub(crate) fn remaining(&self) -> Result<Duration, TunnelError> {
        let seconds = self
            .expires
            .checked_sub(unix_time())
            .ok_or(TunnelError::Timeout)?;
        let remaining = Duration::from_secs(seconds + 1);
        let Some(deadline) = self.admission_deadline else {
            return Ok(remaining);
        };
        let local = deadline.saturating_duration_since(Instant::now());
        if local.is_zero() {
            return Err(TunnelError::Timeout);
        }
        Ok(local.min(remaining))
    }

    fn proof(&self, conn: &Connection, label: &[u8]) -> Result<[u8; 32], TunnelError> {
        let mut proof = [0; 32];
        conn.export_keying_material(&mut proof, label, &self.context)
            .map_err(|_| TunnelError::Binding)?;
        Ok(proof)
    }

    pub(crate) async fn bind_client(&self, conn: &Connection) -> Result<(), TunnelError> {
        let closed = || {
            conn.close_reason()
                .map(TunnelError::from)
                .unwrap_or(TunnelError::Closed)
        };
        let (mut send, mut recv) = conn.open_bi().await.map_err(|_| closed())?;
        let bind = self.proof(conn, BIND)?;
        send.write_all(&bind).await.map_err(|_| closed())?;
        send.finish().map_err(|_| closed())?;
        let ready = recv.read_to_end(32).await.map_err(|err| match err {
            quinn::ReadToEndError::TooLong => TunnelError::Binding,
            _ => closed(),
        })?;
        if !bool::from(ready.ct_eq(&self.proof(conn, READY)?)) {
            return Err(TunnelError::Binding);
        }
        self.remaining().map(|_| ())
    }

    pub(crate) async fn bind_host(
        &self,
        conn: &Connection,
        authorized: &watch::Receiver<bool>,
    ) -> Result<(), TunnelError> {
        let (mut send, mut recv) = conn.accept_bi().await?;
        let bind = recv
            .read_to_end(32)
            .await
            .map_err(|_| TunnelError::Binding)?;
        if !bool::from(bind.ct_eq(&self.proof(conn, BIND)?)) {
            return Err(TunnelError::Binding);
        }
        self.remaining()?;
        check_authorization(authorized)?;
        let ready = self.proof(conn, READY)?;
        send.write_all(&ready)
            .await
            .map_err(|_| TunnelError::Closed)?;
        send.finish().map_err(|_| TunnelError::Closed)
    }
}

// A fresh permit belongs to one session. A revoke followed immediately by
// re-authorization must invalidate the old receiver even if values coalesced.
pub(crate) fn check_authorization(authorized: &watch::Receiver<bool>) -> Result<(), TunnelError> {
    if !*authorized.borrow() || authorized.has_changed().unwrap_or(true) {
        return Err(TunnelError::Revoked);
    }
    Ok(())
}
