//! JNI transport for the Flutter seat. No JNI references or platform handles
//! survive a call. Android passes absolute elapsedRealtime milliseconds.
use crate::lifecycle::{
    Fallback, Next, PlaybackRoute, Session, SessionAction as Action, SessionEvent as Input,
    SessionPhase,
};
use crate::session::{Event, Failure};
use crate::transport;
use crate::CLIENT;
use std::ffi::c_void;
use std::time::Duration;

// Keep in sync with FlashLinkSession.java. Positive prepare results are attempt
// generations. Positive network and release results are absolute deadlines.
const IGNORED: i64 = 0;
const ACCEPTED: i64 = -1;
const EXPIRED: i64 = -2;
const STOP: i64 = -3;
const TRY_BRIDGE: i64 = -4;
const TRY_RELAY: i64 = -5;

fn with_session<T>(request: i64, attempt: i64, invalid: T, f: impl FnOnce(&mut Session) -> T) -> T {
    let Ok(mut client) = CLIENT.lock() else {
        return invalid;
    };
    let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
        return invalid;
    };
    if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
        return invalid;
    }
    f(&mut seat.session)
}

fn timed(
    request: i64,
    attempt: i64,
    now: i64,
    f: impl FnOnce(&mut Session, Duration) -> i64,
) -> i64 {
    let Ok(millis) = u64::try_from(now) else {
        return IGNORED;
    };
    with_session(request, attempt, IGNORED, |s| {
        f(s, Duration::from_millis(millis))
    })
}

fn millis(at: Duration) -> i64 {
    i64::try_from(at.as_millis()).unwrap_or(i64::MAX)
}

fn switch(path: Fallback) -> i64 {
    match path {
        Fallback::Address => STOP, // Android probes its address list during preparation.
        Fallback::Bridge => TRY_BRIDGE,
        Fallback::Relay => TRY_RELAY,
    }
}

/// Called only after Java has dropped the channel. A stop hint from Game
/// cannot start the next player or arm a timer on its own.
fn released(s: &mut Session, now: Duration, immediate: bool) -> i64 {
    match s.handle(s.id(), Input::Released { immediate }, now) {
        Action::Switch(path) => switch(path),
        Action::ScheduleRetry { deadline, .. } => millis(deadline),
        Action::Finished(Err(Failure::RecoveryExpired)) => EXPIRED,
        Action::Finished(_) => STOP,
        _ => IGNORED,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_prepare(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    previous: i64,
    mode: i32,
    now: i64,
) -> i64 {
    timed(request, previous, now, |s, now| {
        let event = match mode {
            1 => Input::Connect,
            2 => Input::Retry,
            3 => Input::RetryDue,
            4 => Input::Reprepare,
            _ => return IGNORED,
        };
        match s.handle(s.id(), event, now) {
            Action::Prepare(id) => i64::try_from(id.generation()).unwrap_or(IGNORED),
            Action::Finished(Err(Failure::RecoveryExpired)) | Action::CloseChannel => EXPIRED,
            _ => IGNORED,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_authorizing(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    with_session(request, attempt, false, |s| {
        s.handle(s.id(), Input::Authorize, Duration::ZERO) == Action::RequestAuthorization
    }) as u8
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_open(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    route: i32,
    now: i64,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        let route = match route {
            1 => PlaybackRoute::Direct,
            2 => PlaybackRoute::Public,
            3 => PlaybackRoute::Bridge,
            _ => return IGNORED,
        };
        match s.handle(s.id(), Input::Ready(route), now) {
            Action::StartPlayer => ACCEPTED,
            Action::CloseChannel => EXPIRED,
            _ => IGNORED,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_setupFailed(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
    network: u8,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        let error = if network != 0 {
            Failure::Transport(String::new())
        } else {
            Failure::Setup(String::new())
        };
        let failed = Input::PreparationFailed {
            error,
            alternative: None,
        };
        if s.handle(s.id(), failed, now) != Action::CloseChannel {
            return IGNORED;
        }
        released(s, now, false)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_cancel(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
) {
    timed(request, attempt, now, |s, now| {
        // The preparation owner has closed its resources. Game owns an
        // admitted player and acknowledges teardown separately via finished.
        match s.phase() {
            SessionPhase::Preparing
            | SessionPhase::Authorizing
            | SessionPhase::Backoff
            | SessionPhase::Switching(_) => {
                let _ = s.handle(s.id(), Input::Cancel, now);
            }
            SessionPhase::Releasing => {}
            _ => return IGNORED,
        }
        if s.phase() == SessionPhase::Releasing {
            return released(s, now, false);
        }
        STOP
    });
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
    timed(request, attempt, now, |s, now| {
        if kind == 6 && matches!(s.phase(), SessionPhase::Player(_)) {
            return match s.handle(s.id(), Input::Expire, now) {
                Action::StopPlayer => EXPIRED,
                _ => IGNORED,
            };
        }
        let event = match kind {
            1 => Event::Connected,
            2 => Event::FirstFrame,
            3 => Event::NetworkError(String::new()),
            4 => Event::PlayerError(String::new()),
            5 => Event::UserClosed,
            _ => return IGNORED,
        };
        let input = Input::Player {
            event,
            alternative: (relay != 0).then_some(Fallback::Relay),
        };
        match s.handle(s.id(), input, now) {
            Action::Ignored => IGNORED,
            Action::StopPlayer if s.result() == Err(Failure::RecoveryExpired) => EXPIRED,
            Action::StopPlayer if kind == 3 => match s.next() {
                Next::Stop => STOP,
                Next::Switch(path) => switch(path),
                Next::Recover(end) if now < end => millis(end),
                Next::Recover(_) => EXPIRED,
            },
            _ => ACCEPTED,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_active(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    with_session(request, attempt, false, |s| {
        matches!(s.phase(), SessionPhase::Player(_))
    }) as u8
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_finished(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
    resume: u8,
    immediate: u8,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        if !matches!(s.phase(), SessionPhase::Player(_)) {
            return IGNORED;
        }
        if resume == 0 && s.next() != Next::Stop {
            let _ = s.handle(s.id(), Input::Cancel, now);
        }
        if s.handle(s.id(), Input::Stopped(None), now) != Action::CloseChannel {
            return IGNORED;
        }
        released(s, now, immediate != 0)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_deadline(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> i64 {
    with_session(request, attempt, 0, |s| s.deadline().map_or(0, millis))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_retryIn(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
) -> i64 {
    with_session(request, attempt, -1, |s| {
        let Ok(now) = u64::try_from(now) else {
            return -1;
        };
        let now = Duration::from_millis(now);
        match (s.retry_at(), s.deadline()) {
            (Some(at), Some(end)) if now < end => millis(at.saturating_sub(now)),
            _ => -1,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_retryCount(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> i32 {
    with_session(request, attempt, 0, |s| {
        i32::try_from(s.retry_count()).unwrap_or(i32::MAX)
    })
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
