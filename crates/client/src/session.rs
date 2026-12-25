//! Paired direct connections. The caller owns I/O, credentials, translated
//! progress messages and the lifetime of each player. No host service required.
use crate::lifecycle::{
    Fallback, PlaybackRoute, Session, SessionAction, SessionEvent, SessionPhase,
};
use crate::transport::{Carrier, Link, Path};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
    RecoveryExpired,
    PairingTimeout,
    Channel(crate::transport::ChannelError),
    MissingPairing,
    Identity,
    Revoked,
    DesktopMissing,
    Busy,
    Setup(String),
    Protocol(String),
    Player(String),
    Interrupted(String),
    /// Only this failure permits another address before playback.
    Transport(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Lan,
    Ip,
    Public,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub address: String,
    pub port: u16,
    pub route: Route,
    pub timeout: Duration,
}

pub struct Device<T> {
    pub uuid: String,
    pub local: String,
    pub port: u16,
    pub remote: Option<String>,
    pub previous: Option<Route>,
    pub handle: T,
}

pub struct Status<T> {
    pub uuid: String,
    pub paired: bool,
    pub handle: T,
}

/// Handles stay opaque to the session and are dropped before trying another
/// address. A platform may keep keys or a pinned connection inside them.
pub trait Platform {
    type Device;
    type Peer;

    fn load(&self, id: &str) -> Result<Option<Device<Self::Device>>, Failure>;
    fn recovering(&self) {}
    fn discover(&self, id: &str) -> Option<(String, u16)>;
    fn on_link(&self, ip: Ipv4Addr) -> bool;
    fn probe(&self, device: &Self::Device, probe: &Probe) -> Result<Status<Self::Peer>, Failure>;
    fn stream(
        &self,
        device: &Self::Device,
        probe: &Probe,
        peer: Self::Peer,
        player: &mut Playback<'_>,
    ) -> Result<(), Failure>;
}

pub enum Outcome<T> {
    Finished,
    /// Hand off to the existing authenticated WAN path, never to pairing.
    Fallback {
        device: T,
        uuid: String,
        reason: Option<String>,
    },
}

#[derive(Default)]
pub struct DirectOptions<'a> {
    pub bridge_only: bool,
    pub selected: Option<(&'a str, u16)>,
}

pub struct Request {
    pub(crate) started: Instant,
    session: Mutex<Session>,
    driving: AtomicBool,
    cancelled: AtomicBool,
    pub(crate) diagnostic: Mutex<Option<String>>,
    pub(crate) deadline: Mutex<Option<Instant>>,
    interrupt: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// A request performs one blocking platform operation at a time.
#[must_use]
pub struct Pending<'a>(&'a Request);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.interrupt.lock().unwrap().take();
    }
}

/// Only the current driver may advance preparation or consume a retry.
/// Cancellation and player callbacks do not need this permit.
#[must_use]
pub(crate) struct Driver<'a>(&'a Request);

impl Drop for Driver<'_> {
    fn drop(&mut self) {
        self.0.driving.store(false, Ordering::Release);
    }
}

impl Default for Request {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            session: Mutex::new(Session::default()),
            driving: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            interrupt: Mutex::new(None),
            deadline: Mutex::new(None),
            diagnostic: Mutex::new(None),
        }
    }
}

impl Request {
    pub(crate) fn driver(&self) -> Result<Driver<'_>, Failure> {
        self.check()?;
        self.driving
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Driver(self))
            .map_err(|_| Failure::Busy)
    }

    pub fn snapshot(&self) -> crate::lifecycle::SessionSnapshot {
        self.session.lock().unwrap().snapshot()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.interrupt_pending();
        let mut session = self.session.lock().unwrap();
        let id = session.id();
        // The blocked driver observes the flag and drains its own resources.
        let _ = session.handle(id, SessionEvent::Cancel, self.started.elapsed());
    }

    pub(crate) fn interrupt_pending(&self) {
        let interrupt = self.interrupt.lock().unwrap().take();
        if let Some(interrupt) = interrupt {
            interrupt();
        }
    }

    /// Keep the guard alive for the duration of the wait. The callback must
    /// only signal the operation, never wait for the worker to finish.
    pub fn pending(
        &self,
        interrupt: impl FnOnce() + Send + 'static,
    ) -> Result<Pending<'_>, Failure> {
        let mut slot = self.interrupt.lock().unwrap();
        self.check()?;
        if slot.is_some() {
            return Err(Failure::Busy);
        }
        *slot = Some(Box::new(interrupt));
        Ok(Pending(self))
    }

    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn check(&self) -> Result<(), Failure> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(Failure::Cancelled)
        } else if self.deadline.lock().unwrap().is_some_and(|end| Instant::now() >= end) {
            Err(Failure::RecoveryExpired)
        } else {
            Ok(())
        }
    }

    /// Bound TCP connect, before the adapter has a socket it can interrupt.
    pub fn timeout(&self, maximum: Duration) -> Result<Duration, Failure> {
        self.check()?;
        match *self.deadline.lock().unwrap() {
            Some(end) => end.checked_duration_since(Instant::now())
                .filter(|remaining| !remaining.is_zero())
                .map(|remaining| remaining.min(maximum))
                .ok_or(Failure::RecoveryExpired),
            None => Ok(maximum),
        }
    }

    pub fn wait(&self, delay: Duration) -> Result<(), Failure> {
        let (tx, rx) = std::sync::mpsc::channel();
        let _pending = self.pending(move || {
            let _ = tx.send(());
        })?;
        let _ = rx.recv_timeout(self.timeout(delay)?);
        self.check()
    }

    pub(crate) fn prepare(&self) -> Result<Playback<'_>, Failure> {
        let mut session = self.session.lock().unwrap();
        self.check()?;
        let id = session.id();
        let event = match session.phase() {
            SessionPhase::Idle => SessionEvent::Connect,
            SessionPhase::Finished => SessionEvent::Retry,
            SessionPhase::Switching(_) | SessionPhase::Backoff => SessionEvent::RetryDue,
            // The driver keeps one ID across authorization, load, discovery and the first probe.
            SessionPhase::Preparing | SessionPhase::Authorizing => {
                return Ok(Playback::new(self, id))
            }
            _ => return Err(Failure::Busy),
        };
        match session.handle(id, event, self.started.elapsed()) {
            SessionAction::Prepare(id) => Ok(Playback::new(self, id)),
            SessionAction::Finished(Err(error)) => Err(error),
            _ => Err(Failure::Busy),
        }
    }

    /// Preflight failures have no player or retained channel. Finish the
    /// attempt so a later explicit retry gets a fresh ID, even before probing.
    pub(crate) fn preflight<T>(
        &self,
        run: impl FnOnce(&Playback<'_>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let attempt = self.prepare()?;
        match run(&attempt) {
            Ok(value) => Ok(value),
            Err(error) => {
                let _ = attempt.send(SessionEvent::PreparationFailed {
                    error,
                    alternative: None,
                });
                match attempt.send(SessionEvent::Released { immediate: false }) {
                    SessionAction::Finished(Err(error)) => Err(error),
                    _ => Err(Failure::Cancelled),
                }
            }
        }
    }

    /// Compatibility entry point for standalone event streams. The caller
    /// owns teardown and signals replacement by asking for the next attempt.
    pub fn next_attempt(&self) -> Playback<'_> {
        let inactive = || Playback::new(self, AttemptId(0, 0));
        let Ok(_driver) = self.driver() else {
            // The standalone API has no error return. Never issue a live ID
            // belonging to a different driver.
            return inactive();
        };
        let mut session = self.session.lock().unwrap();
        let id = session.id();
        let now = self.started.elapsed();
        if matches!(session.phase(), SessionPhase::Player(_)) {
            let _ = session.handle(id, SessionEvent::Stopped(None), now);
        }
        if session.phase() == SessionPhase::Releasing {
            let _ = session.handle(id, SessionEvent::Released { immediate: false }, now);
        }
        let event = match session.phase() {
            SessionPhase::Idle => SessionEvent::Connect,
            SessionPhase::Finished => SessionEvent::Retry,
            _ => return inactive(),
        };
        let SessionAction::Prepare(id) = session.handle(id, event, now) else {
            return inactive();
        };
        let _ = session.handle(id, SessionEvent::Ready(PlaybackRoute::Once), now);
        Playback::new(self, id)
    }

    pub fn connect<P: Platform>(
        &self,
        platform: &P,
        id: &str,
        options: DirectOptions<'_>,
    ) -> Result<Outcome<P::Device>, Failure> {
        let _driver = self.driver()?;
        self.direct(platform, id, options, false)
    }

    pub(crate) fn direct<P: Platform>(
        &self,
        platform: &P,
        id: &str,
        options: DirectOptions<'_>,
        recover: bool,
    ) -> Result<Outcome<P::Device>, Failure> {
        let (device, probes) = self.preflight(|_| {
            let device = platform.load(id)?.ok_or(Failure::MissingPairing)?;
            self.check()?;
            if options.bridge_only {
                return Ok((device, Vec::new()));
            }
            let found = match options.selected {
                Some((address, port)) => Some((address.to_owned(), port)),
                None => platform.discover(id),
            };
            self.check()?;
            let mut probes = candidates(&device, found, |ip| platform.on_link(ip));
            if options.selected.is_some() {
                probes[0].timeout = Duration::from_secs(4);
            }
            Ok((device, probes))
        })?;
        let mut reason = None;
        let mut probes = probes.into_iter();
        if let Some(mut probe) = probes.next() {
            let route = if recover {
                PlaybackRoute::Direct
            } else {
                PlaybackRoute::Once
            };
            let result = self.attempts(platform, |player, switch| {
                // Recovery uses the same endpoint. Only an explicit
                // address switch may advance the finite candidate list.
                if switch == Some(Fallback::Address) {
                    probe = probes.next().expect("advertised address candidate");
                }
                player.alternative = if probes.len() > 0 {
                    Some(Fallback::Address)
                } else {
                    recover.then_some(Fallback::Bridge)
                };
                let status = platform.probe(&device.handle, &probe)?;
                self.check()?;
                crate::pairing::verify_peer(&device.uuid, &status.uuid, status.paired)?;
                player.ready(route, Link {
                    path: Path::Address(probe.route),
                    carrier: Carrier::Native,
                })?;
                platform.stream(&device.handle, &probe, status.handle, player)
            });
            match result {
                Ok(()) => return Ok(Outcome::Finished),
                Err(Failure::Transport(error)) => reason = Some(error),
                Err(error) => return Err(error),
            }
        }
        self.check()?;
        Ok(Outcome::Fallback {
            device: device.handle,
            uuid: device.uuid,
            reason,
        })
    }
}

/// Rank only endpoints still in the current candidate set. A remembered
/// private address from another LAN is not evidence that a VPN is active.
/// Keep it as a last resort unless the user explicitly configured it.
pub(crate) fn address_priority(on_link: bool, recent: bool, manual: bool, private_v4: bool) -> u8 {
    match (on_link, recent, manual, private_v4) {
        (true, true, _, _) => 0,
        (true, false, _, _) => 1,
        (false, true, false, true) => 5,
        (false, false, false, true) => 6,
        (false, true, _, _) => 2,
        (false, false, true, _) => 3,
        (false, false, false, _) => 4,
    }
}

fn candidates<T>(
    device: &Device<T>,
    found: Option<(String, u16)>,
    on_link: impl Fn(Ipv4Addr) -> bool,
) -> Vec<Probe> {
    let mut probes = Vec::new();
    if let Some((address, port)) = found {
        probes.push(Probe {
            address,
            port,
            route: Route::Lan,
            timeout: Duration::from_secs(3),
        });
    }
    // An explicitly selected or freshly discovered endpoint precedes the cache.
    let local = device.local.as_str();
    let remote = device.remote.as_deref().unwrap_or_default();
    let previous = match device.previous {
        Some(Route::Lan | Route::Ip) => local,
        Some(Route::Public) => remote,
        None => "",
    };
    let mut cached = [local, remote].map(|address| {
        let ip = address.parse::<Ipv4Addr>().ok();
        let nearby = ip.is_some_and(&on_link);
        let private = ip.is_some_and(|ip| ip.is_private() || ip.is_link_local());
        let last = previous == address;
        let priority = address_priority(nearby, last, false, private);
        let probe = Probe {
            address: address.to_owned(),
            port: device.port,
            route: if address != local {
                Route::Public
            } else if nearby {
                Route::Lan
            } else {
                Route::Ip
            },
            timeout: Duration::from_millis(if nearby || last { 1200 } else { 750 }),
        };
        (priority, probe)
    });
    cached.sort_by_key(|(priority, _)| *priority);
    for (_, probe) in cached {
        if !probe.address.is_empty()
            && !probes
                .iter()
                .any(|p| p.address == probe.address && p.port == probe.port)
        {
            probes.push(probe);
        }
    }
    probes
}

#[derive(Debug, PartialEq, Eq)]
pub enum Desktop {
    Launch(i32),
    Resume(i32),
}

pub fn desktop<'a>(
    running: i32,
    apps: impl Iterator<Item = (i32, &'a str)>,
) -> Result<Desktop, Failure> {
    let (id, _) = apps
        .into_iter()
        .find(|(_, title)| title.eq_ignore_ascii_case("Desktop"))
        .ok_or(Failure::DesktopMissing)?;
    match running {
        0 => Ok(Desktop::Launch(id)),
        current if current == id => Ok(Desktop::Resume(id)),
        _ => Err(Failure::Busy),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttemptId(pub(crate) u64, pub(crate) u64);

impl AttemptId {
    pub fn generation(self) -> u64 {
        self.1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    WaitingForFrame,
    Playing,
    Stopping,
}

#[derive(Debug)]
pub enum Event {
    Connected,
    FirstFrame,
    NetworkError(String),
    PlayerError(String),
    UserClosed,
}

pub struct Playback<'a> {
    request: &'a Request,
    id: AttemptId,
    pub(crate) alternative: Option<Fallback>,
    pub(crate) immediate_handoff: bool,
}

impl<'a> Playback<'a> {
    fn new(request: &'a Request, id: AttemptId) -> Self {
        Self {
            request,
            id,
            alternative: None,
            immediate_handoff: false,
        }
    }

    pub fn id(&self) -> AttemptId {
        self.id
    }

    pub(crate) fn send(&self, event: SessionEvent) -> SessionAction {
        let mut session = self.request.session.lock().unwrap();
        let action = session.handle(self.id, event, self.request.started.elapsed());
        match action {
            SessionAction::ScheduleRetry { deadline, .. } => {
                *self.request.deadline.lock().unwrap() = Some(self.request.started + deadline);
            }
            SessionAction::Finished(_) => *self.request.deadline.lock().unwrap() = None,
            _ => {}
        }
        action
    }

    pub(crate) fn ready(&self, route: PlaybackRoute, link: Link) -> Result<(), Failure> {
        self.request.check()?;
        let mut session = self.request.session.lock().unwrap();
        if session.open(self.id, route, link, self.request.started.elapsed()) == SessionAction::StartPlayer {
            Ok(())
        } else {
            self.request.check().and(Err(Failure::Cancelled))
        }
    }

    pub(crate) fn presented(&self) -> bool {
        let session = self.request.session.lock().unwrap();
        session.id() == self.id && session.presented()
    }

    /// The deadline mutex orders presentation against the blocking I/O watchdog.
    /// The original recovery budget stays in the session until playback is stable.
    pub fn event(&mut self, id: AttemptId, event: Event) -> Option<Phase> {
        if id != self.id || self.request.cancelled.load(Ordering::Acquire) {
            return None;
        }
        let mut session = self.request.session.lock().unwrap();
        let mut deadline = self.request.deadline.lock().unwrap();
        let now = Instant::now();
        if deadline.is_some_and(|end| now >= end) {
            return None;
        }
        let event = SessionEvent::Player {
            event,
            alternative: self.alternative,
        };
        match session.handle(id, event, now.duration_since(self.request.started)) {
            SessionAction::AwaitFirstFrame => Some(Phase::WaitingForFrame),
            SessionAction::CommitRoute => {
                *deadline = None;
                Some(Phase::Playing)
            }
            SessionAction::StopPlayer | SessionAction::Updated => Some(Phase::Stopping),
            _ => None,
        }
    }

    pub fn stopped(&mut self, exit_error: Option<String>) -> Result<(), Failure> {
        self.request.check()?;
        self.close(exit_error.map_or(Ok(()), |reason| Err(Failure::Player(reason))))
    }

    /// A platform may return an error directly instead of reporting player
    /// events. Record that result once, after any queued player events drain.
    pub(crate) fn close(&self, result: Result<(), Failure>) -> Result<(), Failure> {
        let mut session = self.request.session.lock().unwrap();
        if self.id != session.id() {
            return Err(Failure::Cancelled);
        }
        session.reconcile_channel(&result);
        // An interrupted socket may report a generic cancellation. Let the
        // core distinguish expiry from a terminal result already draining.
        if self.request.check() == Err(Failure::RecoveryExpired) {
            let _ = session.handle(
                self.id,
                SessionEvent::Expire,
                self.request.started.elapsed(),
            );
        }
        let now = self.request.started.elapsed();
        let event = match session.phase() {
            SessionPhase::Preparing | SessionPhase::Authorizing => {
                SessionEvent::PreparationFailed {
                    error: result.err().ok_or(Failure::Busy)?,
                    alternative: self.alternative,
                }
            }
            SessionPhase::Player(_) => {
                if let Err(Failure::Transport(reason)) = result {
                    let event = SessionEvent::Player {
                        event: Event::NetworkError(reason),
                        alternative: self.alternative,
                    };
                    let _ = session.handle(self.id, event, now);
                    SessionEvent::Stopped(None)
                } else {
                    SessionEvent::Stopped(result.err())
                }
            }
            SessionPhase::Releasing => return session.result(),
            _ => return Err(Failure::Cancelled),
        };
        let _ = session.handle(self.id, event, now);
        session.result()
    }
}
