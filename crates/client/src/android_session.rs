//! JNI adapter for the existing Flutter seat. No JNI references or player
//! resources survive a call. All times are Android elapsedRealtime millis.
use crate::session::{Event, Failure, Phase, PlaybackState};
use crate::transport::{self, Retry, DIRECT, TUNNEL};
use crate::CLIENT;
use std::ffi::c_void;
use std::time::Duration;

// Keep in sync with FlashLinkSession.java. Positive event results are absolute
// recovery deadlines. Non-positive results cannot be mistaken for a retry.
const IGNORED: i64 = 0;
const ACCEPTED: i64 = -1;
const EXPIRED: i64 = -2;
const STOP: i64 = -3;
const TRY_BRIDGE: i64 = -4;
const TRY_RELAY: i64 = -5;

const ADDRESS: i32 = 1;
const PUBLIC: i32 = 2;
const BRIDGE: i32 = 3;

#[derive(Default)]
pub(super) struct Players {
    generation: i64,
    active: Option<Player>,
}

struct Player {
    route: i32,
    deadline: Option<Duration>,
    state: PlaybackState<Duration>,
}

impl Player {
    fn event(&mut self, kind: i32, now: Duration, relay: bool) -> i64 {
        let event = match kind {
            1 => Event::Connected,
            2 => Event::FirstFrame,
            3 => Event::NetworkError(String::new()),
            4 => Event::PlayerError(String::new()),
            5 => Event::UserClosed,
            _ => return IGNORED,
        };
        if !matches!(event, Event::UserClosed | Event::PlayerError(_)) {
            if self.state.stopping() {
                return IGNORED;
            }
            if self.state.started.is_none() && self.deadline.is_some_and(|end| now >= end) {
                self.state.event(Event::UserClosed, now);
                return EXPIRED;
            }
        }
        let network = matches!(event, Event::NetworkError(_));
        match self.state.event(event, now) {
            None => return IGNORED,
            Some(Phase::Stopping) if network => {}
            Some(_) => return ACCEPTED,
        }

        let Some(error) = &self.state.error else {
            return STOP;
        };
        match transport::retry(
            error,
            self.state.started.is_some(),
            self.deadline.is_some(),
            self.route == PUBLIC || relay,
        ) {
            Retry::Stop => return STOP,
            Retry::Fallback => return if relay { TRY_RELAY } else { TRY_BRIDGE },
            Retry::Recover => {}
        }
        let played = self
            .state
            .started
            .map_or(Duration::ZERO, |start| now.saturating_sub(start));
        let window = if self.route == BRIDGE { TUNNEL } else { DIRECT };
        let deadline = self
            .deadline
            .filter(|_| !transport::renew_window(played))
            .unwrap_or(now + window);
        if deadline <= now {
            return EXPIRED;
        }
        i64::try_from(deadline.as_millis()).unwrap_or(STOP)
    }
}

fn with_players(request: i64, f: impl FnOnce(&mut Players) -> i64) -> i64 {
    let Ok(mut client) = CLIENT.lock() else {
        return IGNORED;
    };
    let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
        return IGNORED;
    };
    f(&mut seat.players)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_open(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    route: i32,
    now: i64,
    deadline: i64,
) -> i64 {
    with_players(request, |players| {
        if players.active.is_some()
            || !matches!(route, ADDRESS | PUBLIC | BRIDGE)
            || now < 0
            || deadline < 0
        {
            return IGNORED;
        }
        if deadline != 0 && now >= deadline {
            return EXPIRED;
        }
        let Some(id) = players.generation.checked_add(1) else {
            return IGNORED;
        };
        players.generation = id;
        players.active = Some(Player {
            route,
            deadline: (deadline > 0).then(|| Duration::from_millis(deadline as u64)),
            state: PlaybackState::default(),
        });
        id
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_event(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    kind: i32,
    now: i64,
    relay: u8,
) -> i64 {
    with_players(request, |players| {
        if players.generation != attempt || now < 0 {
            return IGNORED;
        }
        players.active.as_mut().map_or(IGNORED, |player| {
            player.event(kind, Duration::from_millis(now as u64), relay != 0)
        })
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_active(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    with_players(request, |players| {
        i64::from(players.generation == attempt && players.active.is_some())
    }) as u8
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_release(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    with_players(request, |players| {
        i64::from(players.generation == attempt && players.active.take().is_some())
    }) as u8
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_peerStatus(
    _: *mut c_void,
    _: *mut c_void,
    same_device: u8,
    paired: u8,
) -> i32 {
    match crate::pairing::verify_status(same_device != 0, paired != 0) {
        Ok(()) => 1,
        Err(Failure::Revoked) => 2,
        Err(_) => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_tryAddresses(
    _: *mut c_void,
    _: *mut c_void,
    bridge_only: u8,
    relay_only: u8,
) -> u8 {
    transport::try_addresses(bridge_only != 0, relay_only != 0) as u8
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_retryDelay(
    _: *mut c_void,
    _: *mut c_void,
    step: i32,
    remaining: i64,
    immediate: u8,
) -> i64 {
    if remaining <= 0 || step < 0 {
        return -1;
    }
    match transport::retry_delay(step as usize, Duration::from_millis(remaining as u64)) {
        None => -1,
        Some(_) if step == 0 && immediate != 0 => 0,
        Some(delay) => delay.as_millis() as i64,
    }
}

// Host JVM tests stand in for Dart, using the same ABI as NativeSessionCore.
#[cfg(all(debug_assertions, not(target_os = "android")))]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSessionTest_begin(
    _: *mut c_void,
    _: *mut c_void,
) -> i64 {
    let host = b"pc.local";
    unsafe { crate::fl_client_begin(host.as_ptr(), host.len()) }
}

#[cfg(all(debug_assertions, not(target_os = "android")))]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSessionTest_returned(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
) -> u8 {
    crate::fl_client_event(request, 2) as u8
}
