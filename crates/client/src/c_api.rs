//! Cross-platform C11 ABI and shared seat-scoped session transitions for Issue #146.
//!
//! Android JNI (`android_session.rs`) and native C/Swift callers (Apple / iOS / macOS)
//! drive the exact same `lifecycle::Session`, discovery parser, certificate checks,
//! desktop selection, routing policy, and one-time WAN pair code state machine here.
//! No credentials, pair codes, or raw platform error strings appear in snapshots.

use crate::discovery::{parse_response, FoundHost, Scan};
use crate::lifecycle::{
    FailureKind, Fallback, Next, PlaybackRoute, Session, SessionAction as Action,
    SessionEvent as Input, SessionPhase, SessionSnapshot,
};
use crate::pairing::{self, BridgeProbe, OneTimeCode, Retry, Target};
use crate::session::{desktop, Desktop, Event, Failure, Phase, Route};
use crate::transport::{self, Carrier, Link, Path};
use crate::CLIENT;
use std::net::Ipv4Addr;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct PairingState {
    code: Option<OneTimeCode>,
    retry: Option<Retry>,
    committed_name: Option<String>,
}

impl PairingState {
    pub(crate) fn needs_pair_code(&self) -> bool {
        matches!(self.retry, Some(Retry::EnterNewCode))
    }

    pub(crate) fn committed_id(&self) -> Option<&str> {
        match &self.retry {
            Some(Retry::Connect(Target::Paired { id })) => Some(id.as_str()),
            _ => None,
        }
    }
}

pub(crate) const IGNORED: i64 = 0;
pub(crate) const ACCEPTED: i64 = -1;
pub(crate) const EXPIRED: i64 = -2;
pub(crate) const STOP: i64 = -3;
pub(crate) const TRY_BRIDGE: i64 = -4;
pub(crate) const TRY_RELAY: i64 = -5;
pub(crate) const TRY_ADDRESS: i64 = -6;

pub(crate) const MAX_DISCOVERY_PACKET: usize = 512;
pub(crate) const MAX_CERT_DER: usize = 65_536;
pub(crate) const MAX_APP_LIST: usize = 4_096;
const MAX_TOKEN_LEN: usize = 128;
const MAX_NAME_LEN: usize = 1_024;
const MAX_PAIR_CODE_INPUT: usize = 64;

pub(crate) const PEER_IDENTITY_ERROR: i32 = 0;
pub(crate) const PEER_OK: i32 = 1;
pub(crate) const PEER_REVOKED: i32 = 2;

pub(crate) const DESKTOP_MISSING: i32 = 0;
pub(crate) const DESKTOP_LAUNCH: i32 = 1;
pub(crate) const DESKTOP_RESUME: i32 = 2;
pub(crate) const DESKTOP_BUSY: i32 = 3;

pub(crate) const BRIDGE_FAILED: i32 = 0;
pub(crate) const BRIDGE_RESTORE: i32 = 1;
pub(crate) const BRIDGE_AUTHORIZE: i32 = 2;
pub(crate) const BRIDGE_IDENTITY_ERROR: i32 = 3;
pub(crate) const BRIDGE_REVOKED: i32 = 4;

const FALLBACK_NONE: i32 = 0;
const FALLBACK_ADDRESS: i32 = 1;
const FALLBACK_BRIDGE: i32 = 2;
const FALLBACK_RELAY: i32 = 3;

const SESSION_PHASE_IDLE: i32 = 0;
const SESSION_PHASE_PREPARING: i32 = 1;
const SESSION_PHASE_AUTHORIZING: i32 = 2;
const SESSION_PHASE_STARTING: i32 = 3;
const SESSION_PHASE_WAITING_FOR_FRAME: i32 = 4;
const SESSION_PHASE_PLAYING: i32 = 5;
const SESSION_PHASE_STOPPING: i32 = 6;
const SESSION_PHASE_RELEASING: i32 = 7;
const SESSION_PHASE_SWITCHING: i32 = 8;
const SESSION_PHASE_BACKOFF: i32 = 9;
const SESSION_PHASE_FINISHED: i32 = 10;

const PATH_NONE: i32 = 0;
const PATH_LAN: i32 = 1;
const PATH_IP: i32 = 2;
const PATH_PUBLIC: i32 = 3;
const PATH_DIRECT_UDP: i32 = 4;
const PATH_ICE_DIRECT: i32 = 5;
const PATH_IPV4: i32 = 6;
const PATH_IPV6: i32 = 7;
const PATH_PERSONAL_TURN: i32 = 8;
const PATH_UNKNOWN: i32 = 9;

const CARRIER_NONE: i32 = 0;
const CARRIER_NATIVE: i32 = 1;
const CARRIER_BRIDGE_V1: i32 = 2;
const CARRIER_QUIC_V2: i32 = 3;

const FAILURE_NONE: i32 = 0;
const FAILURE_CANCELLED: i32 = 1;
const FAILURE_EXPIRED: i32 = 2;
const FAILURE_PAIRING_TIMEOUT: i32 = 3;
const FAILURE_IDENTITY: i32 = 4;
const FAILURE_REVOKED: i32 = 5;
const FAILURE_MISSING_PAIRING: i32 = 6;
const FAILURE_DESKTOP_MISSING: i32 = 7;
const FAILURE_BUSY: i32 = 8;
const FAILURE_SETUP: i32 = 9;
const FAILURE_PROTOCOL: i32 = 10;
const FAILURE_PLAYER: i32 = 11;
const FAILURE_NETWORK: i32 = 12;
const FAILURE_CHANNEL: i32 = 13;

#[repr(C)]
pub struct FlClientDiscoveredHost {
    pub port: u16,
    pub name_len: u16,
    pub address: [u8; 4],
    pub id: [u8; 65],
    pub name: [u8; 401],
    pub reserved: [u8; 2],
}

#[repr(C)]
pub struct FlClientAppEntry {
    pub id: i32,
    pub name: *const u8,
    pub name_len: usize,
}

#[repr(C)]
pub struct FlClientSessionSnapshot {
    pub session_id: u64,
    pub attempt_generation: u64,
    pub phase: i32,
    pub switching_to: i32,
    pub path: i32,
    pub carrier: i32,
    pub failure: i32,
    pub retry_count: i32,
    pub deadline_ms: i64,
    pub retry_at_ms: i64,
    pub can_retry: u8,
    pub can_cancel: u8,
    pub needs_pair_code: u8,
    pub reserved: [u8; 5],
}

pub(crate) fn millis(at: Duration) -> i64 {
    i64::try_from(at.as_millis()).unwrap_or(i64::MAX)
}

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
    let Ok(ms) = u64::try_from(now) else {
        return IGNORED;
    };
    with_session(request, attempt, IGNORED, |s| {
        f(s, Duration::from_millis(ms))
    })
}

fn switch_code(path: Fallback, allow_address: bool) -> i64 {
    match path {
        Fallback::Address if allow_address => TRY_ADDRESS,
        Fallback::Address => STOP,
        Fallback::Bridge => TRY_BRIDGE,
        Fallback::Relay => TRY_RELAY,
    }
}

fn fallback_from_code(code: i32) -> Option<Option<Fallback>> {
    match code {
        FALLBACK_NONE => Some(None),
        FALLBACK_ADDRESS => Some(Some(Fallback::Address)),
        FALLBACK_BRIDGE => Some(Some(Fallback::Bridge)),
        FALLBACK_RELAY => Some(Some(Fallback::Relay)),
        _ => None,
    }
}

fn fallback_to_code(fallback: Fallback) -> i32 {
    match fallback {
        Fallback::Address => FALLBACK_ADDRESS,
        Fallback::Bridge => FALLBACK_BRIDGE,
        Fallback::Relay => FALLBACK_RELAY,
    }
}

fn released(s: &mut Session, now: Duration, immediate: bool, allow_address: bool) -> i64 {
    match s.handle(s.id(), Input::Released { immediate }, now) {
        Action::Switch(path) => switch_code(path, allow_address),
        Action::ScheduleRetry { deadline, .. } => millis(deadline),
        Action::Finished(Err(Failure::RecoveryExpired)) => EXPIRED,
        Action::Finished(_) => STOP,
        _ => IGNORED,
    }
}

pub(crate) fn session_prepare(request: i64, previous: i64, mode: i32, now: i64) -> i64 {
    let Ok(ms) = u64::try_from(now) else {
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
        .handle(seat.session.id(), event, Duration::from_millis(ms))
    {
        Action::Prepare(id) => i64::try_from(id.generation()).unwrap_or(IGNORED),
        Action::Finished(Err(Failure::RecoveryExpired)) | Action::CloseChannel => EXPIRED,
        _ => IGNORED,
    }
}

pub(crate) fn session_authorizing(request: i64, attempt: i64) -> bool {
    with_session(request, attempt, false, |s| {
        s.handle(s.id(), Input::Authorize, Duration::ZERO) == Action::RequestAuthorization
    })
}

pub(crate) fn session_open_link(
    request: i64,
    attempt: i64,
    route: i32,
    now: i64,
    selected: &str,
) -> i64 {
    // Never infer a negotiated path from a display label or from retry policy.
    let (route, path, carrier) = match (route, selected) {
        (1, "lan") => (
            PlaybackRoute::Direct,
            Path::Address(Route::Lan),
            Carrier::Native,
        ),
        (2, "public") => (
            PlaybackRoute::Public,
            Path::Address(Route::Public),
            Carrier::Native,
        ),
        (2, "ip") => (
            PlaybackRoute::Public,
            Path::Address(Route::Ip),
            Carrier::Native,
        ),
        (3, "relay") => (PlaybackRoute::Bridge, Path::Relay, Carrier::BridgeV1),
        (3, "direct") => (PlaybackRoute::Bridge, Path::IceDirect, Carrier::BridgeV1),
        (3, "ipv4") => (PlaybackRoute::Bridge, Path::Ipv4, Carrier::BridgeV1),
        (3, "ipv6") => (PlaybackRoute::Bridge, Path::Ipv6, Carrier::BridgeV1),
        (3, "direct_udp") => (PlaybackRoute::Bridge, Path::DirectUdp, Carrier::QuicV2),
        (3, "ice_direct") => (PlaybackRoute::Bridge, Path::IceDirect, Carrier::QuicV2),
        (3, "personal_turn") => (PlaybackRoute::Bridge, Path::Relay, Carrier::QuicV2),
        (4, "lan") => (
            PlaybackRoute::Once,
            Path::Address(Route::Lan),
            Carrier::Native,
        ),
        (4, "ip") => (
            PlaybackRoute::Once,
            Path::Address(Route::Ip),
            Carrier::Native,
        ),
        (4, "public") => (
            PlaybackRoute::Once,
            Path::Address(Route::Public),
            Carrier::Native,
        ),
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

pub(crate) fn session_preparation_failed(
    request: i64,
    attempt: i64,
    now: i64,
    kind: i32,
    alternative: i32,
    allow_address: bool,
) -> i64 {
    let Some(alternative) = fallback_from_code(alternative) else {
        return IGNORED;
    };
    timed(request, attempt, now, |s, now| {
        let error = match kind {
            1 => Failure::Setup(String::new()),
            2 => Failure::Transport(String::new()),
            3 => Failure::Identity,
            4 => Failure::Revoked,
            5 if s.phase() == SessionPhase::Authorizing => Failure::PairingTimeout,
            _ => return IGNORED,
        };
        let failed = Input::PreparationFailed { error, alternative };
        if s.handle(s.id(), failed, now) != Action::CloseChannel {
            return IGNORED;
        }
        released(s, now, false, allow_address)
    })
}

pub(crate) fn session_cancel(request: i64, attempt: i64, now: i64) -> i64 {
    timed(request, attempt, now, |s, now| {
        // The preparation owner has closed its resources. An admitted player
        // acknowledges teardown separately via finished.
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
            return released(s, now, false, false);
        }
        STOP
    })
}

pub(crate) fn session_event(
    request: i64,
    attempt: i64,
    kind: i32,
    now: i64,
    relay: bool,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        // A late child timer cannot expire its parent's backoff after teardown.
        if (kind == 6 && matches!(s.phase(), SessionPhase::Player(_)))
            || (kind == 7 && matches!(s.phase(), SessionPhase::Backoff | SessionPhase::Preparing))
        {
            return match s.handle(s.id(), Input::Expire, now) {
                Action::StopPlayer
                | Action::CloseChannel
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
            alternative: relay.then_some(Fallback::Relay),
        };
        match s.handle(s.id(), input, now) {
            Action::Ignored => IGNORED,
            Action::StopPlayer if s.result() == Err(Failure::RecoveryExpired) => EXPIRED,
            Action::StopPlayer if kind == 3 => match s.next() {
                Next::Stop => STOP,
                Next::Switch(path) => switch_code(path, false),
                Next::Recover(end) if now < end => millis(end),
                Next::Recover(_) => EXPIRED,
            },
            _ => ACCEPTED,
        }
    })
}

pub(crate) fn session_active(request: i64, attempt: i64) -> bool {
    with_session(request, attempt, false, |s| {
        matches!(s.phase(), SessionPhase::Player(_))
    })
}

pub(crate) fn session_finished(
    request: i64,
    attempt: i64,
    now: i64,
    resume: bool,
    immediate: bool,
    allow_address: bool,
) -> i64 {
    timed(request, attempt, now, |s, now| {
        if !matches!(s.phase(), SessionPhase::Player(_)) {
            return IGNORED;
        }
        if !resume && s.next() != Next::Stop {
            let _ = s.handle(s.id(), Input::Cancel, now);
        }
        if s.handle(s.id(), Input::Stopped(None), now) != Action::CloseChannel {
            return IGNORED;
        }
        released(s, now, immediate, allow_address)
    })
}

pub(crate) fn session_snapshot_raw(
    request: i64,
    attempt: i64,
) -> Option<(SessionSnapshot, bool)> {
    let client = CLIENT.lock().ok()?;
    let seat = client.active.as_ref().filter(|seat| seat.id == request)?;
    if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
        return None;
    }
    let view = seat.session.snapshot();
    let needs_code = view.can_retry() && seat.pairing.needs_pair_code();
    Some((view, needs_code))
}

pub(crate) fn session_stage_pair_code(request: i64, raw: &str) -> bool {
    let Some(code) = pairing::normalize_code(raw) else {
        return false;
    };
    let Ok(mut client) = CLIENT.lock() else {
        return false;
    };
    let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
        return false;
    };
    if seat.session.phase() != SessionPhase::Idle || seat.pairing.retry.is_some() {
        return false;
    }
    seat.pairing.code = Some(OneTimeCode::new(code));
    seat.pairing.retry = Some(Retry::EnterNewCode);
    true
}

pub(crate) fn session_redeem_pair_code(request: i64, attempt: i64) -> Option<String> {
    let mut client = CLIENT.lock().ok()?;
    let seat = client.active.as_mut().filter(|seat| seat.id == request)?;
    if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
        return None;
    }
    if seat.session.phase() != SessionPhase::Preparing {
        return None;
    }
    seat.pairing
        .code
        .take()?
        .redeem(|value| Some(value.to_owned()))
}

pub(crate) fn session_commit_pairing(
    request: i64,
    attempt: i64,
    host_id: &str,
    host_name: Option<&str>,
) -> bool {
    if host_id.len() != 64
        || !host_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    let name = host_name.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    });
    let Ok(mut client) = CLIENT.lock() else {
        return false;
    };
    let Some(seat) = client.active.as_mut().filter(|seat| seat.id == request) else {
        return false;
    };
    if u64::try_from(attempt) != Ok(seat.session.id().generation()) {
        return false;
    }
    seat.pairing.code = None;
    seat.pairing.retry = Some(Retry::after_commit(host_id.to_owned()));
    seat.pairing.committed_name = name;
    true
}

pub(crate) fn session_committed_host_id(request: i64) -> Option<String> {
    let client = CLIENT.lock().ok()?;
    client
        .active
        .as_ref()
        .filter(|seat| seat.id == request)
        .and_then(|seat| seat.pairing.committed_id().map(str::to_owned))
}

pub(crate) fn session_committed_host_name(request: i64) -> Option<String> {
    let client = CLIENT.lock().ok()?;
    client
        .active
        .as_ref()
        .filter(|seat| seat.id == request)
        .and_then(|seat| seat.pairing.committed_name.clone())
}

pub(crate) fn parse_discovery_host(
    packet: &[u8],
    nonce: &str,
    source: Ipv4Addr,
    expected_id: Option<&str>,
) -> Option<FoundHost> {
    if packet.is_empty() || packet.len() >= MAX_DISCOVERY_PACKET {
        return None;
    }
    let found = parse_response(packet, nonce, source)?;
    let scan = match expected_id {
        Some(id) => Scan::Paired(id),
        None => Scan::List(None),
    };
    let mut collector = scan.collector();
    collector.push(found);
    collector.finish().into_iter().next()
}

pub(crate) fn peer_status_code(same_device: bool, paired: bool) -> i32 {
    match pairing::verify_status(same_device, paired) {
        Ok(()) => PEER_OK,
        Err(Failure::Revoked) => PEER_REVOKED,
        Err(_) => PEER_IDENTITY_ERROR,
    }
}

pub(crate) fn bridge_probe_decision_code(
    saved_uuid: Option<&str>,
    actual_uuid: &str,
    paired: bool,
    failure_kind: i32,
) -> i32 {
    let status = match failure_kind {
        0 => Ok((actual_uuid, paired)),
        1 => Err(Failure::Setup(String::new())),
        2 => Err(Failure::Transport(String::new())),
        3 => Err(Failure::Identity),
        4 => Err(Failure::Revoked),
        _ => return BRIDGE_FAILED,
    };
    match pairing::decide_bridge_probe(saved_uuid, status) {
        Ok(BridgeProbe::Restore) => BRIDGE_RESTORE,
        Ok(BridgeProbe::Authorize) => BRIDGE_AUTHORIZE,
        Err(Failure::Identity) => BRIDGE_IDENTITY_ERROR,
        Err(Failure::Revoked) => BRIDGE_REVOKED,
        Err(_) => BRIDGE_FAILED,
    }
}

pub(crate) fn registration_retry_delay_ms(
    just_paired: bool,
    http_status: i32,
    elapsed_ms: i64,
) -> i64 {
    let Ok(elapsed) = u64::try_from(elapsed_ms) else {
        return -1;
    };
    let status = u16::try_from(http_status).ok();
    match pairing::registration_retry_delay(just_paired, status, Duration::from_millis(elapsed)) {
        Some(delay) => i64::try_from(delay.as_millis()).unwrap_or(-1),
        None => -1,
    }
}

pub(crate) fn retry_delay_ms(step: i32, remaining: i64, immediate: bool) -> i64 {
    if remaining <= 0 || step < 0 {
        return -1;
    }
    match transport::retry_delay(step as usize, Duration::from_millis(remaining as u64)) {
        None => -1,
        Some(_) if step == 0 && immediate => 0,
        Some(delay) => delay.as_millis() as i64,
    }
}

// ---- Pointer & buffer helpers for C ABI ----

unsafe fn read_bytes<'a>(ptr: *const u8, len: usize, max: usize) -> Option<&'a [u8]> {
    if len > max || (len > 0 && ptr.is_null()) {
        return None;
    }
    if len == 0 {
        return Some(&[]);
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

unsafe fn read_str<'a>(ptr: *const u8, len: usize, max: usize) -> Option<&'a str> {
    let bytes = unsafe { read_bytes(ptr, len, max) }?;
    std::str::from_utf8(bytes).ok()
}

unsafe fn write_bytes(src: &[u8], out: *mut u8, capacity: usize) -> i32 {
    if out.is_null() || src.len() > capacity {
        return 0;
    }
    let Ok(written) = i32::try_from(src.len()) else {
        return 0;
    };
    if !src.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), out, src.len()) };
    }
    written
}

// ---- Exported C11 ABI ----

#[no_mangle]
pub extern "C" fn fl_client_session_abi_version() -> u32 {
    1
}

/// # Safety
/// Pointer arguments must be valid for their declared lengths (4 bytes for `source_ipv4`,
/// writable `FlClientDiscoveredHost` for `out_host`) during this call.
#[no_mangle]
pub unsafe extern "C" fn fl_client_parse_discovery(
    packet: *const u8,
    packet_len: usize,
    nonce: *const u8,
    nonce_len: usize,
    source_ipv4: *const u8,
    expected_id: *const u8,
    expected_id_len: usize,
    out_host: *mut FlClientDiscoveredHost,
) -> i32 {
    if out_host.is_null() || source_ipv4.is_null() || packet_len == 0 || nonce_len == 0 {
        return 0;
    }
    let Some(packet_bytes) = (unsafe { read_bytes(packet, packet_len, MAX_DISCOVERY_PACKET - 1) })
    else {
        return 0;
    };
    let Some(nonce_str) = (unsafe { read_str(nonce, nonce_len, MAX_TOKEN_LEN) }) else {
        return 0;
    };
    let expected = if expected_id_len == 0 {
        None
    } else {
        let Some(value) = (unsafe { read_str(expected_id, expected_id_len, MAX_TOKEN_LEN) }) else {
            return 0;
        };
        Some(value)
    };
    let octets = unsafe { std::slice::from_raw_parts(source_ipv4, 4) };
    let source = Ipv4Addr::new(octets[0], octets[1], octets[2], octets[3]);
    let Some(host) = parse_discovery_host(packet_bytes, nonce_str, source, expected) else {
        return 0;
    };
    let id_bytes = host.id.as_bytes();
    let name_bytes = host.name.as_bytes();
    if id_bytes.len() != 64 || name_bytes.len() > 400 {
        return 0;
    }
    let mut result = FlClientDiscoveredHost {
        port: host.port,
        name_len: name_bytes.len() as u16,
        address: host.address.octets(),
        id: [0; 65],
        name: [0; 401],
        reserved: [0; 2],
    };
    result.id[..64].copy_from_slice(id_bytes);
    result.name[..name_bytes.len()].copy_from_slice(name_bytes);
    unsafe { out_host.write(result) };
    1
}

/// # Safety
/// `der` must be readable for `der_len` bytes and `out` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_certificate_fingerprint(
    der: *const u8,
    der_len: usize,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    if der_len == 0 {
        return 0;
    }
    let Some(bytes) = (unsafe { read_bytes(der, der_len, MAX_CERT_DER) }) else {
        return 0;
    };
    let digest = pairing::fingerprint(bytes);
    unsafe { write_bytes(digest.as_bytes(), out, capacity) }
}

/// # Safety
/// `expected_id` and `der` must be readable for their respective lengths.
#[no_mangle]
pub unsafe extern "C" fn fl_client_verify_certificate(
    expected_id: *const u8,
    expected_id_len: usize,
    der: *const u8,
    der_len: usize,
) -> i32 {
    if expected_id_len == 0 || der_len == 0 {
        return 0;
    }
    let Some(expected) = (unsafe { read_str(expected_id, expected_id_len, MAX_TOKEN_LEN) }) else {
        return 0;
    };
    let Some(bytes) = (unsafe { read_bytes(der, der_len, MAX_CERT_DER) }) else {
        return 0;
    };
    i32::from(pairing::verify_certificate(expected, bytes).is_ok())
}

/// # Safety
/// `host_id`, `pin`, and `out` must be valid for their declared lengths.
#[no_mangle]
pub unsafe extern "C" fn fl_client_confirmation_code(
    host_id: *const u8,
    host_id_len: usize,
    pin: *const u8,
    pin_len: usize,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    if host_id_len == 0 || pin_len == 0 {
        return 0;
    }
    let Some(host_id) = (unsafe { read_str(host_id, host_id_len, MAX_TOKEN_LEN) }) else {
        return 0;
    };
    let Some(pin) = (unsafe { read_str(pin, pin_len, 16) }) else {
        return 0;
    };
    let Some(code) = pairing::confirmation_code(host_id, pin) else {
        return 0;
    };
    unsafe { write_bytes(code.as_bytes(), out, capacity) }
}

#[no_mangle]
pub extern "C" fn fl_client_peer_status(same_device: u8, paired: u8) -> i32 {
    peer_status_code(same_device != 0, paired != 0)
}

/// # Safety
/// `expected_uuid` and `actual_uuid` must be readable for their declared lengths.
#[no_mangle]
pub unsafe extern "C" fn fl_client_verify_peer(
    expected_uuid: *const u8,
    expected_uuid_len: usize,
    actual_uuid: *const u8,
    actual_uuid_len: usize,
    paired: u8,
) -> i32 {
    let Some(expected) = (unsafe { read_str(expected_uuid, expected_uuid_len, MAX_TOKEN_LEN) })
    else {
        return PEER_IDENTITY_ERROR;
    };
    let Some(actual) = (unsafe { read_str(actual_uuid, actual_uuid_len, MAX_TOKEN_LEN) }) else {
        return PEER_IDENTITY_ERROR;
    };
    match pairing::verify_peer(expected, actual, paired != 0) {
        Ok(()) => PEER_OK,
        Err(Failure::Revoked) => PEER_REVOKED,
        Err(_) => PEER_IDENTITY_ERROR,
    }
}

/// # Safety
/// `raw` must be readable for `raw_len` bytes and `out` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_normalize_pair_code(
    raw: *const u8,
    raw_len: usize,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    if raw_len == 0 {
        return 0;
    }
    let Some(raw) = (unsafe { read_str(raw, raw_len, MAX_PAIR_CODE_INPUT) }) else {
        return 0;
    };
    let Some(code) = pairing::normalize_code(raw) else {
        return 0;
    };
    unsafe { write_bytes(code.as_bytes(), out, capacity) }
}

/// # Safety
/// `raw` must be readable for `raw_len` bytes and `out` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_format_pair_code(
    raw: *const u8,
    raw_len: usize,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    if raw_len == 0 {
        return 0;
    }
    let Some(raw) = (unsafe { read_str(raw, raw_len, MAX_PAIR_CODE_INPUT) }) else {
        return 0;
    };
    let Some(code) = pairing::normalize_code(raw) else {
        return 0;
    };
    let formatted = pairing::format_code(&code);
    unsafe { write_bytes(formatted.as_bytes(), out, capacity) }
}

/// # Safety
/// `saved_uuid` and `actual_uuid` must be readable for their declared lengths.
#[no_mangle]
pub unsafe extern "C" fn fl_client_bridge_probe_decision(
    saved_uuid: *const u8,
    saved_uuid_len: usize,
    actual_uuid: *const u8,
    actual_uuid_len: usize,
    paired: u8,
    failure_kind: i32,
) -> i32 {
    let saved = if saved_uuid_len == 0 {
        None
    } else {
        let Some(value) = (unsafe { read_str(saved_uuid, saved_uuid_len, MAX_TOKEN_LEN) }) else {
            return BRIDGE_FAILED;
        };
        (!value.is_empty()).then_some(value)
    };
    let actual = if actual_uuid_len == 0 {
        ""
    } else {
        let Some(value) = (unsafe { read_str(actual_uuid, actual_uuid_len, MAX_TOKEN_LEN) })
        else {
            return BRIDGE_FAILED;
        };
        value
    };
    bridge_probe_decision_code(saved, actual, paired != 0, failure_kind)
}

#[no_mangle]
pub extern "C" fn fl_client_registration_retry_delay(
    just_paired: u8,
    http_status: i32,
    elapsed_ms: i64,
) -> i64 {
    registration_retry_delay_ms(just_paired != 0, http_status, elapsed_ms)
}

/// # Safety
/// `apps` must be readable for `app_count` elements when `app_count > 0`, and each entry's `name`
/// must be readable for `name_len` bytes. `out_app_id`, if non-null, must be writable.
#[no_mangle]
pub unsafe extern "C" fn fl_client_select_desktop(
    running_app_id: i32,
    apps: *const FlClientAppEntry,
    app_count: usize,
    out_app_id: *mut i32,
) -> i32 {
    if !out_app_id.is_null() {
        unsafe { out_app_id.write(0) };
    }
    if app_count > MAX_APP_LIST || (app_count > 0 && apps.is_null()) {
        return DESKTOP_MISSING;
    }
    let entries = if app_count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(apps, app_count) }
    };
    let mut parsed = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(name) = (unsafe { read_str(entry.name, entry.name_len, MAX_NAME_LEN) }) else {
            return DESKTOP_MISSING;
        };
        parsed.push((entry.id, name));
    }
    match desktop(running_app_id, parsed.into_iter()) {
        Ok(Desktop::Launch(id)) => {
            if !out_app_id.is_null() {
                unsafe { out_app_id.write(id) };
            }
            DESKTOP_LAUNCH
        }
        Ok(Desktop::Resume(id)) => {
            if !out_app_id.is_null() {
                unsafe { out_app_id.write(id) };
            }
            DESKTOP_RESUME
        }
        Err(Failure::Busy) => DESKTOP_BUSY,
        Err(_) => DESKTOP_MISSING,
    }
}

#[no_mangle]
pub extern "C" fn fl_client_address_priority(
    on_link: u8,
    recent: u8,
    manual: u8,
    private_v4: u8,
) -> i32 {
    crate::session::address_priority(on_link != 0, recent != 0, manual != 0, private_v4 != 0).into()
}

#[no_mangle]
pub extern "C" fn fl_client_try_addresses(bridge_only: u8, relay_only: u8) -> i32 {
    i32::from(transport::try_addresses(bridge_only != 0, relay_only != 0))
}

#[no_mangle]
pub extern "C" fn fl_client_retry_delay(step: i32, remaining_ms: i64, immediate: u8) -> i64 {
    retry_delay_ms(step, remaining_ms, immediate != 0)
}

/// # Safety
/// `raw_code` must be readable for `raw_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_stage_pair_code(
    request: i64,
    raw_code: *const u8,
    raw_len: usize,
) -> i32 {
    if raw_len == 0 {
        return 0;
    }
    let Some(raw) = (unsafe { read_str(raw_code, raw_len, MAX_PAIR_CODE_INPUT) }) else {
        return 0;
    };
    i32::from(session_stage_pair_code(request, raw))
}

/// # Safety
/// `out` must be writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_redeem_pair_code(
    request: i64,
    attempt: i64,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    let Some(code) = session_redeem_pair_code(request, attempt) else {
        return 0;
    };
    unsafe { write_bytes(code.as_bytes(), out, capacity) }
}

/// # Safety
/// `host_id` and optional `host_name` must be readable for their declared lengths.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_commit_pairing(
    request: i64,
    attempt: i64,
    host_id: *const u8,
    host_id_len: usize,
    host_name: *const u8,
    host_name_len: usize,
) -> i32 {
    if host_id_len == 0 {
        return 0;
    }
    let Some(id) = (unsafe { read_str(host_id, host_id_len, MAX_TOKEN_LEN) }) else {
        return 0;
    };
    let name = if host_name_len == 0 {
        None
    } else {
        let Some(value) = (unsafe { read_str(host_name, host_name_len, MAX_NAME_LEN) }) else {
            return 0;
        };
        Some(value)
    };
    i32::from(session_commit_pairing(request, attempt, id, name))
}

/// # Safety
/// `out` must be writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_committed_host_id(
    request: i64,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    let Some(id) = session_committed_host_id(request) else {
        return 0;
    };
    unsafe { write_bytes(id.as_bytes(), out, capacity) }
}

/// # Safety
/// `out` must be writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_committed_host_name(
    request: i64,
    out: *mut u8,
    capacity: usize,
) -> i32 {
    let Some(name) = session_committed_host_name(request) else {
        return 0;
    };
    unsafe { write_bytes(name.as_bytes(), out, capacity) }
}

#[no_mangle]
pub extern "C" fn fl_client_session_prepare(
    request: i64,
    previous_attempt: i64,
    mode: i32,
    now_ms: i64,
) -> i64 {
    session_prepare(request, previous_attempt, mode, now_ms)
}

#[no_mangle]
pub extern "C" fn fl_client_session_authorizing(request: i64, attempt: i64) -> i32 {
    i32::from(session_authorizing(request, attempt))
}

/// # Safety
/// `selected` must be readable for `selected_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_open_link(
    request: i64,
    attempt: i64,
    route: i32,
    now_ms: i64,
    selected: *const u8,
    selected_len: usize,
) -> i64 {
    if selected_len == 0 {
        return IGNORED;
    }
    let Some(selected) = (unsafe { read_str(selected, selected_len, MAX_TOKEN_LEN) }) else {
        return IGNORED;
    };
    session_open_link(request, attempt, route, now_ms, selected)
}

#[no_mangle]
pub extern "C" fn fl_client_session_preparation_failed(
    request: i64,
    attempt: i64,
    now_ms: i64,
    kind: i32,
    alternative: i32,
) -> i64 {
    session_preparation_failed(request, attempt, now_ms, kind, alternative, true)
}

#[no_mangle]
pub extern "C" fn fl_client_session_event(
    request: i64,
    attempt: i64,
    kind: i32,
    now_ms: i64,
    relay_available: u8,
) -> i64 {
    session_event(request, attempt, kind, now_ms, relay_available != 0)
}

#[no_mangle]
pub extern "C" fn fl_client_session_active(request: i64, attempt: i64) -> i32 {
    i32::from(session_active(request, attempt))
}

#[no_mangle]
pub extern "C" fn fl_client_session_finished(
    request: i64,
    attempt: i64,
    now_ms: i64,
    resume: u8,
    immediate_relay: u8,
) -> i64 {
    session_finished(
        request,
        attempt,
        now_ms,
        resume != 0,
        immediate_relay != 0,
        true,
    )
}

#[no_mangle]
pub extern "C" fn fl_client_session_cancel(request: i64, attempt: i64, now_ms: i64) -> i64 {
    session_cancel(request, attempt, now_ms)
}

/// # Safety
/// `out_snapshot` must point to writable `FlClientSessionSnapshot` storage during this call.
#[no_mangle]
pub unsafe extern "C" fn fl_client_session_snapshot(
    request: i64,
    attempt: i64,
    out_snapshot: *mut FlClientSessionSnapshot,
) -> i32 {
    if out_snapshot.is_null() {
        return 0;
    }
    let Some((view, needs_code)) = session_snapshot_raw(request, attempt) else {
        return 0;
    };
    let (phase, switching_to) = match view.phase {
        SessionPhase::Idle => (SESSION_PHASE_IDLE, FALLBACK_NONE),
        SessionPhase::Preparing => (SESSION_PHASE_PREPARING, FALLBACK_NONE),
        SessionPhase::Authorizing => (SESSION_PHASE_AUTHORIZING, FALLBACK_NONE),
        SessionPhase::Player(Phase::Starting) => (SESSION_PHASE_STARTING, FALLBACK_NONE),
        SessionPhase::Player(Phase::WaitingForFrame) => {
            (SESSION_PHASE_WAITING_FOR_FRAME, FALLBACK_NONE)
        }
        SessionPhase::Player(Phase::Playing) => (SESSION_PHASE_PLAYING, FALLBACK_NONE),
        SessionPhase::Player(Phase::Stopping) => (SESSION_PHASE_STOPPING, FALLBACK_NONE),
        SessionPhase::Releasing => (SESSION_PHASE_RELEASING, FALLBACK_NONE),
        SessionPhase::Switching(target) => (SESSION_PHASE_SWITCHING, fallback_to_code(target)),
        SessionPhase::Backoff => (SESSION_PHASE_BACKOFF, FALLBACK_NONE),
        SessionPhase::Finished => (SESSION_PHASE_FINISHED, FALLBACK_NONE),
    };
    let (path, carrier) = match view.link {
        None => (PATH_NONE, CARRIER_NONE),
        Some(link) => (
            match link.path {
                Path::Address(Route::Lan) => PATH_LAN,
                Path::Address(Route::Ip) => PATH_IP,
                Path::Address(Route::Public) => PATH_PUBLIC,
                Path::DirectUdp => PATH_DIRECT_UDP,
                Path::IceDirect => PATH_ICE_DIRECT,
                Path::Ipv4 => PATH_IPV4,
                Path::Ipv6 => PATH_IPV6,
                Path::Relay => PATH_PERSONAL_TURN,
                Path::Unknown => PATH_UNKNOWN,
            },
            match link.carrier {
                Carrier::Native => CARRIER_NATIVE,
                Carrier::BridgeV1 => CARRIER_BRIDGE_V1,
                Carrier::QuicV2 => CARRIER_QUIC_V2,
            },
        ),
    };
    let failure = match view.failure {
        None => FAILURE_NONE,
        Some(FailureKind::Cancelled) => FAILURE_CANCELLED,
        Some(FailureKind::Expired) => FAILURE_EXPIRED,
        Some(FailureKind::PairingTimeout) => FAILURE_PAIRING_TIMEOUT,
        Some(FailureKind::Identity) => FAILURE_IDENTITY,
        Some(FailureKind::Revoked) => FAILURE_REVOKED,
        Some(FailureKind::MissingPairing) => FAILURE_MISSING_PAIRING,
        Some(FailureKind::DesktopMissing) => FAILURE_DESKTOP_MISSING,
        Some(FailureKind::Busy) => FAILURE_BUSY,
        Some(FailureKind::Setup) => FAILURE_SETUP,
        Some(FailureKind::Protocol) => FAILURE_PROTOCOL,
        Some(FailureKind::Player) => FAILURE_PLAYER,
        Some(FailureKind::Network) => FAILURE_NETWORK,
        Some(FailureKind::Channel(_)) => FAILURE_CHANNEL,
    };
    let can_retry = view.can_retry() && !needs_code;
    let snapshot = FlClientSessionSnapshot {
        session_id: view.id.0,
        attempt_generation: view.id.1,
        phase,
        switching_to,
        path,
        carrier,
        failure,
        retry_count: i32::try_from(view.retry_count).unwrap_or(i32::MAX),
        deadline_ms: view.deadline.map_or(0, millis),
        retry_at_ms: view.retry_at.map_or(-1, millis),
        can_retry: u8::from(can_retry),
        can_cancel: u8::from(view.can_cancel()),
        needs_pair_code: u8::from(needs_code),
        reserved: [0; 5],
    };
    unsafe { out_snapshot.write(snapshot) };
    1
}
