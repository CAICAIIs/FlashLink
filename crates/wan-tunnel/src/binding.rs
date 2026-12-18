// SPDX-License-Identifier: GPL-3.0-only
//! Phase 2B lab protocol. Existing SDP offers never enter this path.
use crate::{parse_fingerprint, validate_base_port};
use flashlink_wan_signaling::{fingerprint, unix_time, Envelope, CLOCK_SKEW_SECS};
use quinn::Connection;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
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

/// A verified, short-lived direct-UDP transcript, consumed by one connection attempt.
/// The caller supplies an independently remembered nonce, paired certificate pin and
/// authorized endpoint. Host admission and replay protection remain with the roster owner.
pub struct PairedSession {
    host: String,
    client: String,
    endpoint: SocketAddr,
    base: u16,
    context: [u8; 32],
    expires: u64,
}

impl PairedSession {
    /// Lab-only WAN/2 data. Deliberately distinct from production SDP and pair-*.
    pub const OFFER: &'static str = "FlashLink-QUIC/1 offer quic-v2 direct";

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
        Self::format_answer(offer, endpoint, base_port)
    }

    fn format_answer(
        offer: &Envelope,
        endpoint: SocketAddr,
        base_port: u16,
    ) -> Result<String, TunnelError> {
        validate_base_port(base_port).map_err(|_| TunnelError::Protocol)?;
        if endpoint.port() == 0
            || endpoint.ip().is_unspecified()
            || endpoint.ip().is_multicast()
            || matches!(endpoint, SocketAddr::V4(addr) if addr.ip().is_broadcast())
            || matches!(endpoint, SocketAddr::V6(addr) if addr.scope_id() != 0 || addr.flowinfo() != 0)
        {
            return Err(TunnelError::Protocol);
        }
        Ok(format!(
            "FlashLink-QUIC/1 answer quic-v2 direct {} {endpoint} {base_port}",
            fingerprint(offer.data.as_bytes())
        ))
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
        let mut fields = answer.data.rsplit(' ');
        let base = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or(TunnelError::Protocol)?;
        let endpoint = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or(TunnelError::Protocol)?;
        if answer.data != Self::format_answer(offer, endpoint, base)? {
            return Err(TunnelError::Protocol);
        }
        // Fixed-width decoded pins, 32 ASCII nonce bytes and two full payload hashes.
        // Both payloads include the purpose, protocol version and direct-only policy.
        let mut digest = Sha256::new();
        digest.update(b"FlashLink-WAN/2 paired-quic binding 1\0");
        digest.update(parse_fingerprint(&offer.host).map_err(|_| TunnelError::Identity)?);
        digest.update(parse_fingerprint(&offer.client).map_err(|_| TunnelError::Identity)?);
        digest.update(offer.session.as_bytes());
        digest.update(Sha256::digest(offer.data.as_bytes()));
        digest.update(Sha256::digest(answer.data.as_bytes()));
        Ok(Self {
            host: offer.host.clone(),
            client: offer.client.clone(),
            endpoint,
            base,
            context: digest.finalize().into(),
            expires: offer.time.min(answer.time).saturating_add(CLOCK_SKEW_SECS),
        })
    }

    pub(crate) fn check(
        &self,
        host: &str,
        client: &str,
        endpoint: SocketAddr,
        host_base: Option<u16>,
    ) -> Result<(), TunnelError> {
        if self.host != host || self.client != client {
            return Err(TunnelError::Identity);
        }
        if self.endpoint != endpoint || host_base.is_some_and(|base| self.base != base) {
            return Err(TunnelError::Binding);
        }
        self.remaining().map(|_| ())
    }

    pub(crate) fn remaining(&self) -> Result<std::time::Duration, TunnelError> {
        let seconds = self
            .expires
            .checked_sub(unix_time())
            .ok_or(TunnelError::Timeout)?;
        Ok(std::time::Duration::from_secs(seconds + 1))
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
