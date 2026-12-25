// SPDX-License-Identifier: GPL-3.0-only
//! Android JNI adapter over the shared in-process `quic_tunnel` core.
//! No Java pointer is used as a handle; only the worker calling connect/close
//! waits for setup or port teardown.

#[cfg(feature = "native-ice")]
use crate::quic_tunnel::IceConnect;
use crate::quic_tunnel::{error_category, ice_available, DirectConnect, SHARED_SEAT};
use flashlink_wan_tunnel::{Identity, TunnelError};
use jni::objects::{JByteArray, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use std::io;
use std::net::SocketAddr;

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceAvailable(
    _: JNIEnv,
    _: JClass,
) -> jboolean {
    ice_available().into()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_create(
    _: JNIEnv,
    _: JClass,
) -> jlong {
    SHARED_SEAT.create().unwrap_or(0)
}

fn identity(env: &mut JNIEnv, cert: JByteArray, signer: JObject) -> Result<Identity, TunnelError> {
    let der = env
        .convert_byte_array(cert)
        .map_err(|_| TunnelError::Identity)?;
    let vm = env.get_java_vm().map_err(|_| TunnelError::Local)?;
    let signer = env.new_global_ref(signer).map_err(|_| TunnelError::Local)?;
    // Quinn may invoke rustls on any runtime worker. Keep a global reference
    // to the restricted signer, never a thread-local JNIEnv or private key.
    Ok(Identity::from_platform_client(der.into(), move |input| {
        let mut env = vm.attach_current_thread().map_err(io::Error::other)?;
        let result: jni::errors::Result<Vec<u8>> = env.with_local_frame(4, |env| {
            let bytes = env.byte_array_from_slice(input)?;
            let signature = env
                .call_method(signer.as_obj(), "sign", "([B)[B", &[JValue::Object(&bytes)])?
                .l()?;
            env.convert_byte_array(JByteArray::from(signature))
        });
        result.map_err(|_| {
            // Convert a platform signing exception to a terminal TLS failure.
            // Never leave a pending exception on a reused JNI worker.
            let _ = env.exception_clear();
            io::Error::other("platform signer unavailable")
        })
    }))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_connect(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    offer: JString,
    answer: JString,
    nonce: JString,
    host_pin: JString,
    endpoint: JString,
    base: jint,
    cert: JByteArray,
    signer: JObject,
    automatic: jboolean,
) -> jstring {
    let result = (|| {
        let attempt = SHARED_SEAT.lookup(id).ok_or(TunnelError::Cancelled)?;
        let mut read = |s: &JString| -> Result<String, TunnelError> {
            env.get_string(s)
                .map(Into::into)
                .map_err(|_| TunnelError::Protocol)
        };
        let offer = serde_json::from_str(&read(&offer)?).map_err(|_| TunnelError::Protocol)?;
        let answer = serde_json::from_str(&read(&answer)?).map_err(|_| TunnelError::Protocol)?;
        let nonce = read(&nonce)?;
        let host_pin = read(&host_pin)?;
        // The pinned host and authorized numeric destination come from the
        // local pairing and experiment settings, independently of the answer.
        let remote_addr: SocketAddr = read(&endpoint)?.parse().map_err(|_| TunnelError::Binding)?;
        let local_base = u16::try_from(base).map_err(|_| TunnelError::Local)?;
        let identity = identity(&mut env, cert, signer)?;
        attempt.connect_direct(
            DirectConnect {
                offer: &offer,
                answer: &answer,
                nonce: &nonce,
                host_pin: &host_pin,
                remote_addr,
                local_base,
                automatic: automatic == JNI_TRUE,
            },
            identity,
        )
    })();
    match result {
        Ok(_) => std::ptr::null_mut(),
        Err(error) => java_string(&mut env, error_category(error)),
    }
}

#[cfg(not(feature = "native-ice"))]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceOffer(
    _: JNIEnv,
    _: JClass,
    _: jlong,
    _: JString,
) -> jstring {
    std::ptr::null_mut()
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceOffer(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    stun: JString,
) -> jstring {
    let offer = (|| {
        let attempt = SHARED_SEAT.lookup(id)?;
        let stun: String = env.get_string(&stun).ok()?.into();
        attempt.offer_ice(&stun).ok()
    })();
    offer.map_or(std::ptr::null_mut(), |data| java_string(&mut env, &data))
}

#[cfg(not(feature = "native-ice"))]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceOfferObserved(
    _: JNIEnv,
    _: JClass,
    _: jlong,
    _: JString,
    _: JString,
    _: jboolean,
) -> jstring {
    std::ptr::null_mut()
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceOfferObserved(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    stun: JString,
    alternate: JString,
    allow_silent_relay: jboolean,
) -> jstring {
    let offer = (|| {
        let attempt = SHARED_SEAT.lookup(id)?;
        let stun: String = env.get_string(&stun).ok()?.into();
        let alternate: String = if alternate.is_null() {
            String::new()
        } else {
            env.get_string(&alternate).ok()?.into()
        };
        attempt
            .offer_ice_observed(&stun, &alternate, allow_silent_relay == JNI_TRUE)
            .ok()
    })();
    offer.map_or(std::ptr::null_mut(), |s| java_string(&mut env, &s))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceMapping(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
) -> jstring {
    let mapping = SHARED_SEAT
        .lookup(id)
        .map_or("unknown", |a| a.ice_mapping());
    java_string(&mut env, mapping)
}

#[cfg(not(feature = "native-ice"))]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_turnOffer(
    _: JNIEnv,
    _: JClass,
    _: jlong,
    _: JString,
    _: JString,
    _: JString,
) -> jstring {
    std::ptr::null_mut()
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_turnOffer(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    url: JString,
    username: JString,
    password: JString,
) -> jstring {
    let offer = (|| {
        let attempt = SHARED_SEAT.lookup(id)?;
        let url: String = env.get_string(&url).ok()?.into();
        let username: String = env.get_string(&username).ok()?.into();
        let password: String = env.get_string(&password).ok()?.into();
        attempt.offer_turn(&url, &username, &password).ok()
    })();
    offer.map_or(std::ptr::null_mut(), |data| java_string(&mut env, &data))
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_connectIceForSession(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    offer: JString,
    answer: JString,
    nonce: JString,
    host_pin: JString,
    base: jint,
    cert: JByteArray,
    signer: JObject,
    backup: jboolean,
) -> jstring {
    let result = (|| {
        let attempt = SHARED_SEAT.lookup(id).ok_or(TunnelError::Cancelled)?;
        let mut read = |s: &JString| -> Result<String, TunnelError> {
            env.get_string(s)
                .map(Into::into)
                .map_err(|_| TunnelError::Protocol)
        };
        let offer = serde_json::from_str(&read(&offer)?).map_err(|_| TunnelError::Protocol)?;
        let answer = serde_json::from_str(&read(&answer)?).map_err(|_| TunnelError::Protocol)?;
        let nonce = read(&nonce)?;
        let host = read(&host_pin)?;
        let base = u16::try_from(base).map_err(|_| TunnelError::Local)?;
        let identity = identity(&mut env, cert, signer)?;
        attempt.connect_ice_for_session(
            IceConnect {
                offer: &offer,
                answer: &answer,
                nonce: &nonce,
                host_pin: &host,
                remote_base: base,
                local_base: base,
            },
            identity,
            backup == JNI_TRUE,
        )
    })();
    match result {
        Ok(_) => std::ptr::null_mut(),
        Err(error) => java_string(&mut env, error_category(error)),
    }
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceNominationMillis(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jint {
    SHARED_SEAT
        .lookup(id)
        .map_or(-1, |attempt| attempt.ice_nomination_ms())
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_quicHandshakeMillis(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jint {
    SHARED_SEAT
        .lookup(id)
        .map_or(-1, |attempt| attempt.quic_handshake_ms())
}

fn java_string(env: &mut JNIEnv, value: &str) -> jstring {
    if env.exception_check().unwrap_or(true) {
        return std::ptr::null_mut();
    }
    match env.new_string(value) {
        Ok(s) => s.into_raw(),
        Err(_) => {
            let _ = env.throw_new("java/lang/IllegalStateException", "QUIC result unavailable");
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_metrics(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
) -> jstring {
    let metrics = SHARED_SEAT.lookup(id).and_then(|attempt| attempt.path_metrics());
    metrics.map_or(std::ptr::null_mut(), |s| java_string(&mut env, &s))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_videoPacketSize(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jint {
    SHARED_SEAT
        .lookup(id)
        .and_then(|attempt| attempt.video_packet_size())
        .map_or(0, jint::from)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_stats(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
) -> jstring {
    let stats = SHARED_SEAT
        .lookup(id)
        .map_or_else(|| "state=closed".to_owned(), |attempt| attempt.stats());
    java_string(&mut env, &stats)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_close(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    SHARED_SEAT.close(id);
}
