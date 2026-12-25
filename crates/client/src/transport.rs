//! Paired transport policy. The adapter owns sockets, credentials and process
//! handles. Only a successfully opened channel reports its actual path.
use crate::lifecycle::{Fallback, PlaybackRoute, SessionAction, SessionEvent};
use crate::session::{DirectOptions, Failure, Outcome, Platform, Playback, Request, Status};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Address(crate::session::Route),
    DirectUdp,
    IceDirect,
    Ipv4,
    Ipv6,
    Relay,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    Native,
    BridgeV1,
    QuicV2,
}

impl Carrier {
    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::BridgeV1 => "bridge-v1",
            Self::QuicV2 => "quic-v2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub path: Path,
    pub carrier: Carrier,
}

impl Path {
    pub fn name(self) -> &'static str {
        use crate::session::Route;
        match self {
            Self::Address(Route::Lan) => "lan",
            Self::Address(Route::Ip) => "ip",
            Self::Address(Route::Public) => "public",
            Self::DirectUdp => "direct_udp",
            Self::IceDirect => "ice_direct",
            Self::Ipv4 => "ipv4",
            Self::Ipv6 => "ipv6",
            Self::Relay => "personal_turn",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Open {
    pub relay_only: bool,
    pub wait_for_registration: bool,
}

/// Dropping the handle closes the tunnel and releases any TURN allocation.
/// A new attempt must get a fresh channel, even during recovery.
pub struct Channel<T> {
    pub handle: T,
    pub link: Link,
    pub unused_relay: bool,
}

pub trait Transport: Platform {
    type Handle;
    fn open(&self, device: &Self::Device, options: Open) -> Result<Channel<Self::Handle>, Failure>;
    /// Snapshot the sanitized bridge trace before the handle is released.
    fn diagnostic(&self, channel: &Channel<Self::Handle>) -> String;
    fn status(
        &self,
        device: &Self::Device,
        channel: &Channel<Self::Handle>,
    ) -> Result<Status<Self::Peer>, Failure>;
    fn play(
        &self,
        device: &Self::Device,
        channel: &Channel<Self::Handle>,
        peer: Self::Peer,
        player: &mut Playback<'_>,
    ) -> Result<(), Failure>;
}

pub(crate) const DIRECT: Duration = Duration::from_secs(15);
pub(crate) const TUNNEL: Duration = Duration::from_secs(65);
const DELAYS_MS: [u64; 4] = [750, 1500, 3000, 4000];

pub(crate) fn try_addresses(bridge_only: bool, relay_only: bool) -> bool {
    !bridge_only && !relay_only
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Retry {
    Stop,
    Fallback,
    Recover,
}

/// Both drivers use this after classifying a platform failure. Only a first
/// connection gets a one-shot fallback. A retry cannot restart that chain.
pub(crate) fn retry(
    error: &Failure,
    presented: bool,
    recovering: bool,
    alternative: bool,
) -> Retry {
    match error {
        Failure::Transport(_) | Failure::Interrupted(_) if presented => Retry::Recover,
        Failure::Transport(_) if recovering => Retry::Recover,
        Failure::Transport(_) if alternative => Retry::Fallback,
        Failure::Channel(error) if recovering && error.transient() => Retry::Recover,
        _ => Retry::Stop,
    }
}

// Brief returns of video must not reset the budget. Keep the caller's
// monotonic clock and measure stable playback from presentation, not setup.
pub(crate) fn renew_window(played: Duration) -> bool {
    played >= DIRECT
}

pub(crate) fn retry_delay(step: usize, remaining: Duration) -> Option<Duration> {
    let delay = Duration::from_millis(DELAYS_MS[step.min(DELAYS_MS.len() - 1)]);
    (delay < remaining).then_some(delay)
}

impl Request {
    pub fn take_diagnostic(&self) -> Option<String> {
        self.diagnostic.lock().unwrap().take()
    }

    /// Only a saved identity can reach this entry point. No pairing code is
    /// retained or accepted by the transport, including after a disconnect.
    pub fn run<P: Transport>(
        &self,
        platform: &P,
        id: &str,
        mut direct: DirectOptions<'_>,
        mut open: Open,
    ) -> Result<(), Failure> {
        let _driver = self.driver()?;
        *self.diagnostic.lock().unwrap() = None;
        direct.bridge_only = !try_addresses(direct.bridge_only, open.relay_only);
        let Outcome::Fallback {
            device,
            uuid,
            reason,
        } = self.direct(platform, id, direct, true)?
        else {
            return Ok(());
        };
        let mut diagnostics: Vec<String> = reason.into_iter().collect();
        let result = self.attempts(platform, |player, switch| {
            let options = Open {
                relay_only: open.relay_only || switch == Some(Fallback::Relay),
                ..open
            };
            let channel = platform.open(&device, options)?;
            self.check()?;
            open.wait_for_registration = false;
            let relay = channel.link.path == Path::Relay;
            if options.relay_only && !relay {
                return Err(Failure::Protocol("relay required".into()));
            }
            player.alternative =
                (!options.relay_only && !relay && channel.unused_relay).then_some(Fallback::Relay);
            let result = platform.status(&device, &channel).and_then(|status| {
                self.check()?;
                crate::pairing::verify_peer(&uuid, &status.uuid, status.paired)?;
                player.ready(PlaybackRoute::Bridge, channel.link)?;
                platform.play(&device, &channel, status.handle, player)
            });
            let result = player.close(result);
            if player.presented() {
                diagnostics.clear();
                // A verified ICE stream with a configured backup has a different
                // path to try. Drop the old room first and keep recovery on the
                // relay only for this run. A later reconnect starts from prefs.
                if matches!(result, Err(Failure::Interrupted(_)))
                    && channel.link.carrier == Carrier::QuicV2
                {
                    // The initial open may already have selected TURN after
                    // proven ICE silence. Don't probe the dead path again.
                    let handoff = channel.link.path == Path::IceDirect
                        && player.alternative == Some(Fallback::Relay);
                    open.relay_only |= relay || handoff;
                    player.immediate_handoff = handoff;
                }
            }
            if let Err(error) = &result {
                let trace = platform.diagnostic(&channel);
                let detail = match error {
                    Failure::Transport(reason) | Failure::Interrupted(reason) => {
                        format!("{trace}\n{reason}")
                    }
                    _ => trace,
                };
                // Bound history even over repeated recoveries.
                if diagnostics.len() == 3 {
                    diagnostics.remove(1);
                }
                diagnostics.push(detail);
            }
            result
        });
        if result.is_err() && !diagnostics.is_empty() {
            *self.diagnostic.lock().unwrap() = Some(diagnostics.join("\n"));
        }
        result
    }

    // Interrupt a blocking TLS read on expiry, not just the next operation.
    // The watcher is scoped to this attempt and disarmed by the first frame.
    fn with_deadline<T>(&self, run: impl FnOnce() -> T) -> T {
        let deadline = *self.deadline.lock().unwrap();
        let Some(end) = deadline else {
            return run();
        };
        std::thread::scope(|scope| {
            let (done, rx) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                let remaining = end.saturating_duration_since(Instant::now());
                if matches!(rx.recv_timeout(remaining), Err(std::sync::mpsc::RecvTimeoutError::Timeout))
                    && self.check() == Err(Failure::RecoveryExpired)
                {
                    self.interrupt_pending();
                }
            });
            let result = run();
            drop(done);
            result
        })
    }

    pub(crate) fn attempts(
        &self,
        platform: &impl Platform,
        mut attempt: impl FnMut(&mut Playback<'_>, Option<Fallback>) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut switch = None;
        loop {
            let mut player = self.prepare()?;
            let result = self.with_deadline(|| attempt(&mut player, switch.take()));
            // The closure owns the channel. All handles and diagnostics have
            // been finalized before a switch or another open is permitted.
            let result = player.close(result);
            let action = player.send(SessionEvent::Released {
                immediate: player.immediate_handoff,
            });
            self.check()?;
            match action {
                SessionAction::Finished(result) => return result,
                SessionAction::Switch(Fallback::Bridge) => return result,
                SessionAction::Switch(next) => switch = Some(next),
                SessionAction::ScheduleRetry { at, deadline } => {
                    platform.recovering();
                    let delay = at
                        .unwrap_or(deadline)
                        .saturating_sub(self.started.elapsed());
                    if let Err(error) = self.wait(delay) {
                        if error == Failure::RecoveryExpired {
                            let _ = player.send(SessionEvent::Expire);
                        }
                        return Err(error);
                    }
                }
                _ => return Err(Failure::Cancelled),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelErrorKind {
    HostOffline,
    AuthRevoked,
    ConnectionSetupFailed,
    DirectConnectFailed,
    RelayFailed,
    SignalingUnavailable,
    Network,
    PairCodeInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelError {
    pub kind: ChannelErrorKind,
    pub message: String,
    pub detail: String,
    retryable: bool,
}

impl ChannelError {
    pub fn new(kind: ChannelErrorKind, message: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail: detail.into(),
            retryable: matches!(
                kind,
                ChannelErrorKind::HostOffline | ChannelErrorKind::DirectConnectFailed | ChannelErrorKind::Network
            ),
        }
    }

    /// A setup/relay timeout is temporary even when the same UI category
    /// also covers permanent configuration errors.
    pub fn network_timeout(mut self) -> Self {
        if matches!(self.kind, ChannelErrorKind::RelayFailed | ChannelErrorKind::ConnectionSetupFailed) {
            self.retryable = true;
        }
        self
    }

    pub fn transient(&self) -> bool {
        self.retryable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_errors_never_select_an_alternative_or_extend_recovery() {
        for error in [
            Failure::Identity,
            Failure::Revoked,
            Failure::Cancelled,
            Failure::RecoveryExpired,
            Failure::Player("decoder".into()),
            Failure::Channel(ChannelError::new(ChannelErrorKind::AuthRevoked, "", "")),
        ] {
            for (presented, recovering) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                assert_eq!(retry(&error, presented, recovering, true), Retry::Stop);
            }
        }
    }

    #[test]
    fn late_tunnel_rejection_cancels_a_pending_relay_or_retry() {
        use crate::session::Event;
        for presented in [false, true] {
            for error in [Failure::Revoked, Failure::Identity, Failure::Protocol("binding".into())] {
                let request = Request::default();
                let mut player = request.prepare().unwrap();
                player.alternative = Some(Fallback::Relay);
                let link = Link { path: Path::IceDirect, carrier: Carrier::QuicV2 };
                player.ready(PlaybackRoute::Bridge, link).unwrap();
                if presented {
                    player.event(player.id(), Event::FirstFrame);
                }
                player.event(player.id(), Event::NetworkError("loopback".into()));
                assert!(player.stopped(None).is_err());
                assert_eq!(player.close(Err(error.clone())), Err(error.clone()));
                assert_eq!(
                    player.send(SessionEvent::Released { immediate: false }),
                    SessionAction::Finished(Err(error))
                );
            }
        }
    }

    #[test]
    fn recovery_arms_the_watchdog_until_the_next_first_frame() {
        use crate::session::{Event, Phase};
        let request = Request::default();
        let mut first = request.prepare().unwrap();
        let link = Link {
            path: Path::Address(crate::session::Route::Lan),
            carrier: Carrier::Native,
        };
        first.ready(PlaybackRoute::Direct, link).unwrap();
        assert_eq!(request.snapshot().link, Some(link));
        first.event(first.id(), Event::FirstFrame);
        first.event(first.id(), Event::NetworkError("lost".into()));
        assert!(matches!(first.stopped(None), Err(Failure::Interrupted(_))));
        let SessionAction::ScheduleRetry { deadline, .. } =
            first.send(SessionEvent::Released { immediate: true })
        else {
            panic!("expected immediate recovery");
        };
        let end = Some(request.started + deadline);
        assert_eq!(*request.deadline.lock().unwrap(), end);
        let mut next = request.prepare().unwrap();
        assert_eq!(request.snapshot().link, None);
        next.ready(PlaybackRoute::Direct, link).unwrap();
        next.event(next.id(), Event::Connected);
        assert_eq!(*request.deadline.lock().unwrap(), end);
        assert_eq!(
            next.event(next.id(), Event::FirstFrame),
            Some(Phase::Playing)
        );
        assert_eq!(*request.deadline.lock().unwrap(), None);
    }

    #[test]
    fn expiry_interrupts_a_blocked_operation_without_cancelling_the_request() {
        let request = Request::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let _guard = request.pending(move || tx.send(()).unwrap()).unwrap();
        *request.deadline.lock().unwrap() = Some(Instant::now() + Duration::from_millis(50));
        request.with_deadline(|| rx.recv_timeout(Duration::from_secs(3)).unwrap());
        assert_eq!(request.check(), Err(Failure::RecoveryExpired));
    }

    #[test]
    fn expired_recovery_cannot_commit_a_late_frame() {
        let request = Request::default();
        let mut player = request.next_attempt();
        *request.deadline.lock().unwrap() = Some(Instant::now());
        assert_eq!(player.event(player.id(), crate::session::Event::FirstFrame), None);
        assert_eq!(request.check(), Err(Failure::RecoveryExpired));
    }
}
