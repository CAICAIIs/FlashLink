// SPDX-License-Identifier: GPL-3.0-only
//! Signed multi-candidate ICE is a separate protocol from the loopback lab.
//! A verified transcript alone cannot be handed to either bridge: only a
//! successful nomination on the corresponding local agent yields a session.
use super::{PairedSession, Path, TunnelError};
use flashlink_wan_signaling::{ice, unix_time, Envelope, UNPAIRED_HOST_SENTINEL};
use std::net::SocketAddr;

pub struct NetworkIce<'a> {
    offer: &'a Envelope,
    answer: &'a Envelope,
    base: u16,
    client: &'a str,
    host: &'a str,
    relay: Option<SocketAddr>,
}

impl<'a> NetworkIce<'a> {
    /// The supervisor also checks its roster and replay cache before gathering.
    pub fn verify_offer(
        offer: &'a Envelope,
        nonce: &str,
        host: &str,
        client: &str,
    ) -> Result<&'a str, TunnelError> {
        Self::check_sender(offer, nonce, host, client)?;
        ice::parse_offer(&offer.data).map_err(|_| TunnelError::Protocol)
    }

    pub fn verify_turn_offer(
        offer: &'a Envelope,
        nonce: &str,
        host: &str,
        client: &str,
    ) -> Result<&'a str, TunnelError> {
        Self::check_sender(offer, nonce, host, client)?;
        ice::parse_turn_offer(&offer.data).map_err(|_| TunnelError::Protocol)
    }

    fn check_sender(
        offer: &Envelope,
        nonce: &str,
        host: &str,
        client: &str,
    ) -> Result<(), TunnelError> {
        if offer.op != "offer" {
            return Err(TunnelError::Protocol);
        }
        if offer.host != host
            || offer.client != client
            || host == UNPAIRED_HOST_SENTINEL
            || host == client
        {
            return Err(TunnelError::Identity);
        }
        if offer.session != nonce {
            return Err(TunnelError::Binding);
        }
        offer.verify(unix_time()).map_err(|_| TunnelError::Identity)
    }

    pub fn verify(
        offer: &'a Envelope,
        answer: &'a Envelope,
        nonce: &str,
        host: &str,
        client: &str,
        base: u16,
    ) -> Result<Self, TunnelError> {
        let client_desc = Self::verify_offer(offer, nonce, host, client)?;
        Self::check_answer(offer, answer)?;
        let host_desc =
            ice::parse_answer(&offer.data, &answer.data, base).map_err(|_| TunnelError::Binding)?;
        Ok(Self {
            offer,
            answer,
            base,
            client: client_desc,
            host: host_desc,
            relay: None,
        })
    }

    pub fn verify_turn(
        offer: &'a Envelope,
        answer: &'a Envelope,
        nonce: &str,
        host: &str,
        client: &str,
        base: u16,
    ) -> Result<Self, TunnelError> {
        let client_desc = Self::verify_turn_offer(offer, nonce, host, client)?;
        Self::check_answer(offer, answer)?;
        let host_desc = ice::parse_turn_answer(&offer.data, &answer.data, base)
            .map_err(|_| TunnelError::Binding)?;
        let relay = ice::relay_candidate(client_desc).map_err(|_| TunnelError::Protocol)?;
        Ok(Self {
            offer,
            answer,
            base,
            client: client_desc,
            host: host_desc,
            relay: Some(relay),
        })
    }

    fn check_answer(offer: &Envelope, answer: &Envelope) -> Result<(), TunnelError> {
        if answer.op != "answer" {
            return Err(TunnelError::Protocol);
        }
        answer
            .verify(unix_time())
            .map_err(|_| TunnelError::Identity)?;
        if answer.host != offer.host
            || answer.client != offer.client
            || answer.session != offer.session
        {
            return Err(TunnelError::Binding);
        }
        Ok(())
    }

    // A peer-reflexive NAT mapping need not have appeared in the initial
    // candidates. At least one side of a direct pair must be an advertised
    // destination. The adapter pins the actual pair after ICE authentication.
    fn bind(self, host: SocketAddr, client: SocketAddr) -> Result<PairedSession, TunnelError> {
        let contains = |desc, addr| ice::candidates(desc).is_ok_and(|a| a.contains(&addr));
        // A host NAT may learn a peer-reflexive port. The TURN allocation
        // itself must always match the signed client offer on BOTH peers.
        let bound = match self.relay {
            Some(relay) => relay == client,
            None => contains(self.host, host) || contains(self.client, client),
        };
        if host == client
            || host.is_ipv4() != client.is_ipv4()
            || !ice::valid_candidate(host)
            || !ice::valid_candidate(client)
            || !bound
        {
            return Err(TunnelError::Binding);
        }
        PairedSession::from_verified(
            self.offer,
            self.answer,
            self.base,
            Path::Ice { host, client },
        )
    }

    pub async fn nominate(
        self,
        agent: crate::ice_agent::Agent,
        local_identity: &crate::Identity,
    ) -> Result<(PairedSession, std::sync::Arc<dyn crate::NominatedIce>), TunnelError> {
        let local = local_identity.fingerprint();
        let is_host = local == self.offer.host;
        let (expected, remote) = if is_host {
            (self.host, self.client)
        } else if local == self.offer.client {
            (self.client, self.host)
        } else {
            return Err(TunnelError::Identity);
        };
        if agent.is_turn() != self.relay.is_some()
            || agent.description().map_err(|_| TunnelError::Local)? != expected
        {
            return Err(TunnelError::Binding);
        }
        let path: std::sync::Arc<dyn crate::NominatedIce> = match agent.nominate(remote).await {
            Ok(path) => path,
            Err(err)
                if !is_host
                    && self.relay.is_none()
                    && crate::ice_agent::checks_unanswered(&err) =>
            {
                // An expired transcript cannot authorize recovery either.
                let now = unix_time();
                self.offer.verify(now).map_err(|_| TunnelError::Identity)?;
                self.answer.verify(now).map_err(|_| TunnelError::Identity)?;
                return Err(TunnelError::IceNoResponse);
            }
            Err(_) => return Err(TunnelError::Network),
        };
        let mapped = path.advertised_addr().map_err(|_| TunnelError::Network)?;
        let peer = path.peer_addr().map_err(|_| TunnelError::Network)?;
        let session = if is_host {
            self.bind(mapped, peer)
        } else {
            self.bind(peer, mapped)
        }?;
        session.remaining()?;
        Ok((session, path))
    }
}
