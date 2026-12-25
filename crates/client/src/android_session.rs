//! JNI transport for the Flutter seat. No JNI references or platform handles
//! survive a call. Android passes absolute elapsedRealtime milliseconds.
use crate::discovery::{parse_response, Scan};
use crate::lifecycle::{
    Fallback, Next, PlaybackRoute, Session, SessionAction as Action, SessionEvent as Input,
    SessionPhase,
};
use crate::pairing::{self, BridgeProbe, OneTimeCode, Retry, Target};
use crate::session::{desktop, Desktop, Event, Failure, Phase, Route};
use crate::transport::{Carrier, Link, Path};
use crate::transport;
use crate::CLIENT;
use jni::objects::{JByteArray, JClass, JIntArray, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong, jobject, jstring};
use jni::JNIEnv;
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct PairingState {
    code: Option<OneTimeCode>,
    retry: Option<Retry>,
    committed_name: Option<String>,
}

impl PairingState {
    fn needs_pair_code(&self) -> bool {
        matches!(self.retry, Some(Retry::EnterNewCode))
    }

    fn committed_id(&self) -> Option<&str> {
        match &self.retry {
            Some(Retry::Connect(Target::Paired { id })) => Some(id.as_str()),
            _ => None,
        }
    }
}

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
    let Ok(millis) = u64::try_from(now) else {
        return IGNORED;
    };
    let Ok(mut client) = CLIENT.lock() else {
        return IGNORED;
    };
    let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
        return IGNORED;
    };
    if u64::try_from(previous) != Ok(seat.session.id().generation()) {
        return IGNORED;
    }
    if mode == 2 && seat.pairing.needs_pair_code() {
        return IGNORED;
    }
    let event = match mode {
        1 => Input::Connect,
        2 => Input::Retry,
        3 => Input::RetryDue,
        4 => Input::Reprepare,
        _ => return IGNORED,
    };
    match seat
        .session
        .handle(seat.session.id(), event, Duration::from_millis(millis))
    {
        Action::Prepare(id) => i64::try_from(id.generation()).unwrap_or(IGNORED),
        Action::Finished(Err(Failure::RecoveryExpired)) | Action::CloseChannel => EXPIRED,
        _ => IGNORED,
    }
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
pub extern "system" fn Java_com_limelight_FlashLinkSession_openLink(
    mut env: JNIEnv,
    _: JClass,
    request: i64,
    attempt: i64,
    route: i32,
    now: i64,
    selected: JString,
) -> i64 {
    // Never infer a negotiated path from a display label or from retry policy.
    let Ok(selected) = env.get_string(&selected) else {
        return IGNORED;
    };
    let selected: String = selected.into();
    let (route, path, carrier) = match (route, selected.as_str()) {
        (1, "lan") => (PlaybackRoute::Direct, Path::Address(Route::Lan), Carrier::Native),
        (2, "public") => (PlaybackRoute::Public, Path::Address(Route::Public), Carrier::Native),
        (2, "ip") => (PlaybackRoute::Public, Path::Address(Route::Ip), Carrier::Native),
        (3, "relay") => (PlaybackRoute::Bridge, Path::Relay, Carrier::BridgeV1),
        (3, "direct") => (PlaybackRoute::Bridge, Path::IceDirect, Carrier::BridgeV1),
        (3, "ipv4") => (PlaybackRoute::Bridge, Path::Ipv4, Carrier::BridgeV1),
        (3, "ipv6") => (PlaybackRoute::Bridge, Path::Ipv6, Carrier::BridgeV1),
        (3, "direct_udp") => (PlaybackRoute::Bridge, Path::DirectUdp, Carrier::QuicV2),
        (3, "ice_direct") => (PlaybackRoute::Bridge, Path::IceDirect, Carrier::QuicV2),
        (3, "personal_turn") => (PlaybackRoute::Bridge, Path::Relay, Carrier::QuicV2),
        _ => return IGNORED,
    };
    timed(request, attempt, now, |s, now| {
        match s.open(s.id(), route, Link { path, carrier }, now) {
            Action::StartPlayer => ACCEPTED,
            Action::CloseChannel => EXPIRED,
            _ => IGNORED,
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_preparationFailed(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
    kind: i32,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        let error = match kind {
            1 => Failure::Setup(String::new()),
            2 => Failure::Transport(String::new()),
            3 => Failure::Identity,
            4 => Failure::Revoked,
            5 if s.phase() == SessionPhase::Authorizing => Failure::PairingTimeout,
            _ => return IGNORED,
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
        // A late child timer cannot expire its parent's backoff after teardown.
        if (kind == 6 && matches!(s.phase(), SessionPhase::Player(_)))
            || (kind == 7 && matches!(s.phase(), SessionPhase::Backoff | SessionPhase::Preparing))
        {
            return match s.handle(s.id(), Input::Expire, now) {
                Action::StopPlayer | Action::CloseChannel
                | Action::Finished(Err(Failure::RecoveryExpired)) => EXPIRED,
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

// Copy once while holding the seat lock. Never call the JVM under that lock.
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_snapshot(
    mut env: JNIEnv,
    _: JClass,
    request: i64,
    attempt: i64,
) -> jni::sys::jobject {
    let Some((view, needs_code)) = (|| {
        let Ok(client) = CLIENT.lock() else {
            return None;
        };
        let seat = client.active.as_ref().filter(|seat| seat.id == request)?;
        if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
            return None;
        }
        let view = seat.session.snapshot();
        let needs_code = view.can_retry() && seat.pairing.needs_pair_code();
        Some((view, needs_code))
    })() else {
        return std::ptr::null_mut();
    };
    let phase = match view.phase {
        SessionPhase::Idle => "idle",
        SessionPhase::Preparing => "preparing",
        SessionPhase::Authorizing => "authorizing",
        SessionPhase::Player(Phase::Starting) => "starting",
        SessionPhase::Player(Phase::WaitingForFrame) => "waiting_for_frame",
        SessionPhase::Player(Phase::Playing) => "playing",
        SessionPhase::Player(Phase::Stopping) => "stopping",
        SessionPhase::Releasing => "releasing",
        SessionPhase::Switching(_) => "switching",
        SessionPhase::Backoff => "backoff",
        SessionPhase::Finished => "finished",
    };
    let (path, carrier) = view.link.map_or(("", ""), |link| {
        (link.path.name(), link.carrier.name())
    });
    use crate::lifecycle::FailureKind;
    let failure = match view.failure {
        None => "",
        Some(FailureKind::Cancelled) => "cancelled",
        Some(FailureKind::Expired) => "expired",
        Some(FailureKind::PairingTimeout) => "pairing_timeout",
        Some(FailureKind::Player) => "player",
        Some(FailureKind::Network) => "network",
        Some(FailureKind::Revoked) => "revoked",
        Some(FailureKind::Identity) => "identity",
        Some(_) => "setup",
    };
    let can_retry = view.can_retry() && !needs_code;
    let result = (|| -> jni::errors::Result<_> {
        let phase = env.new_string(phase)?;
        let path = env.new_string(path)?;
        let carrier = env.new_string(carrier)?;
        let failure = env.new_string(failure)?;
        env.new_object(
            "com/limelight/FlashLinkSession$Snapshot",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JIJZZZ)V",
            &[
                JValue::Object(&phase),
                JValue::Object(&path),
                JValue::Object(&carrier),
                JValue::Object(&failure),
                JValue::Long(view.deadline.map_or(0, millis)),
                JValue::Int(i32::try_from(view.retry_count).unwrap_or(i32::MAX)),
                JValue::Long(view.retry_at.map_or(-1, millis)),
                JValue::Bool(can_retry.into()),
                JValue::Bool(view.can_cancel().into()),
                JValue::Bool(needs_code.into()),
            ],
        )
    })();
    result.map_or(std::ptr::null_mut(), |snapshot| snapshot.into_raw())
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

const MAX_DISCOVERY_PACKET: usize = 512;
const MAX_CERT_DER: usize = 65_536;
const MAX_APP_LIST: usize = 4_096;
const DESKTOP_MISSING: i32 = 0;
const DESKTOP_LAUNCH: i32 = 1;
const DESKTOP_RESUME: i32 = 2;
const DESKTOP_BUSY: i32 = 3;

fn read_der(env: &JNIEnv, der: &JByteArray) -> Option<Vec<u8>> {
    if der.is_null() {
        return None;
    }
    let len = usize::try_from(env.get_array_length(der).ok()?).ok()?;
    if len == 0 || len > MAX_CERT_DER {
        return None;
    }
    env.convert_byte_array(der).ok()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_parseDiscovery(
    mut env: JNIEnv,
    _: JClass,
    packet: JByteArray,
    length: jint,
    nonce: JString,
    source_ipv4: JByteArray,
    expected_id: JString,
) -> jobject {
    let result = (|| -> Option<jobject> {
        if packet.is_null() || nonce.is_null() || source_ipv4.is_null() {
            return None;
        }
        let len = usize::try_from(length).ok()?;
        let array_len = usize::try_from(env.get_array_length(&packet).ok()?).ok()?;
        if len == 0 || len > array_len || len >= MAX_DISCOVERY_PACKET {
            return None;
        }
        if env.get_array_length(&source_ipv4).ok()? != 4 {
            return None;
        }
        let mut raw = [0i8; MAX_DISCOVERY_PACKET];
        env.get_byte_array_region(&packet, 0, &mut raw[..len]).ok()?;
        let mut bytes = [0u8; MAX_DISCOVERY_PACKET];
        for (dst, src) in bytes[..len].iter_mut().zip(&raw[..len]) {
            *dst = *src as u8;
        }
        let mut ip_raw = [0i8; 4];
        env.get_byte_array_region(&source_ipv4, 0, &mut ip_raw).ok()?;
        let source = Ipv4Addr::new(
            ip_raw[0] as u8,
            ip_raw[1] as u8,
            ip_raw[2] as u8,
            ip_raw[3] as u8,
        );
        let nonce: String = env.get_string(&nonce).ok()?.into();
        let expected: Option<String> = if expected_id.is_null() {
            None
        } else {
            Some(env.get_string(&expected_id).ok()?.into())
        };
        let found = parse_response(&bytes[..len], &nonce, source)?;
        let scan = match expected.as_deref() {
            Some(id) => Scan::Paired(id),
            None => Scan::List(None),
        };
        let mut collector = scan.collector();
        collector.push(found);
        let host = collector.finish().into_iter().next()?;
        let id = env.new_string(&host.id).ok()?;
        let name = env.new_string(&host.name).ok()?;
        let endpoint = env.new_string(format!("{}:{}", host.address, host.port)).ok()?;
        let object = env
            .new_object(
                "com/limelight/FlashLinkSession$DiscoveredHost",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;I)V",
                &[
                    JValue::Object(&id),
                    JValue::Object(&name),
                    JValue::Object(&endpoint),
                    JValue::Int(i32::from(host.port)),
                ],
            )
            .ok()?;
        Some(object.into_raw())
    })();
    if result.is_none() {
        let _ = env.exception_clear();
    }
    result.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_certificateFingerprint(
    env: JNIEnv,
    _: JClass,
    der: JByteArray,
) -> jstring {
    let result = (|| -> Option<jstring> {
        let bytes = read_der(&env, &der)?;
        let digest = crate::pairing::fingerprint(&bytes);
        Some(env.new_string(digest).ok()?.into_raw())
    })();
    if result.is_none() {
        let _ = env.exception_clear();
    }
    result.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_verifyCertificate(
    mut env: JNIEnv,
    _: JClass,
    expected_id: JString,
    der: JByteArray,
) -> u8 {
    let ok = (|| -> Option<bool> {
        if expected_id.is_null() {
            return Some(false);
        }
        let expected: String = env.get_string(&expected_id).ok()?.into();
        let bytes = read_der(&env, &der)?;
        Some(crate::pairing::verify_certificate(&expected, &bytes).is_ok())
    })()
    .unwrap_or(false);
    let _ = env.exception_clear();
    u8::from(ok)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_confirmationCode(
    mut env: JNIEnv,
    _: JClass,
    host_id: JString,
    pin: JString,
) -> jstring {
    let result = (|| -> Option<jstring> {
        if host_id.is_null() || pin.is_null() {
            return None;
        }
        let host_id: String = env.get_string(&host_id).ok()?.into();
        let pin: String = env.get_string(&pin).ok()?.into();
        let code = crate::pairing::confirmation_code(&host_id, &pin)?;
        Some(env.new_string(code).ok()?.into_raw())
    })();
    if result.is_none() {
        let _ = env.exception_clear();
    }
    result.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_selectDesktop(
    mut env: JNIEnv,
    _: JClass,
    running: jint,
    app_ids: JIntArray,
    app_names: JObjectArray,
) -> jobject {
    let (state, app_id) = (|| -> Option<(i32, i32)> {
        if app_ids.is_null() || app_names.is_null() {
            return None;
        }
        let count = usize::try_from(env.get_array_length(&app_ids).ok()?).ok()?;
        let name_count = usize::try_from(env.get_array_length(&app_names).ok()?).ok()?;
        if count != name_count || count > MAX_APP_LIST {
            return None;
        }
        let mut ids = vec![0i32; count];
        if count > 0 {
            env.get_int_array_region(&app_ids, 0, &mut ids).ok()?;
        }
        let mut names = Vec::with_capacity(count);
        for index in 0..count {
            let name = env
                .with_local_frame::<_, String, jni::errors::Error>(4, |env| {
                    let item = env.get_object_array_element(&app_names, index as i32)?;
                    if item.is_null() {
                        return Ok(String::new());
                    }
                    let text = JString::from(item);
                    let value: String = env.get_string(&text)?.into();
                    Ok(value)
                })
                .ok()?;
            names.push(name);
        }
        let choice = desktop(
            running,
            ids.iter().copied().zip(names.iter().map(String::as_str)),
        );
        Some(match choice {
            Ok(Desktop::Launch(id)) => (DESKTOP_LAUNCH, id),
            Ok(Desktop::Resume(id)) => (DESKTOP_RESUME, id),
            Err(Failure::Busy) => (DESKTOP_BUSY, 0),
            Err(_) => (DESKTOP_MISSING, 0),
        })
    })()
    .unwrap_or((DESKTOP_MISSING, 0));
    let _ = env.exception_clear();
    env.new_object(
        "com/limelight/FlashLinkSession$DesktopChoice",
        "(II)V",
        &[JValue::Int(state), JValue::Int(app_id)],
    )
    .map_or(std::ptr::null_mut(), |choice| choice.into_raw())
}

const BRIDGE_FAILED: i32 = 0;
const BRIDGE_RESTORE: i32 = 1;
const BRIDGE_AUTHORIZE: i32 = 2;
const BRIDGE_IDENTITY_ERROR: i32 = 3;
const BRIDGE_REVOKED: i32 = 4;

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_normalizePairCode(
    mut env: JNIEnv,
    _: JClass,
    raw: JString,
) -> jstring {
    let result = (|| -> Option<jstring> {
        if raw.is_null() {
            return None;
        }
        let raw: String = env.get_string(&raw).ok()?.into();
        let code = pairing::normalize_code(&raw)?;
        Some(env.new_string(code).ok()?.into_raw())
    })();
    if result.is_none() {
        let _ = env.exception_clear();
    }
    result.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_stagePairCode(
    mut env: JNIEnv,
    _: JClass,
    request: i64,
    raw: JString,
) -> u8 {
    let ok = (|| -> Option<bool> {
        if raw.is_null() {
            return Some(false);
        }
        let raw: String = env.get_string(&raw).ok()?.into();
        let Some(code) = pairing::normalize_code(&raw) else {
            return Some(false);
        };
        let Ok(mut client) = CLIENT.lock() else {
            return Some(false);
        };
        let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
            return Some(false);
        };
        if seat.session.phase() != SessionPhase::Idle || seat.pairing.retry.is_some() {
            return Some(false);
        }
        seat.pairing.code = Some(OneTimeCode::new(code));
        seat.pairing.retry = Some(Retry::EnterNewCode);
        Some(true)
    })()
    .unwrap_or(false);
    let _ = env.exception_clear();
    u8::from(ok)
}

/// Consumes the staged one-time pair code exactly once for the active attempt.
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_redeemPairCode(
    env: JNIEnv,
    _: JClass,
    request: i64,
    attempt: i64,
) -> jstring {
    let code = (|| {
        let Ok(mut client) = CLIENT.lock() else {
            return None;
        };
        let seat = client.active.as_mut().filter(|seat| seat.id == request)?;
        if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
            return None;
        }
        if seat.session.phase() != SessionPhase::Preparing {
            return None;
        }
        seat.pairing.code.take()?.redeem(|value| Some(value.to_owned()))
    })();
    let Some(code) = code else {
        return std::ptr::null_mut();
    };
    let out = env.new_string(code).ok().map(|s| s.into_raw());
    if out.is_none() {
        let _ = env.exception_clear();
    }
    out.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_bridgeProbeDecision(
    mut env: JNIEnv,
    _: JClass,
    saved_uuid: JString,
    actual_uuid: JString,
    paired: u8,
    failure_kind: jint,
) -> jint {
    let decision = (|| -> Option<i32> {
        let saved: Option<String> = if saved_uuid.is_null() {
            None
        } else {
            let value: String = env.get_string(&saved_uuid).ok()?.into();
            (!value.is_empty()).then_some(value)
        };
        let actual: String = if actual_uuid.is_null() {
            String::new()
        } else {
            env.get_string(&actual_uuid).ok()?.into()
        };
        let status = match failure_kind {
            0 => Ok((actual.as_str(), paired != 0)),
            1 => Err(Failure::Setup(String::new())),
            2 => Err(Failure::Transport(String::new())),
            3 => Err(Failure::Identity),
            4 => Err(Failure::Revoked),
            _ => return Some(BRIDGE_FAILED),
        };
        Some(match pairing::decide_bridge_probe(saved.as_deref(), status) {
            Ok(BridgeProbe::Restore) => BRIDGE_RESTORE,
            Ok(BridgeProbe::Authorize) => BRIDGE_AUTHORIZE,
            Err(Failure::Identity) => BRIDGE_IDENTITY_ERROR,
            Err(Failure::Revoked) => BRIDGE_REVOKED,
            Err(_) => BRIDGE_FAILED,
        })
    })()
    .unwrap_or(BRIDGE_FAILED);
    let _ = env.exception_clear();
    decision
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_commitPairing(
    mut env: JNIEnv,
    _: JClass,
    request: i64,
    attempt: i64,
    host_id: JString,
    host_name: JString,
) -> u8 {
    let ok = (|| -> Option<bool> {
        if host_id.is_null() {
            return Some(false);
        }
        let id: String = env.get_string(&host_id).ok()?.into();
        if id.len() != 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Some(false);
        }
        let name: Option<String> = if host_name.is_null() {
            None
        } else {
            let value: String = env.get_string(&host_name).ok()?.into();
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        let Ok(mut client) = CLIENT.lock() else {
            return Some(false);
        };
        let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
            return Some(false);
        };
        if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
            return Some(false);
        }
        seat.pairing.code = None;
        seat.pairing.retry = Some(Retry::after_commit(id));
        seat.pairing.committed_name = name;
        Some(true)
    })()
    .unwrap_or(false);
    let _ = env.exception_clear();
    u8::from(ok)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_committedHostId(
    env: JNIEnv,
    _: JClass,
    request: i64,
) -> jstring {
    let id = CLIENT.lock().ok().and_then(|client| {
        client
            .active
            .as_ref()
            .filter(|seat| seat.id == request)
            .and_then(|seat| seat.pairing.committed_id().map(str::to_owned))
    });
    let Some(id) = id else {
        return std::ptr::null_mut();
    };
    let out = env.new_string(id).ok().map(|s| s.into_raw());
    if out.is_none() {
        let _ = env.exception_clear();
    }
    out.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_committedHostName(
    env: JNIEnv,
    _: JClass,
    request: i64,
) -> jstring {
    let name = CLIENT.lock().ok().and_then(|client| {
        client
            .active
            .as_ref()
            .filter(|seat| seat.id == request)
            .and_then(|seat| seat.pairing.committed_name.clone())
    });
    let Some(name) = name else {
        return std::ptr::null_mut();
    };
    let out = env.new_string(name).ok().map(|s| s.into_raw());
    if out.is_none() {
        let _ = env.exception_clear();
    }
    out.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_registrationRetryDelay(
    _: *mut c_void,
    _: *mut c_void,
    just_paired: u8,
    http_status: jint,
    elapsed_ms: jlong,
) -> jlong {
    let Ok(elapsed) = u64::try_from(elapsed_ms) else {
        return -1;
    };
    let status = u16::try_from(http_status).ok();
    match pairing::registration_retry_delay(
        just_paired != 0,
        status,
        Duration::from_millis(elapsed),
    ) {
        Some(delay) => i64::try_from(delay.as_millis()).unwrap_or(-1),
        None => -1,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_addressPriority(
    _: *mut c_void,
    _: *mut c_void,
    local: u8,
    recent: u8,
    manual: u8,
    private: u8,
) -> i32 {
    crate::session::address_priority(local != 0, recent != 0, manual != 0, private != 0).into()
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
