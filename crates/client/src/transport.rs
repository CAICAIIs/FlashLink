//! Paired transport policy. The adapter owns sockets, credentials and process
//! handles. Only a successfully opened channel reports its actual path.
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
const TUNNEL: Duration = Duration::from_secs(65);
const DELAYS_MS: [u64; 4] = [750, 1500, 3000, 4000];

#[derive(Default)]
struct Recovery {
    deadline: Option<Instant>,
    step: usize,
}

impl Recovery {
    fn lost(&mut self, now: Instant, started: Instant, window: Duration) {
        // A brief return of video must not make recovery unbounded.
        if self.deadline.is_none() || now.duration_since(started) >= DIRECT {
            self.deadline = Some(now + window);
            self.step = 0;
        }
    }

    fn next(&mut self, now: Instant) -> Option<Duration> {
        let delay = Duration::from_millis(DELAYS_MS[self.step]);
        self.step = (self.step + 1).min(DELAYS_MS.len() - 1);
        (now + delay < self.deadline?).then_some(delay)
    }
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
        *self.diagnostic.lock().unwrap() = None;
        direct.bridge_only |= open.relay_only;
        let Outcome::Fallback { device, uuid, reason } =
            self.direct(platform, id, direct, true)?
        else {
            return Ok(());
        };
        let mut diagnostics: Vec<String> = reason.into_iter().collect();
        let mut played = false;
        let mut fallback = false;
        let result = self.attempts(platform, Some(TUNNEL), |player, switch| {
            let options = Open {
                relay_only: open.relay_only || fallback,
                ..open
            };
            fallback = false;
            let channel = platform.open(&device, options)?;
            self.check()?;
            open.wait_for_registration = false;
            let relay = channel.link.path == Path::Relay;
            if options.relay_only && !relay {
                return Err(Failure::Protocol("relay required".into()));
            }
            let result = platform.status(&device, &channel).and_then(|status| {
                self.check()?;
                crate::pairing::verify_peer(&uuid, &status.uuid, status.paired)?;
                platform.play(&device, &channel, status.handle, player)
            });
            if player.presented() {
                played = true;
                diagnostics.clear();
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
                if matches!(error, Failure::Transport(_))
                    && !played
                    && !options.relay_only
                    && !relay
                    && channel.unused_relay
                {
                    fallback = true;
                    *switch = true;
                }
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
        window: Option<Duration>,
        mut attempt: impl FnMut(&mut Playback<'_>, &mut bool) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut recovery = Recovery::default();
        loop {
            self.check()?;
            let mut player = self.next_attempt();
            let mut switch = false;
            let result = self.with_deadline(|| attempt(&mut player, &mut switch));
            self.check()?;
            match result {
                Err(Failure::Transport(_) | Failure::Interrupted(_)) if player.presented() => {
                    let Some(window) = window else {
                        return result.map_err(|e| match e {
                            Failure::Transport(reason) => Failure::Interrupted(reason),
                            other => other,
                        });
                    };
                    recovery.lost(
                        player.lost.unwrap_or_else(Instant::now),
                        player.started.unwrap(),
                        window,
                    );
                    *self.deadline.lock().unwrap() = recovery.deadline;
                }
                Err(Failure::Transport(_)) if switch => continue,
                Err(Failure::Transport(_)) if recovery.deadline.is_some() => {}
                Err(Failure::Channel(ref e)) if recovery.deadline.is_some() && e.transient() => {}
                _ => return result,
            }
            platform.recovering();
            let delay = recovery.next(Instant::now()).ok_or(Failure::RecoveryExpired)?;
            self.wait(delay)?;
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

#[derive(Debug, PartialEq, Eq)]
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
    fn recovery_keeps_the_original_budget_until_video_is_stable() {
        let start = Instant::now();
        for (window, seconds) in [(DIRECT, 15), (TUNNEL, 65)] {
            let mut recovery = Recovery::default();
            recovery.lost(start, start, window);
            let end = start + Duration::from_secs(seconds);
            assert_eq!(recovery.deadline, Some(end));
            assert_eq!(recovery.next(start), Some(Duration::from_millis(750)));
            recovery.lost(start + Duration::from_secs(5), start, window);
            assert_eq!(recovery.deadline, Some(end));
            assert_eq!(recovery.next(end - Duration::from_millis(1500)), None);
            recovery.lost(end, start, window);
            assert_eq!(recovery.deadline, Some(end + window));
            assert_eq!(recovery.next(end), Some(Duration::from_millis(750)));
        }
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
