//! Paired direct connections. The caller owns I/O, credentials, translated
//! progress messages and the lifetime of each player. No host service required.
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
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
        reason: Option<String>,
    },
}

#[derive(Default)]
pub struct DirectOptions<'a> {
    pub bridge_only: bool,
    pub selected: Option<(&'a str, u16)>,
    pub failed: Option<(&'a str, u16, String)>,
}

pub struct Request {
    id: u64,
    attempt: AtomicU64,
    cancelled: AtomicBool,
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

impl Default for Request {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            attempt: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            interrupt: Mutex::new(None),
        }
    }
}

impl Request {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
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
        } else {
            Ok(())
        }
    }

    pub fn next_attempt(&self) -> Playback<'_> {
        Playback {
            request: self,
            id: AttemptId(self.id, self.attempt.fetch_add(1, Ordering::AcqRel) + 1),
            phase: Phase::Starting,
            presented: false,
            error: None,
        }
    }

    pub fn connect<P: Platform>(
        &self,
        platform: &P,
        id: &str,
        options: DirectOptions<'_>,
    ) -> Result<Outcome<P::Device>, Failure> {
        self.check()?;
        let device = platform.load(id)?.ok_or(Failure::MissingPairing)?;
        self.check()?;
        let mut reason = None;
        if !options.bridge_only {
            let found = match options.selected {
                Some((address, port)) => Some((address.to_owned(), port)),
                None => platform.discover(id),
            };
            self.check()?;
            let mut probes = candidates(&device, found, |ip| platform.on_link(ip));
            if options.selected.is_some() {
                probes[0].timeout = Duration::from_secs(4);
            }
            if let Some((address, port, error)) = options.failed {
                probes.retain(|p| p.address != address || p.port != port);
                reason = Some(error);
            }
            for probe in probes {
                self.check()?;
                let mut player = self.next_attempt();
                let result = platform.probe(&device.handle, &probe).and_then(|status| {
                    self.check()?;
                    if !status.paired {
                        return Err(Failure::Revoked);
                    }
                    if status.uuid != device.uuid {
                        return Err(Failure::Identity);
                    }
                    platform.stream(&device.handle, &probe, status.handle, &mut player)
                });
                self.check()?;
                match result {
                    Ok(()) => return Ok(Outcome::Finished),
                    // A platform may return directly instead of sending NetworkError.
                    // Stopping the player must not erase evidence of playback.
                    Err(Failure::Transport(error)) if player.presented => {
                        return Err(Failure::Interrupted(error));
                    }
                    Err(Failure::Transport(error)) => reason = Some(error),
                    Err(error) => return Err(error),
                }
            }
        }
        self.check()?;
        Ok(Outcome::Fallback {
            device: device.handle,
            reason,
        })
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
    // Keep off-link VPN addresses, but prefer this subnet and the last working path.
    let local = device.local.as_str();
    let remote = device.remote.as_deref().unwrap_or_default();
    let previous = match device.previous {
        Some(Route::Lan | Route::Ip) => local,
        Some(Route::Public) => remote,
        None => "",
    };
    let mut cached = [local, remote].map(|address| {
        let nearby = address.parse().is_ok_and(&on_link);
        let last = previous == address;
        let priority = (!nearby, !last, address == local);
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
pub struct AttemptId(u64, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    WaitingForFrame,
    Playing,
    Stopping,
}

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
    phase: Phase,
    presented: bool,
    error: Option<Failure>,
}

impl Playback<'_> {
    pub fn id(&self) -> AttemptId {
        self.id
    }

    fn active(&self, id: AttemptId) -> bool {
        id == self.id
            && self.request.check().is_ok()
            && self.request.attempt.load(Ordering::Acquire) == id.1
    }

    /// Only a transition to Playing commits the route. Drain errors until
    /// process exit: explicit user exit wins over errors, decoder over network.
    pub fn event(&mut self, id: AttemptId, event: Event) -> Option<Phase> {
        if !self.active(id) {
            return None;
        }
        match event {
            Event::Connected if self.phase == Phase::Starting => {
                self.phase = Phase::WaitingForFrame
            }
            Event::FirstFrame if matches!(self.phase, Phase::Starting | Phase::WaitingForFrame) => {
                self.presented = true;
                self.phase = Phase::Playing
            }
            Event::UserClosed => {
                self.error = None;
                self.phase = Phase::Stopping;
            }
            Event::PlayerError(reason) if self.phase != Phase::Stopping || self.error.is_some() => {
                self.error = Some(Failure::Player(reason));
                self.phase = Phase::Stopping;
            }
            Event::NetworkError(reason) if self.phase != Phase::Stopping => {
                self.error = Some(if self.presented {
                    Failure::Interrupted(reason)
                } else {
                    Failure::Transport(reason)
                });
                self.phase = Phase::Stopping;
            }
            _ => return None,
        }
        Some(self.phase)
    }

    pub fn stopped(&mut self, exit_error: Option<String>) -> Result<(), Failure> {
        if !self.active(self.id) {
            return Err(Failure::Cancelled);
        }
        if self.phase != Phase::Stopping {
            self.error = exit_error.map(Failure::Player);
        }
        self.phase = Phase::Stopping;
        self.error.take().map_or(Ok(()), Err)
    }
}
