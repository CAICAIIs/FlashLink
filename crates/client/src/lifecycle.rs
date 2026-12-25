//! One request, from its first preparation to the last resource release.
//!
//! The driver executes one action at a time, outside the session. Tag every
//! completion (including timers) with the ID returned by Prepare. Use one
//! monotonic clock for the lifetime of the request. No I/O or sleeping here.
//!
//! ```
//! use flashlink_client::lifecycle::{PlaybackRoute, Session, SessionAction::*, SessionEvent::*};
//! use flashlink_client::session::Event;
//! use std::time::Duration;
//!
//! let mut session = Session::default();
//! let now = Duration::ZERO;
//! let Prepare(id) = session.handle(session.id(), Connect, now) else { unreachable!() };
//! // Resolve and verify the target before handing over the channel.
//! assert_eq!(session.handle(id, Ready(PlaybackRoute::Direct), now), StartPlayer);
//! assert_eq!(session.handle(id, Event::FirstFrame.into(), now), CommitRoute);
//! assert_eq!(session.handle(id, Cancel, now), StopPlayer);
//! assert_eq!(session.handle(id, Stopped(None), now), CloseChannel);
//! // Only after all resources have been dropped:
//! assert!(matches!(session.handle(id, Released { immediate: false }, now), Finished(_)));
//! ```
use crate::session::{AttemptId, Event, Failure, Phase};
use crate::transport::{self, ChannelErrorKind, Link, Retry, DIRECT, TUNNEL};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackRoute {
    Direct,
    /// A public address with a bridge available before the first frame.
    Public,
    Bridge,
    /// The caller wants a single playback result without automatic recovery.
    Once,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    /// Advance to another candidate from the driver's finite address list.
    Address,
    Bridge,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionPhase {
    Idle,
    Preparing,
    Authorizing,
    Player(Phase),
    Releasing,
    Switching(Fallback),
    Backoff,
    Finished,
}

/// A read-only view of one generation. No device names, credentials, raw
/// platform errors or diagnostics cross this boundary. The adapter supplies
/// the device label from the request it owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub id: AttemptId,
    pub phase: SessionPhase,
    pub link: Option<Link>,
    pub failure: Option<FailureKind>,
    pub deadline: Option<Duration>,
    pub retry_at: Option<Duration>,
    pub retry_count: usize,
}

impl SessionSnapshot {
    /// The owning UI may further restrict retry (e.g. a consumed pairing code).
    pub fn can_retry(&self) -> bool {
        self.phase == SessionPhase::Finished && self.failure.is_some()
    }

    pub fn can_cancel(&self) -> bool {
        !matches!(self.phase, SessionPhase::Idle | SessionPhase::Finished)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Cancelled,
    Expired,
    PairingTimeout,
    Identity,
    Revoked,
    MissingPairing,
    DesktopMissing,
    Busy,
    Setup,
    Protocol,
    Player,
    Network,
    Channel(ChannelErrorKind),
}

impl From<&Failure> for FailureKind {
    fn from(error: &Failure) -> Self {
        match error {
            Failure::Cancelled => Self::Cancelled,
            Failure::RecoveryExpired => Self::Expired,
            Failure::PairingTimeout => Self::PairingTimeout,
            Failure::MissingPairing => Self::MissingPairing,
            Failure::Identity => Self::Identity,
            Failure::Revoked => Self::Revoked,
            Failure::DesktopMissing => Self::DesktopMissing,
            Failure::Busy => Self::Busy,
            Failure::Setup(_) => Self::Setup,
            Failure::Protocol(_) => Self::Protocol,
            Failure::Player(_) => Self::Player,
            Failure::Interrupted(_) | Failure::Transport(_) => Self::Network,
            Failure::Channel(error) => Self::Channel(error.kind),
        }
    }
}

#[derive(Debug)]
pub enum SessionEvent {
    Connect,
    /// Explicit user retry after a terminal result.
    Retry,
    /// A preparation was abandoned and its platform resources released.
    Reprepare,
    Authorize,
    /// The platform has verified the target and prepared a playback channel.
    Ready(PlaybackRoute),
    PreparationFailed {
        error: Failure,
        alternative: Option<Fallback>,
    },
    Player {
        event: Event,
        /// A verified alternative, only relevant to a transport loss.
        alternative: Option<Fallback>,
    },
    /// The player has drained its event stream and stopped.
    Stopped(Option<Failure>),
    /// The previous channel and pending platform work have been released.
    Released {
        /// A fresh relay can skip the initial wait if the normal delay fits.
        immediate: bool,
    },
    RetryDue,
    Expire,
    Cancel,
}

impl From<Event> for SessionEvent {
    fn from(event: Event) -> Self {
        Self::Player {
            event,
            alternative: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
#[must_use = "execute the returned action before submitting its completion"]
pub enum SessionAction {
    Ignored,
    /// State changed while an already-issued action is still outstanding.
    Updated,
    Prepare(AttemptId),
    RequestAuthorization,
    StartPlayer,
    AwaitFirstFrame,
    CommitRoute,
    StopPlayer,
    CloseChannel,
    /// Dispatch RetryDue immediately for a new attempt on this path.
    Switch(Fallback),
    /// Absolute times. If no retry fits, arm only the expiry timer.
    ScheduleRetry {
        at: Option<Duration>,
        deadline: Duration,
    },
    Finished(Result<(), Failure>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Stop,
    Switch(Fallback),
    Recover(Duration),
}

#[derive(Default)]
struct Recovery {
    deadline: Option<Duration>,
    step: usize,
    retry_at: Option<Duration>,
}

/// No credentials, platform handles, or UI callbacks live in this object.
/// The ID before Connect is also the token for that first command.
pub struct Session {
    id: AttemptId,
    phase: SessionPhase,
    route: PlaybackRoute,
    link: Option<Link>,
    terminal: Option<FailureKind>,
    presented: Option<Duration>,
    lost: Option<Duration>,
    error: Option<Failure>,
    alternative: Option<Fallback>,
    switched: Option<Fallback>,
    recovery: Recovery,
}

impl Default for Session {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: AttemptId(NEXT.fetch_add(1, Ordering::Relaxed), 0),
            phase: SessionPhase::Idle,
            route: PlaybackRoute::Once,
            link: None,
            terminal: None,
            presented: None,
            lost: None,
            error: None,
            alternative: None,
            switched: None,
            recovery: Recovery::default(),
        }
    }
}

impl Session {
    pub fn id(&self) -> AttemptId {
        self.id
    }
    pub fn phase(&self) -> SessionPhase {
        self.phase
    }
    pub fn retry_count(&self) -> usize {
        self.recovery.step
    }
    /// Original budget, retained across brief returns of video.
    pub fn deadline(&self) -> Option<Duration> {
        self.recovery.deadline
    }
    pub fn retry_at(&self) -> Option<Duration> {
        self.recovery.retry_at
    }
    pub(crate) fn presented(&self) -> bool {
        self.presented.is_some()
    }
    pub(crate) fn result(&self) -> Result<(), Failure> {
        self.error.clone().map_or(Ok(()), Err)
    }

    /// A loopback reset can reach the player before the transport reports a
    /// terminal reason. Correct only that provisional network error, before
    /// Released chooses the next route. Never undo a user exit or cancellation.
    pub(crate) fn reconcile_channel(&mut self, result: &Result<(), Failure>) {
        if matches!(self.error, Some(Failure::Transport(_) | Failure::Interrupted(_))) {
            if let Err(error @ (Failure::Identity | Failure::Revoked | Failure::Protocol(_))) = result {
                self.error = Some(error.clone());
            }
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            id: self.id,
            phase: self.phase,
            link: self.link,
            failure: self.terminal.or_else(|| self.error.as_ref().map(FailureKind::from)),
            deadline: self.deadline(),
            retry_at: self.retry_at(),
            retry_count: self.retry_count(),
        }
    }

    /// Attach the verified link only when this exact attempt wins admission.
    /// Admission does not commit it to storage: only CommitRoute does that.
    pub fn open(
        &mut self,
        id: AttemptId,
        route: PlaybackRoute,
        link: Link,
        now: Duration,
    ) -> SessionAction {
        let action = self.handle(id, SessionEvent::Ready(route), now);
        if action == SessionAction::StartPlayer {
            self.link = Some(link);
        }
        action
    }

    fn prepare(&mut self) -> SessionAction {
        self.id.1 += 1;
        self.phase = SessionPhase::Preparing;
        self.route = PlaybackRoute::Once;
        self.link = None;
        self.terminal = None;
        self.presented = None;
        self.lost = None;
        self.error = None;
        self.alternative = None;
        self.recovery.retry_at = None;
        SessionAction::Prepare(self.id)
    }

    fn finish(&mut self, result: Result<(), Failure>) -> SessionAction {
        self.phase = SessionPhase::Finished;
        self.terminal = result.as_ref().err().map(FailureKind::from);
        self.link = None;
        self.recovery = Recovery::default();
        self.error = None;
        SessionAction::Finished(result)
    }

    fn closing(&mut self) -> SessionAction {
        self.phase = SessionPhase::Releasing;
        SessionAction::CloseChannel
    }

    fn stop(&mut self, error: Option<Failure>) -> SessionAction {
        self.error = error;
        if self.phase == SessionPhase::Player(Phase::Stopping) {
            SessionAction::Updated
        } else {
            self.phase = SessionPhase::Player(Phase::Stopping);
            SessionAction::StopPlayer
        }
    }

    fn abort(&mut self, reason: Failure) -> SessionAction {
        use SessionPhase::*;
        if self.error == Some(Failure::Cancelled) || self.error.as_ref() == Some(&reason) {
            return SessionAction::Ignored;
        }
        match self.phase {
            Finished => SessionAction::Ignored,
            Player(_) => self.stop(Some(reason)),
            Preparing | Authorizing => {
                self.error = Some(reason);
                self.closing()
            }
            Releasing => {
                self.error = Some(reason);
                SessionAction::Updated
            }
            _ => self.finish(Err(reason)),
        }
    }

    /// Only a hint until Released. A late decoder error or an explicit close
    /// while the player drains must still be able to suppress a network retry.
    pub(crate) fn next(&self) -> Next {
        let Some(error) = &self.error else {
            return Next::Stop;
        };
        let alternative = self.alternative.filter(|path| {
            matches!(self.switched, None | Some(Fallback::Address))
                || (self.switched == Some(Fallback::Bridge) && *path == Fallback::Relay)
        });
        match transport::retry(
            error,
            self.presented(),
            self.deadline().is_some(),
            alternative.is_some(),
        ) {
            Retry::Stop => Next::Stop,
            Retry::Fallback => alternative.map_or(Next::Stop, Next::Switch),
            Retry::Recover => {
                let window = match self.route {
                    PlaybackRoute::Direct | PlaybackRoute::Public => DIRECT,
                    PlaybackRoute::Bridge => TUNNEL,
                    PlaybackRoute::Once if self.presented() => return Next::Stop,
                    PlaybackRoute::Once => Duration::ZERO, // failure during preparation
                };
                if let (Some(start), Some(lost)) = (self.presented, self.lost) {
                    if self.deadline().is_none()
                        || transport::renew_window(lost.saturating_sub(start))
                    {
                        return Next::Recover(lost.saturating_add(window));
                    }
                }
                self.deadline().map_or(Next::Stop, Next::Recover)
            }
        }
    }

    fn released(&mut self, now: Duration, immediate: bool) -> SessionAction {
        self.link = None;
        match self.next() {
            Next::Stop => {
                let result = self.error.take().map_or(Ok(()), Err);
                self.finish(result)
            }
            Next::Switch(path) => {
                self.switched = Some(path);
                self.phase = SessionPhase::Switching(path);
                SessionAction::Switch(path)
            }
            Next::Recover(deadline) => {
                if now >= deadline {
                    return self.finish(Err(Failure::RecoveryExpired));
                }
                if self.deadline() != Some(deadline) {
                    self.recovery.step = 0;
                }
                let step = self.recovery.step;
                let at = transport::retry_delay(step, deadline - now).map(|delay| {
                    if immediate && step == 0 {
                        now
                    } else {
                        now + delay
                    }
                });
                self.recovery.deadline = Some(deadline);
                self.recovery.retry_at = at;
                self.phase = SessionPhase::Backoff;
                SessionAction::ScheduleRetry { at, deadline }
            }
        }
    }

    fn player(
        &mut self,
        phase: Phase,
        event: Event,
        alternative: Option<Fallback>,
        now: Duration,
    ) -> SessionAction {
        use SessionAction::*;
        let stopping = phase == Phase::Stopping;
        if stopping
            && matches!(
                self.error,
                None | Some(Failure::Cancelled | Failure::RecoveryExpired)
            )
        {
            return Ignored;
        }
        match event {
            Event::Connected if phase == Phase::Starting => {
                self.phase = SessionPhase::Player(Phase::WaitingForFrame);
                AwaitFirstFrame
            }
            Event::FirstFrame if matches!(phase, Phase::Starting | Phase::WaitingForFrame) => {
                self.presented = Some(now);
                self.phase = SessionPhase::Player(Phase::Playing);
                CommitRoute
            }
            Event::UserClosed => self.stop(None),
            Event::PlayerError(reason)
                if !stopping || !matches!(self.error, Some(Failure::Player(_))) =>
            {
                self.stop(Some(Failure::Player(reason)))
            }
            Event::NetworkError(reason) if !stopping => {
                self.lost = Some(now);
                self.alternative = alternative
                    .or_else(|| (self.route == PlaybackRoute::Public).then_some(Fallback::Bridge));
                self.stop(Some(if self.presented() {
                    Failure::Interrupted(reason)
                } else {
                    Failure::Transport(reason)
                }))
            }
            _ => Ignored,
        }
    }

    pub fn handle(&mut self, id: AttemptId, event: SessionEvent, now: Duration) -> SessionAction {
        use SessionAction::Ignored;
        use SessionEvent::*;
        use SessionPhase::*;
        if id != self.id {
            return Ignored;
        }
        if matches!(event, Cancel) {
            return self.abort(Failure::Cancelled);
        }
        // Never let a stale event trigger expiry or prevent a teardown acknowledgement.
        let expired = self.deadline().is_some_and(|end| now >= end)
            && (self.presented.is_none() || self.phase == Backoff);
        if matches!(event, Expire) {
            // Once shutdown has begun, Released checks the remaining time.
            // An old timer must not hide a user close or an authorization error.
            return if expired
                && !matches!(
                    self.phase,
                    Releasing | SessionPhase::Player(Phase::Stopping)
                ) {
                self.abort(Failure::RecoveryExpired)
            } else {
                Ignored
            };
        }
        match (self.phase, event) {
            (Idle, Connect) => self.prepare(),
            (Finished, Retry) => {
                self.switched = None;
                self.prepare()
            }
            (Switching(_), RetryDue) => self.prepare(),
            (Backoff, RetryDue) if expired => self.finish(Err(Failure::RecoveryExpired)),
            (Backoff, RetryDue) if self.retry_at().is_some_and(|at| now >= at) => {
                self.recovery.step = self.recovery.step.saturating_add(1);
                self.prepare()
            }
            (Preparing | Authorizing, Reprepare) if expired => self.abort(Failure::RecoveryExpired),
            (Preparing | Authorizing, Reprepare) => self.prepare(),
            (Preparing, Authorize) if self.deadline().is_none() && self.switched.is_none() => {
                self.phase = Authorizing;
                SessionAction::RequestAuthorization
            }
            (Preparing | Authorizing, Ready(_)) if expired => self.abort(Failure::RecoveryExpired),
            (Preparing, Ready(route))
                if matches!(self.switched, Some(Fallback::Bridge | Fallback::Relay))
                    && self.deadline().is_none()
                    && route != PlaybackRoute::Bridge =>
            {
                Ignored
            }
            (Preparing | Authorizing, Ready(route)) => {
                self.route = route;
                self.phase = SessionPhase::Player(Phase::Starting);
                SessionAction::StartPlayer
            }
            (Preparing | Authorizing, PreparationFailed { error, alternative }) => {
                self.error = Some(error);
                self.alternative = alternative;
                self.closing()
            }
            (SessionPhase::Player(phase), SessionEvent::Player { event, alternative }) => {
                if expired
                    && phase != Phase::Stopping
                    && !matches!(event, Event::UserClosed | Event::PlayerError(_))
                {
                    return self.abort(Failure::RecoveryExpired);
                }
                self.player(phase, event, alternative, now)
            }
            (SessionPhase::Player(phase), Stopped(error)) => {
                if phase != Phase::Stopping {
                    self.error = error.map(|error| match error {
                        Failure::Transport(reason) if self.presented() => {
                            Failure::Interrupted(reason)
                        }
                        other => other,
                    });
                    self.lost = self.error.as_ref().map(|_| now);
                }
                self.closing()
            }
            (Releasing, Released { immediate }) => self.released(now, immediate),
            _ => Ignored,
        }
    }
}
