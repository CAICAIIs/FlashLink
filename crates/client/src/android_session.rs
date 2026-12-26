//! JNI transport for the Flutter seat. No JNI references or platform handles
//! survive a call. Android passes absolute elapsedRealtime milliseconds.
//! All session state transitions, discovery parsing, pairing checks, and routing
//! policy delegate directly to `crate::c_api` so Android and Apple/C callers
//! share one unified implementation.
use crate::c_api;
use crate::lifecycle::{FailureKind, SessionPhase};
use crate::pairing;
use crate::session::{desktop, Desktop, Failure};
use crate::transport;
use jni::objects::{JByteArray, JClass, JIntArray, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong, jobject, jstring};
use jni::JNIEnv;
use std::ffi::c_void;
use std::net::Ipv4Addr;

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_prepare(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    previous: i64,
    mode: i32,
    now: i64,
) -> i64 {
    c_api::session_prepare(request, previous, mode, now)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_authorizing(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    u8::from(c_api::session_authorizing(request, attempt))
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
    if !(1..=3).contains(&route) {
        return c_api::IGNORED;
    }
    let Ok(selected) = env.get_string(&selected) else {
        return c_api::IGNORED;
    };
    let selected: String = selected.into();
    c_api::session_open_link(request, attempt, route, now, &selected)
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
    c_api::session_preparation_failed(request, attempt, now, kind, 0, false)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_cancel(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
    now: i64,
) {
    let _ = c_api::session_cancel(request, attempt, now);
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
    c_api::session_event(request, attempt, kind, now, relay != 0)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_active(
    _: *mut c_void,
    _: *mut c_void,
    request: i64,
    attempt: i64,
) -> u8 {
    u8::from(c_api::session_active(request, attempt))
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
    c_api::session_finished(request, attempt, now, resume != 0, immediate != 0, false)
}

// Copy once while holding the seat lock. Never call the JVM under that lock.
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_snapshot(
    mut env: JNIEnv,
    _: JClass,
    request: i64,
    attempt: i64,
) -> jobject {
    let Some((view, needs_code)) = c_api::session_snapshot_raw(request, attempt) else {
        return std::ptr::null_mut();
    };
    let phase = match view.phase {
        SessionPhase::Idle => "idle",
        SessionPhase::Preparing => "preparing",
        SessionPhase::Authorizing => "authorizing",
        SessionPhase::Player(crate::session::Phase::Starting) => "starting",
        SessionPhase::Player(crate::session::Phase::WaitingForFrame) => "waiting_for_frame",
        SessionPhase::Player(crate::session::Phase::Playing) => "playing",
        SessionPhase::Player(crate::session::Phase::Stopping) => "stopping",
        SessionPhase::Releasing => "releasing",
        SessionPhase::Switching(_) => "switching",
        SessionPhase::Backoff => "backoff",
        SessionPhase::Finished => "finished",
    };
    let (path, carrier) = view
        .link
        .map_or(("", ""), |link| (link.path.name(), link.carrier.name()));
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
                JValue::Long(view.deadline.map_or(0, c_api::millis)),
                JValue::Int(i32::try_from(view.retry_count).unwrap_or(i32::MAX)),
                JValue::Long(view.retry_at.map_or(-1, c_api::millis)),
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
    c_api::peer_status_code(same_device != 0, paired != 0)
}

fn read_der(env: &JNIEnv, der: &JByteArray) -> Option<Vec<u8>> {
    if der.is_null() {
        return None;
    }
    let len = usize::try_from(env.get_array_length(der).ok()?).ok()?;
    if len == 0 || len > c_api::MAX_CERT_DER {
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
        if len == 0 || len > array_len || len >= c_api::MAX_DISCOVERY_PACKET {
            return None;
        }
        if env.get_array_length(&source_ipv4).ok()? != 4 {
            return None;
        }
        let mut raw = [0i8; c_api::MAX_DISCOVERY_PACKET];
        env.get_byte_array_region(&packet, 0, &mut raw[..len]).ok()?;
        let mut bytes = [0u8; c_api::MAX_DISCOVERY_PACKET];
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
        let host = c_api::parse_discovery_host(&bytes[..len], &nonce, source, expected.as_deref())?;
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
        let digest = pairing::fingerprint(&bytes);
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
        Some(pairing::verify_certificate(&expected, &bytes).is_ok())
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
        let code = pairing::confirmation_code(&host_id, &pin)?;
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
        if count != name_count || count > c_api::MAX_APP_LIST {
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
            Ok(Desktop::Launch(id)) => (c_api::DESKTOP_LAUNCH, id),
            Ok(Desktop::Resume(id)) => (c_api::DESKTOP_RESUME, id),
            Err(Failure::Busy) => (c_api::DESKTOP_BUSY, 0),
            Err(_) => (c_api::DESKTOP_MISSING, 0),
        })
    })()
    .unwrap_or((c_api::DESKTOP_MISSING, 0));
    let _ = env.exception_clear();
    env.new_object(
        "com/limelight/FlashLinkSession$DesktopChoice",
        "(II)V",
        &[JValue::Int(state), JValue::Int(app_id)],
    )
    .map_or(std::ptr::null_mut(), |choice| choice.into_raw())
}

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
        Some(c_api::session_stage_pair_code(request, &raw))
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
    let Some(code) = c_api::session_redeem_pair_code(request, attempt) else {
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
        Some(c_api::bridge_probe_decision_code(
            saved.as_deref(),
            &actual,
            paired != 0,
            failure_kind,
        ))
    })()
    .unwrap_or(c_api::BRIDGE_FAILED);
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
        let name: Option<String> = if host_name.is_null() {
            None
        } else {
            Some(env.get_string(&host_name).ok()?.into())
        };
        Some(c_api::session_commit_pairing(
            request,
            attempt,
            &id,
            name.as_deref(),
        ))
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
    let Some(id) = c_api::session_committed_host_id(request) else {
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
    let Some(name) = c_api::session_committed_host_name(request) else {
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
    c_api::registration_retry_delay_ms(just_paired != 0, http_status, elapsed_ms)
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
    u8::from(transport::try_addresses(bridge_only != 0, relay_only != 0))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkSession_retryDelay(
    _: *mut c_void,
    _: *mut c_void,
    step: i32,
    remaining: i64,
    immediate: u8,
) -> i64 {
    c_api::retry_delay_ms(step, remaining, immediate != 0)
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
