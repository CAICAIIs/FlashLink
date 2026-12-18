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
const LEGACY_PACKET_SIZE: u16 = 1024;
const VIDEO_OVERHEAD: u16 = 1 + 16;
// RTSP fixes the packet size for the session. Reserve the configured Quinn
// short header (flags, 8-byte CID, worst-case packet number), AEAD tag and
// DATAGRAM frame bound even after DPLPMTUD falls back to a 1200-byte payload.
const FLOOR_DATAGRAM: u16 = 1200 - (1 + 8 + 4 + 16 + 9);

fn video_packet_size(datagram: u16) -> Result<u16, TunnelError> {
    // One route byte, then RTP. Sunshine includes the video header in P and
    // sends parity shards of the same size. Moonlight already subtracts 32
    // bytes for video encryption in SDP, so the wire size is P + 16 either way.
    let size = datagram.saturating_sub(VIDEO_OVERHEAD) & !15;
    if datagram > FLOOR_DATAGRAM || size < LEGACY_PACKET_SIZE {
        return Err(TunnelError::Protocol);
    }
    Ok(size)
}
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
    /// A signed client-side direct ICE checklist sent probes but only
    /// received validated STUN observer responses before the deadline.
    IceNoResponse,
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
    host_datagram_limit: u16,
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
        // Both payloads include the purpose, protocol version and path policy.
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
            host_datagram_limit: FLOOR_DATAGRAM,
        })
    }

    /// With an independent engine packet cap, don't increase the remote
    /// player's request. Keep the same authenticated READY format.
    pub fn with_host_packet_override(mut self, configured: bool) -> Self {
        if configured {
            self.host_datagram_limit = LEGACY_PACKET_SIZE + VIDEO_OVERHEAD;
        }
        self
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

    fn ready(&self, conn: &Connection, budget: Option<u16>) -> Result<Vec<u8>, TunnelError> {
        let Some(limit) = budget else {
            return Ok(self.proof(conn, READY)?.to_vec());
        };
        let mut ready = vec![0; 34];
        let mut context = self.context.to_vec();
        context.extend_from_slice(&limit.to_be_bytes());
        conn.export_keying_material(&mut ready[..32], READY, &context)
            .map_err(|_| TunnelError::Binding)?;
        ready[32..].copy_from_slice(&limit.to_be_bytes());
        Ok(ready)
    }

    fn verify_ready(&self, conn: &Connection, ready: &[u8]) -> Result<u16, TunnelError> {
        let budget = match (crate::auth::budget_negotiated(conn)?, ready.len()) {
            (true, 34) => Some(u16::from_be_bytes([ready[32], ready[33]])),
            (false, 32) => None,
            _ => return Err(TunnelError::Binding),
        };
        if !bool::from(ready.ct_eq(&self.ready(conn, budget)?)) {
            return Err(TunnelError::Binding);
        }
        budget.map_or(Ok(LEGACY_PACKET_SIZE), video_packet_size)
    }

    pub(crate) async fn bind_client(
        &self,
        conn: &Connection,
        receive_window: usize,
    ) -> Result<u16, TunnelError> {
        let closed = || {
            conn.close_reason()
                .map(TunnelError::from)
                .unwrap_or(TunnelError::Closed)
        };
        let (mut send, mut recv) = conn.open_bi().await.map_err(|_| closed())?;
        let bind = self.proof(conn, BIND)?;
        send.write_all(&bind).await.map_err(|_| closed())?;
        send.finish().map_err(|_| closed())?;
        let ready = recv.read_to_end(34).await.map_err(|err| match err {
            quinn::ReadToEndError::TooLong => TunnelError::Binding,
            _ => closed(),
        })?;
        let size = self.verify_ready(conn, &ready)?;
        self.remaining()?;
        // Quinn 0.11 charges a Bytes handle as well as the DATAGRAM data
        // against its receive window. This can be tighter than the frame
        // limit advertised to the sender when a small buffer is configured.
        let local = receive_window.saturating_sub(size_of::<bytes::Bytes>());
        Ok(size.min(video_packet_size(
            local.min(usize::from(FLOOR_DATAGRAM)) as u16
        )?))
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
        // Only this endpoint can report the host -> viewer DATAGRAM limit.
        // TURN ChannelData wraps the entire QUIC packet outside this budget.
        let budget = if crate::auth::budget_negotiated(conn)? {
            let max = conn.max_datagram_size().ok_or(TunnelError::Protocol)?;
            let limit = max.min(usize::from(self.host_datagram_limit)) as u16;
            video_packet_size(limit)?;
            Some(limit)
        } else {
            None
        };
        let ready = self.ready(conn, budget)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_size_rounds_down_and_never_spends_future_mtu_growth() {
        assert_eq!(video_packet_size(1040), Err(TunnelError::Protocol));
        assert_eq!(video_packet_size(1041), Ok(1024));
        assert_eq!(video_packet_size(1152), Ok(1120));
        assert_eq!(video_packet_size(1153), Ok(1136));
        assert_eq!(video_packet_size(1162), Ok(1136));
        assert_eq!(video_packet_size(1163), Err(TunnelError::Protocol));
    }

    #[tokio::test]
    async fn ready_format_is_bound_to_tls_and_cannot_downgrade_on_error() {
        let new_room = || PairedSession {
            host: String::new(),
            client: String::new(),
            path: Path::Direct(([127, 0, 0, 1], 1234).into()),
            base: 47989,
            context: [42; 32],
            expires: unix_time() + 60,
            admission_deadline: None,
            host_datagram_limit: FLOOR_DATAGRAM,
        };
        let (_permit, authorized) = watch::channel(true);
        for (old_host, old_client, capped) in [
            (true, false, false),
            (false, true, false),
            (false, false, false),
            (false, false, true),
        ] {
            let room = new_room().with_host_packet_override(capped);
            let (client, host) = crate::auth::tests::bound_pair(old_host, old_client).await;
            let legacy = old_host || old_client;
            let v1 = room.proof(&host, READY).unwrap();
            let mut v2 = room.ready(&host, Some(1162)).unwrap();
            if legacy {
                assert_eq!(room.verify_ready(&client, &v1), Ok(1024));
                assert_eq!(room.verify_ready(&client, &v2), Err(TunnelError::Binding));
            } else {
                assert_eq!(room.verify_ready(&client, &v1), Err(TunnelError::Binding));
                assert_eq!(
                    room.verify_ready(&client, &v2[..33]),
                    Err(TunnelError::Binding)
                );
                v2[33] ^= 1;
                assert_eq!(room.verify_ready(&client, &v2), Err(TunnelError::Binding));
                let invalid = room.ready(&host, Some(0)).unwrap();
                assert_eq!(
                    room.verify_ready(&client, &invalid),
                    Err(TunnelError::Protocol)
                );
            }
            let (size, ()) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::try_join!(
                    room.bind_client(&client, 1200),
                    room.bind_host(&host, &authorized)
                )
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!(size, if legacy || capped { 1024 } else { 1136 });
        }
    }
}
