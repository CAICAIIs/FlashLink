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
}

impl<'a> NetworkIce<'a> {
    /// The supervisor also checks its roster and replay cache before gathering.
    pub fn verify_offer(
        offer: &'a Envelope,
        nonce: &str,
        host: &str,
        client: &str,
    ) -> Result<&'a str, TunnelError> {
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
        offer
            .verify(unix_time())
            .map_err(|_| TunnelError::Identity)?;
        ice::parse_offer(&offer.data).map_err(|_| TunnelError::Protocol)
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
        if answer.op != "answer" {
            return Err(TunnelError::Protocol);
        }
        answer
            .verify(unix_time())
            .map_err(|_| TunnelError::Identity)?;
        if answer.host != host || answer.client != client || answer.session != nonce {
            return Err(TunnelError::Binding);
        }
        let host_desc =
            ice::parse_answer(&offer.data, &answer.data, base).map_err(|_| TunnelError::Binding)?;
        Ok(Self {
            offer,
            answer,
            base,
            client: client_desc,
            host: host_desc,
        })
    }

    // A peer-reflexive NAT mapping need not have appeared in the initial
    // candidates. At least one side of a direct pair must be an advertised
    // destination. The adapter pins the actual pair after ICE authentication.
    fn bind(self, host: SocketAddr, client: SocketAddr) -> Result<PairedSession, TunnelError> {
        let contains = |desc, addr| ice::candidates(desc).is_ok_and(|a| a.contains(&addr));
        if host == client
            || host.is_ipv4() != client.is_ipv4()
            || !ice::valid_candidate(host)
            || !ice::valid_candidate(client)
            || !(contains(self.host, host) || contains(self.client, client))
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
        if agent.description().map_err(|_| TunnelError::Local)? != expected {
            return Err(TunnelError::Binding);
        }
        let path: std::sync::Arc<dyn crate::NominatedIce> = agent
            .nominate(remote)
            .await
            .map_err(|_| TunnelError::Network)?;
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
