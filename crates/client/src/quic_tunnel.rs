// SPDX-License-Identifier: GPL-3.0-only
//! Platform-neutral in-process paired QUIC client tunnel (RFC #120).
//!
//! Shared across Android (JNI) and non-Android Rust callers (#97, #146, #147)
//! without spawning `wan_bridge`. Exposes open, non-blocking cancel, actual
//! `Link { path, carrier }`, sanitized telemetry/MTU, `#146` failure mapping,
//! and deterministic loopback/TURN teardown on close or drop.

use crate::session::Failure;
use crate::transport::{Carrier, ChannelError, ChannelErrorKind, Link, Path};
use flashlink_wan_signaling::Envelope;
use flashlink_wan_tunnel::{
    runtime_worker_threads, ClientBridge, ClientBridgeConfig, Identity, PairedSession,
    TransportTuning, TunnelError,
};
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(feature = "native-ice")]
use std::sync::atomic::{AtomicI32, Ordering};
#[cfg(feature = "native-ice")]
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use tokio::sync::watch;

#[cfg(target_os = "android")]
pub(crate) static SHARED_SEAT: QuicSeat = QuicSeat::new();

/// True when the pinned native ICE adapter (`libjuice`) is linked in-process.
pub const fn ice_available() -> bool {
    cfg!(feature = "native-ice")
}

/// Stable, sanitized failure category string shared across JNI and diagnostics.
pub const fn error_category(error: TunnelError) -> &'static str {
    match error {
        TunnelError::Identity => "identity",
        TunnelError::Binding => "binding",
        TunnelError::Revoked => "revoked",
        TunnelError::Protocol => "protocol",
        TunnelError::Timeout => "timeout",
        TunnelError::NoResponse => "no_response",
        TunnelError::IceNoResponse => "ice_no_response",
        TunnelError::Network => "network",
        TunnelError::Local => "local",
        TunnelError::Cancelled => "cancelled",
        TunnelError::Closed => "closed",
        TunnelError::Unknown => "unknown",
    }
}

/// Map a low-level `TunnelError` into the #146 session `Failure` taxonomy.
/// `Identity`, `Revoked`, `Binding`, and `Protocol` are always terminal and
/// never authorize route or protocol fallback.
pub fn failure_from_tunnel(error: TunnelError, relay: bool) -> Failure {
    match error {
        TunnelError::Identity => Failure::Identity,
        TunnelError::Revoked => Failure::Revoked,
        TunnelError::Binding => Failure::Protocol("binding".into()),
        TunnelError::Protocol => Failure::Protocol("protocol".into()),
        TunnelError::Cancelled => Failure::Cancelled,
        TunnelError::Local => Failure::Channel(ChannelError::new(
            ChannelErrorKind::ConnectionSetupFailed,
            "本地跨网通道初始化失败。",
            error_category(error),
        )),
        TunnelError::IceNoResponse
        | TunnelError::NoResponse
        | TunnelError::Timeout
        | TunnelError::Network
        | TunnelError::Closed
        | TunnelError::Unknown => {
            let detail = error_category(error);
            if relay {
                Failure::Channel(
                    ChannelError::new(
                        ChannelErrorKind::RelayFailed,
                        "个人中继连接失败或中断。",
                        detail,
                    )
                    .network_timeout(),
                )
            } else {
                Failure::Channel(ChannelError::new(
                    ChannelErrorKind::DirectConnectFailed,
                    "跨网直连失败或中断。",
                    detail,
                ))
            }
        }
    }
}

/// Parameters for connecting to a paired host at an explicit UDP endpoint.
pub struct DirectConnect<'a> {
    pub offer: &'a Envelope,
    pub answer: &'a Envelope,
    pub nonce: &'a str,
    pub host_pin: &'a str,
    pub remote_addr: SocketAddr,
    /// Client loopback base port (may differ from the host's signed base port).
    pub local_base: u16,
    pub automatic: bool,
}

/// Parameters for completing signed ICE or Personal TURN nomination.
#[cfg(feature = "native-ice")]
pub struct IceConnect<'a> {
    pub offer: &'a Envelope,
    pub answer: &'a Envelope,
    pub nonce: &'a str,
    pub host_pin: &'a str,
    /// Host GameStream base port verified against the signed answer.
    pub remote_base: u16,
    /// Client loopback base port bound for the local player.
    pub local_base: u16,
}

enum Phase {
    Reserved,
    #[cfg(feature = "native-ice")]
    Gathered(flashlink_wan_tunnel::ice_agent::Agent),
    Ready(Box<ClientBridge>, Link),
    Ended,
}

/// Owned in-process paired QUIC client tunnel.
/// Dropping or closing cancels in-flight setup and waits for loopback listeners
/// and any TURN allocation to release before returning.
pub struct QuicTunnel {
    runtime: Option<Runtime>,
    stop: watch::Sender<bool>,
    phase: Mutex<Phase>,
    #[cfg(feature = "native-ice")]
    nomination_ms: AtomicI32,
    #[cfg(feature = "native-ice")]
    handshake_ms: AtomicI32,
    #[cfg(feature = "native-ice")]
    mapping: OnceLock<&'static str>,
}

impl QuicTunnel {
    pub fn new() -> Result<Self, TunnelError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(runtime_worker_threads(2))
            .thread_name("FlashLink Client QUIC")
            .enable_all()
            .build()
            .map_err(|_| TunnelError::Local)?;
        Ok(Self {
            runtime: Some(runtime),
            stop: watch::channel(false).0,
            phase: Mutex::new(Phase::Reserved),
            #[cfg(feature = "native-ice")]
            nomination_ms: AtomicI32::new(-1),
            #[cfg(feature = "native-ice")]
            handshake_ms: AtomicI32::new(-1),
            #[cfg(feature = "native-ice")]
            mapping: OnceLock::new(),
        })
    }

    fn runtime(&self) -> Result<&Runtime, TunnelError> {
        self.runtime.as_ref().ok_or(TunnelError::Closed)
    }

    fn block_on_safe<F>(&self, fut: F) -> Result<F::Output, TunnelError>
    where
        F: Future + Send,
        F::Output: Send,
    {
        let rt = self.runtime()?;
        if tokio::runtime::Handle::try_current().is_ok() {
            Ok(std::thread::scope(|s| {
                s.spawn(|| rt.block_on(fut)).join().expect("QUIC worker")
            }))
        } else {
            Ok(rt.block_on(fut))
        }
    }

    fn shutdown_bridge(&self, bridge: ClientBridge) {
        if let Ok(rt) = self.runtime() {
            if tokio::runtime::Handle::try_current().is_ok() {
                std::thread::scope(|s| {
                    let _ = s.spawn(|| rt.block_on(bridge.shutdown())).join();
                });
            } else {
                rt.block_on(bridge.shutdown());
            }
        }
    }

    /// Non-blocking cancellation signal (safe for UI threads or `#146` `Request::pending`).
    pub fn cancel(&self) {
        self.stop.send_replace(true);
    }

    /// Cancel and synchronously release loopback listeners and TURN allocations.
    pub fn close(&self) {
        self.stop.send_replace(true);
        let Ok(mut phase) = self.phase.lock() else {
            return;
        };
        if let Phase::Ready(bridge, _) = std::mem::replace(&mut *phase, Phase::Ended) {
            self.shutdown_bridge(*bridge);
        }
    }

    pub fn connect_direct(
        &self,
        params: DirectConnect<'_>,
        identity: Identity,
    ) -> Result<Link, TunnelError> {
        let session = PairedSession::verify(params.offer, params.answer, params.nonce)?;
        let config = ClientBridgeConfig {
            base_port: params.local_base,
            bind_addr: if params.remote_addr.is_ipv4() {
                (Ipv4Addr::UNSPECIFIED, 0).into()
            } else {
                (Ipv6Addr::UNSPECIFIED, 0).into()
            },
            remote_addr: params.remote_addr,
            expected_host_fingerprint: params.host_pin.to_owned(),
            tuning: TransportTuning::paired_streaming(),
        };
        let automatic = params.automatic;
        self.run(|phase| async move {
            if !matches!(phase, Phase::Reserved) {
                return Err(TunnelError::Binding);
            }
            let bridge = if automatic {
                ClientBridge::connect_bound_auto(&identity, config, session).await
            } else {
                ClientBridge::connect_bound(&identity, config, session).await
            }?;
            Ok((bridge, Path::DirectUdp))
        })
    }

    #[cfg(feature = "native-ice")]
    fn gather(
        &self,
        start: impl FnOnce() -> Result<flashlink_wan_tunnel::ice_agent::Agent, TunnelError>,
    ) -> Result<String, TunnelError> {
        let mut phase = self.phase.lock().map_err(|_| TunnelError::Local)?;
        if *self.stop.borrow() {
            *phase = Phase::Ended;
            return Err(TunnelError::Cancelled);
        }
        if !matches!(*phase, Phase::Reserved) {
            return Err(TunnelError::Closed);
        }
        let agent = match start() {
            Ok(agent) => agent,
            Err(error) => {
                *phase = Phase::Ended;
                return Err(error);
            }
        };
        let description = agent.description().map_err(|_| TunnelError::Local)?;
        let data = if agent.is_turn() {
            flashlink_wan_tunnel::ice_signaling::turn_offer_data(&description)
        } else {
            flashlink_wan_tunnel::ice_signaling::offer_data(&description)
        }
        .map_err(|_| TunnelError::Protocol)?;
        if *self.stop.borrow() {
            drop(agent);
            *phase = Phase::Ended;
            return Err(TunnelError::Cancelled);
        }
        if !agent.is_turn() {
            let _ = self.mapping.set(agent.mapping());
        }
        *phase = Phase::Gathered(agent);
        Ok(data)
    }

    #[cfg(feature = "native-ice")]
    pub fn offer_ice(&self, stun: &str) -> Result<String, TunnelError> {
        self.gather(|| {
            flashlink_wan_tunnel::ice_agent::Agent::offer(stun).map_err(|_| TunnelError::Network)
        })
    }

    #[cfg(feature = "native-ice")]
    pub fn offer_ice_observed(
        &self,
        stun: &str,
        alternate: &str,
        allow_silent_relay: bool,
    ) -> Result<String, TunnelError> {
        self.gather(|| {
            let agent = flashlink_wan_tunnel::ice_agent::Agent::offer_observed(stun, alternate)
                .map_err(|_| TunnelError::Network)?;
            Ok(if allow_silent_relay {
                agent.with_silent_relay()
            } else {
                agent
            })
        })
    }

    #[cfg(feature = "native-ice")]
    pub fn offer_turn(
        &self,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<String, TunnelError> {
        self.gather(|| {
            flashlink_wan_tunnel::ice_agent::Agent::offer_turn(url, username, password)
                .map_err(|_| TunnelError::Network)
        })
    }

    #[cfg(feature = "native-ice")]
    pub fn connect_ice(
        &self,
        params: IceConnect<'_>,
        identity: Identity,
    ) -> Result<Link, TunnelError> {
        self.connect_ice_for_session(params, identity, false)
    }

    /// A backup only affects failure detection. It cannot authorize a route
    /// change, a retry, or a different signed transport.
    #[cfg(feature = "native-ice")]
    pub fn connect_ice_for_session(
        &self,
        params: IceConnect<'_>,
        identity: Identity,
        backup: bool,
    ) -> Result<Link, TunnelError> {
        let offer = params.offer.clone();
        let answer = params.answer.clone();
        let nonce = params.nonce.to_owned();
        let host = params.host_pin.to_owned();
        let remote_base = params.remote_base;
        let local_base = params.local_base;
        let nomination_ms = &self.nomination_ms;
        let handshake_ms = &self.handshake_ms;
        self.run(|phase| async move {
            let Phase::Gathered(agent) = phase else {
                return Err(TunnelError::Closed);
            };
            // The local gather mode fixes the permitted signed dialect.
            let relay = agent.is_turn();
            let verify = if relay {
                flashlink_wan_tunnel::NetworkIce::verify_turn
            } else {
                flashlink_wan_tunnel::NetworkIce::verify
            };
            let pair = verify(
                &offer,
                &answer,
                &nonce,
                &host,
                identity.fingerprint(),
                remote_base,
            )?;
            let started = std::time::Instant::now();
            let (session, path) = pair.nominate(agent, &identity).await?;
            nomination_ms.store(
                started.elapsed().as_millis().try_into().unwrap_or(i32::MAX),
                Ordering::Relaxed,
            );
            let config = ClientBridgeConfig {
                base_port: local_base,
                bind_addr: path.local_addr().map_err(|_| TunnelError::Local)?,
                remote_addr: path.peer_addr().map_err(|_| TunnelError::Network)?,
                expected_host_fingerprint: host,
                tuning: if backup && !relay {
                    TransportTuning::direct_with_backup()
                } else {
                    TransportTuning::paired_streaming()
                },
            };
            let started = std::time::Instant::now();
            let bridge = ClientBridge::connect_ice(&identity, config, path, session).await?;
            handshake_ms.store(
                started.elapsed().as_millis().try_into().unwrap_or(i32::MAX),
                Ordering::Relaxed,
            );
            Ok((bridge, if relay { Path::Relay } else { Path::IceDirect }))
        })
    }

    fn run<F>(&self, connect: impl FnOnce(Phase) -> F + Send) -> Result<Link, TunnelError>
    where
        F: Future<Output = Result<(ClientBridge, Path), TunnelError>> + Send,
    {
        let mut phase = self.phase.lock().map_err(|_| TunnelError::Local)?;
        if *self.stop.borrow() {
            *phase = Phase::Ended;
            return Err(TunnelError::Cancelled);
        }
        if matches!(*phase, Phase::Ready(..) | Phase::Ended) {
            return Err(TunnelError::Closed);
        }
        let initial = std::mem::replace(&mut *phase, Phase::Ended);
        let mut stop = self.stop.subscribe();
        let result = self.block_on_safe(async move {
            tokio::select! {
                biased;
                _ = stop.wait_for(|cancel| *cancel) => Err(TunnelError::Cancelled),
                result = connect(initial) => result,
            }
        })?;
        if *self.stop.borrow() {
            if let Ok((bridge, _)) = result {
                self.shutdown_bridge(bridge);
            }
            return Err(TunnelError::Cancelled);
        }
        let (bridge, path) = result?;
        if let Some(error) = bridge.close_reason() {
            self.shutdown_bridge(bridge);
            return Err(error);
        }
        let link = Link {
            path,
            carrier: Carrier::QuicV2,
        };
        *phase = Phase::Ready(Box::new(bridge), link);
        Ok(link)
    }

    pub fn link(&self) -> Option<Link> {
        let phase = self.phase.try_lock().ok()?;
        match &*phase {
            Phase::Ready(_, link) => Some(*link),
            _ => None,
        }
    }

    pub fn close_reason(&self) -> Option<TunnelError> {
        let phase = self.phase.try_lock().ok()?;
        match &*phase {
            Phase::Ready(bridge, _) => bridge.close_reason(),
            Phase::Ended => Some(TunnelError::Closed),
            _ => None,
        }
    }

    pub fn video_packet_size(&self) -> Option<u16> {
        let phase = self.phase.try_lock().ok()?;
        match &*phase {
            Phase::Ready(bridge, _) if !*self.stop.borrow() && bridge.close_reason().is_none() => {
                bridge.video_packet_size()
            }
            _ => None,
        }
    }

    pub fn path_metrics(&self) -> Option<String> {
        let phase = self.phase.try_lock().ok()?;
        let Phase::Ready(bridge, _) = &*phase else {
            return None;
        };
        let stats = bridge.telemetry();
        Some(stats.path_metrics(stats.quic.as_ref()?))
    }

    pub fn stats(&self) -> String {
        let Ok(phase) = self.phase.try_lock() else {
            return "state=connecting".into();
        };
        let (bridge, link) = match &*phase {
            Phase::Reserved => return "state=connecting".into(),
            #[cfg(feature = "native-ice")]
            Phase::Gathered(_) => return "state=connecting".into(),
            Phase::Ended => return "state=closed".into(),
            Phase::Ready(bridge, link) => (bridge, link),
        };
        let state = bridge.close_reason().map_or("ready", error_category);
        let t = bridge.telemetry();
        format!(
            "state={state} video_rx={} audio_rx={} control_tx={} control_rx={} video_bytes={} path={} transport={}",
            t.video.recv_packets,
            t.audio.recv_packets,
            t.control.sent_packets,
            t.control.recv_packets,
            t.video.recv_bytes,
            link.path.name(),
            link.carrier.name(),
        )
    }

    pub fn ice_mapping(&self) -> &'static str {
        #[cfg(feature = "native-ice")]
        {
            self.mapping.get().copied().unwrap_or("unknown")
        }
        #[cfg(not(feature = "native-ice"))]
        {
            "unknown"
        }
    }

    /// ICE path ready to authenticated BIND/READY and loopback admission.
    /// A failed or incomplete handshake has no duration to report.
    #[cfg(feature = "native-ice")]
    pub fn quic_handshake_ms(&self) -> i32 {
        self.handshake_ms.load(Ordering::Relaxed)
    }

    pub fn ice_nomination_ms(&self) -> i32 {
        #[cfg(feature = "native-ice")]
        {
            self.nomination_ms.load(Ordering::Relaxed)
        }
        #[cfg(not(feature = "native-ice"))]
        {
            -1
        }
    }
}

impl Drop for QuicTunnel {
    fn drop(&mut self) {
        self.close();
        if let Some(rt) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                let _ = std::thread::spawn(move || drop(rt)).join();
            } else {
                drop(rt);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatError {
    Busy,
    Unavailable,
}

struct SeatState {
    generation: i64,
    attempt: Option<Arc<QuicTunnel>>,
}

/// Generation-scoped single active tunnel seat so stale handles cannot collide
/// on loopback ports or tear down a newer session.
pub struct QuicSeat {
    inner: Mutex<SeatState>,
}

impl QuicSeat {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(SeatState {
                generation: 0,
                attempt: None,
            }),
        }
    }

    pub fn create(&self) -> Result<i64, SeatError> {
        let mut seat = self.inner.lock().map_err(|_| SeatError::Unavailable)?;
        if seat.attempt.is_some() {
            return Err(SeatError::Busy);
        }
        let id = seat.generation.checked_add(1).ok_or(SeatError::Unavailable)?;
        let tunnel = QuicTunnel::new().map_err(|_| SeatError::Unavailable)?;
        seat.generation = id;
        seat.attempt = Some(Arc::new(tunnel));
        Ok(id)
    }

    pub fn lookup(&self, id: i64) -> Option<Arc<QuicTunnel>> {
        let seat = self.inner.lock().ok()?;
        (seat.generation == id).then(|| seat.attempt.clone())?
    }

    pub fn cancel(&self, id: i64) -> bool {
        let Some(attempt) = self.lookup(id) else {
            return false;
        };
        attempt.cancel();
        true
    }

    /// Hold the seat until listeners and TURN allocations have stopped.
    pub fn close(&self, id: i64) {
        let Some(attempt) = self.lookup(id) else {
            return;
        };
        attempt.close();
        if let Ok(mut seat) = self.inner.lock() {
            if seat.generation == id {
                seat.attempt = None;
            }
        }
    }
}

impl Default for QuicSeat {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_errors_are_never_classified_as_transient_network_failures() {
        for relay in [false, true] {
            assert_eq!(failure_from_tunnel(TunnelError::Identity, relay), Failure::Identity);
            assert_eq!(failure_from_tunnel(TunnelError::Revoked, relay), Failure::Revoked);
            assert_eq!(
                failure_from_tunnel(TunnelError::Binding, relay),
                Failure::Protocol("binding".into())
            );
            assert_eq!(
                failure_from_tunnel(TunnelError::Protocol, relay),
                Failure::Protocol("protocol".into())
            );
            assert_eq!(failure_from_tunnel(TunnelError::Cancelled, relay), Failure::Cancelled);

            let Failure::Channel(local) = failure_from_tunnel(TunnelError::Local, relay) else {
                panic!("expected local channel error");
            };
            assert_eq!(local.kind, ChannelErrorKind::ConnectionSetupFailed);
            assert!(!local.transient());

            for retryable in [
                TunnelError::IceNoResponse,
                TunnelError::NoResponse,
                TunnelError::Timeout,
                TunnelError::Network,
            ] {
                let Failure::Channel(err) = failure_from_tunnel(retryable, relay) else {
                    panic!("expected channel error for {retryable:?}");
                };
                assert!(err.transient());
                assert_eq!(
                    err.kind,
                    if relay {
                        ChannelErrorKind::RelayFailed
                    } else {
                        ChannelErrorKind::DirectConnectFailed
                    }
                );
                assert_eq!(err.detail, error_category(retryable));
            }
        }
    }

    #[test]
    fn seat_prevents_concurrent_tunnels_and_isolates_stale_generations() {
        let seat = QuicSeat::new();
        let first = seat.create().unwrap();
        assert_eq!(seat.create(), Err(SeatError::Busy));
        assert!(seat.cancel(first));
        seat.close(first);
        assert!(seat.lookup(first).is_none());

        let second = seat.create().unwrap();
        assert!(second > first);
        assert!(!seat.cancel(first));
        seat.close(first);
        assert!(seat.lookup(second).is_some());
        seat.close(second);
        assert!(seat.lookup(second).is_none());
    }
}
