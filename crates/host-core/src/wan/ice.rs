// SPDX-License-Identifier: GPL-3.0-only
//! Paired ICE/QUIC only. Gathering cannot stall the roster supervisor and
//! the signing identity never leaves that supervisor.
use super::{direct, Backend, BridgePurpose, Session, SessionControls, Trace};
use flashlink_wan_signaling::{fingerprint, ice, Envelope, Operation};
use flashlink_wan_tunnel::{
    ice_agent::Agent, parse_fingerprint, HostBridge, HostBridgeConfig, Identity, NetworkIce,
    TransportTuning, TunnelError,
};
use std::net::UdpSocket;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

const SETUP: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Direct,
    PersonalTurn,
}

impl Mode {
    pub(super) fn parse(data: &str) -> Option<Self> {
        if ice::parse_offer(data).is_ok() {
            Some(Self::Direct)
        } else if ice::parse_turn_offer(data).is_ok() {
            Some(Self::PersonalTurn)
        } else {
            None
        }
    }

    pub(super) fn supported_by(self, op: Operation) -> bool {
        match self {
            Self::Direct => op.supports_quic_ice(),
            Self::PersonalTurn => op.supports_quic_relay(),
        }
    }
}

pub(super) struct Endpoint {
    identity: Arc<Identity>,
    base: u16,
    stun: String,
    alternate: String,
    packet_override: bool,
}

pub(super) struct Pending {
    pub data: oneshot::Receiver<(String, &'static str)>,
    pub signed: Option<oneshot::Sender<Envelope>>,
    pub task: tokio::task::JoinHandle<Result<HostBridge, TunnelError>>,
}

impl Endpoint {
    pub(super) fn configured(
        dir: &Path,
        base: u16,
        cert: &[u8],
        key: &[u8],
        stun: &str,
        alternate: Option<&str>,
    ) -> Option<Self> {
        // A configured fixed endpoint takes precedence even if it is invalid.
        // A capable host may accept an opted-in paired client's signed offer.
        // An explicit disable (or malformed override) must always win.
        if std::env::var_os("FLASHLINK_QUIC_ICE").is_some_and(|v| v != "1")
            || std::env::var_os("FLASHLINK_QUIC_LISTEN").is_some()
            || dir.join(direct::LISTEN_FILE).try_exists().unwrap_or(true)
            || UdpSocket::bind((direct::WAN_SOURCE, 0)).is_err()
        {
            return None;
        }
        Some(Self {
            identity: Arc::new(Identity::from_pem(cert, key).ok()?),
            base,
            stun: stun.to_owned(),
            alternate: alternate.unwrap_or_default().to_owned(),
            packet_override: direct::packet_override(dir),
        })
    }

    pub(super) fn start(
        &self,
        offer: &Envelope,
        mode: Mode,
        controls: &SessionControls,
        trace: Trace,
        wake: std::sync::mpsc::Sender<super::WanCommand>,
    ) -> Result<Session, TunnelError> {
        let identity = self.identity.clone();
        let verify_offer = match mode {
            Mode::Direct => NetworkIce::verify_offer,
            Mode::PersonalTurn => NetworkIce::verify_turn_offer,
        };
        let remote = verify_offer(offer, &offer.session, identity.fingerprint(), &offer.client)?;
        if !controls.paired_clients().enabled().is_ok_and(|clients| {
            clients
                .iter()
                .any(|cert| fingerprint(cert.as_ref()) == offer.client)
        }) {
            return Err(TunnelError::Revoked);
        }
        let owner = parse_fingerprint(&offer.client).map_err(|_| TunnelError::Identity)?;
        let listener = controls
            .listen_quic(owner)
            .map_err(|_| TunnelError::Local)?;
        let sidecar_port = listener.port().map_err(|_| TunnelError::Local)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(flashlink_wan_tunnel::runtime_worker_threads(2))
            .thread_name("FlashLink ICE")
            .enable_all()
            .build()
            .map_err(|_| TunnelError::Local)?;
        let (permit, authorized) = watch::channel(true);
        let (generated, data) = oneshot::channel();
        let (signed, answer) = oneshot::channel::<Envelope>();
        let (gathered, agent) = oneshot::channel();
        let remote = remote.to_owned();
        let stun = self.stun.clone();
        let alternate = self.alternate.clone();
        // A separate bounded gather holds no signing key, listener or permit.
        // Dropping a pending session discards its result, even after re-pairing.
        std::thread::Builder::new()
            .name("FlashLink ICE gather".into())
            .spawn(move || {
                let _ = gathered.send(match mode {
                    Mode::Direct => Agent::answer_observed(&remote, &stun, &alternate),
                    Mode::PersonalTurn => Agent::answer_turn(&remote, &stun),
                });
            })
            .map_err(|_| TunnelError::Local)?;
        let base = self.base;
        let packet_override = self.packet_override;
        let client = offer.client.clone();
        let offer = offer.clone();
        let started = Instant::now();
        let diagnostics = trace.clone();
        let task = runtime.spawn(async move {
            tokio::time::timeout(SETUP, async {
                let agent = agent
                    .await
                    .map_err(|_| TunnelError::Cancelled)?
                    .map_err(|_| TunnelError::Network)?;
                let local = agent.description().map_err(|_| TunnelError::Local)?;
                let mapping = agent.router_mapping();
                if mode == Mode::Direct {
                    diagnostics.record(&format!("ice_mapping={}", agent.mapping()));
                    diagnostics.record(&format!("router_mapping={mapping}"));
                }
                let payload = match mode {
                    Mode::Direct => ice::answer_data(&offer.data, &local, base),
                    Mode::PersonalTurn => ice::turn_answer_data(&offer.data, &local, base),
                }
                .map_err(|_| TunnelError::Protocol)?;
                generated
                    .send((payload, mapping))
                    .map_err(|_| TunnelError::Cancelled)?;
                let _ = wake.send(super::WanCommand::Wake);
                let answer = answer.await.map_err(|_| TunnelError::Cancelled)?;
                let verify = match mode {
                    Mode::Direct => NetworkIce::verify,
                    Mode::PersonalTurn => NetworkIce::verify_turn,
                };
                let pair = verify(
                    &offer,
                    &answer,
                    &offer.session,
                    identity.fingerprint(),
                    &offer.client,
                    base,
                )?;
                let (binding, path) = pair.nominate(agent, &identity).await?;
                diagnostics.record("ice_nominated");
                let config = HostBridgeConfig {
                    base_port: base,
                    sidecar_port,
                    bind_addr: path.local_addr().map_err(|_| TunnelError::Local)?,
                    expected_client_fingerprint: offer.client,
                    tuning: TransportTuning {
                        host_loopback_source: direct::WAN_SOURCE,
                        require_host_loopback_source: true,
                        ..TransportTuning::paired_streaming()
                    },
                };
                HostBridge::start_ice(
                    &identity,
                    config,
                    path,
                    binding
                        .with_host_packet_override(packet_override)
                        .with_admission_deadline(started + SETUP),
                    authorized,
                )
                .await
            })
            .await
            .map_err(|_| TunnelError::Timeout)?
        });
        let pending = Pending {
            data,
            signed: Some(signed),
            task,
        };
        Ok(Session {
            trace,
            client,
            purpose: BridgePurpose::Paired,
            drain_until: None,
            listener,
            backend: Backend::Quic(Box::new(direct::Bridge::gathering(
                runtime, permit, pending, mode,
            ))),
            answered: false,
            posting: false,
            next_post: started,
            answer: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_or_bridge_only_turn_presence_cannot_admit_quic_relay() {
        for op in [
            Operation::Poll,
            Operation::PollTurn,
            Operation::PollTurnTransportV2,
            Operation::PollTurnQuicIce,
        ] {
            assert!(!Mode::PersonalTurn.supported_by(op));
        }
        assert!(Mode::Direct.supported_by(Operation::PollTurnQuicIce));
        assert!(Mode::Direct.supported_by(Operation::PollTurnQuicRelay));
        assert!(Mode::PersonalTurn.supported_by(Operation::PollTurnQuicRelay));
    }
}
