// SPDX-License-Identifier: GPL-3.0-only
//! One generation-scoped Android tunnel. No Java pointer is used as a handle.
//! Only the worker calling connect/close may wait for setup or port teardown.
use crate::transport::{Carrier, Link, Path};
use flashlink_wan_tunnel::{
    ClientBridge, ClientBridgeConfig, Identity, PairedSession, TransportTuning, TunnelError,
};
use jni::objects::{JByteArray, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use tokio::{runtime::Runtime, sync::watch};

struct Attempt {
    runtime: Runtime,
    stop: watch::Sender<bool>,
    phase: Mutex<Phase>,
    #[cfg(feature = "native-ice")]
    nomination_ms: std::sync::atomic::AtomicI32,
    #[cfg(feature = "native-ice")]
    mapping: std::sync::OnceLock<&'static str>,
}

enum Phase {
    Reserved,
    #[cfg(feature = "native-ice")]
    Gathered(flashlink_wan_tunnel::ice_agent::Agent),
    Ready(Box<ClientBridge>, Link),
    Ended,
}

struct Seat {
    generation: jlong,
    attempt: Option<Arc<Attempt>>,
}

static SEAT: Mutex<Seat> = Mutex::new(Seat {
    generation: 0,
    attempt: None,
});

fn lookup(id: jlong) -> Option<Arc<Attempt>> {
    let seat = SEAT.lock().ok()?;
    if seat.generation != id {
        return None;
    }
    seat.attempt.clone()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceAvailable(
    _: JNIEnv,
    _: JClass,
) -> jboolean {
    cfg!(feature = "native-ice").into()
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_create(
    _: JNIEnv,
    _: JClass,
) -> jlong {
    let Ok(mut seat) = SEAT.lock() else { return 0 };
    if seat.attempt.is_some() {
        return 0;
    }
    let Some(id) = seat.generation.checked_add(1) else {
        return 0;
    };
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        return 0;
    };
    seat.generation = id;
    seat.attempt = Some(Arc::new(Attempt {
        runtime,
        stop: watch::channel(false).0,
        phase: Mutex::new(Phase::Reserved),
        #[cfg(feature = "native-ice")]
        nomination_ms: std::sync::atomic::AtomicI32::new(-1),
        #[cfg(feature = "native-ice")]
        mapping: std::sync::OnceLock::new(),
    }));
    id
}

fn category(error: TunnelError) -> &'static str {
    match error {
        TunnelError::Identity => "identity",
        TunnelError::Binding => "binding",
        TunnelError::Revoked => "revoked",
        TunnelError::Protocol => "protocol",
        TunnelError::Timeout => "timeout",
        TunnelError::NoResponse => "no_response",
        TunnelError::IceNoResponse => "ice_no_response",
        TunnelError::Network => "network",
        TunnelError::Local => "local",
        TunnelError::Cancelled => "cancelled",
        TunnelError::Closed => "closed",
        TunnelError::Unknown => "unknown",
    }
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

impl Attempt {
    fn connect(
        &self,
        identity: Identity,
        config: ClientBridgeConfig,
        session: PairedSession,
        automatic: bool,
    ) -> Result<(), TunnelError> {
        self.run(|phase| async move {
            if !matches!(phase, Phase::Reserved) {
                return Err(TunnelError::Binding);
            }
            let bridge = if automatic {
                ClientBridge::connect_bound_auto(&identity, config, session).await
            } else {
                ClientBridge::connect_bound(&identity, config, session).await
            }?;
            Ok((bridge, Path::DirectUdp))
        })
    }

    fn run<F>(&self, connect: impl FnOnce(Phase) -> F) -> Result<(), TunnelError>
    where
        F: std::future::Future<Output = Result<(ClientBridge, Path), TunnelError>>,
    {
        let mut phase = self.phase.lock().map_err(|_| TunnelError::Local)?;
        if matches!(*phase, Phase::Ready(..) | Phase::Ended) {
            return Err(TunnelError::Closed);
        }
        let initial = std::mem::replace(&mut *phase, Phase::Ended);
        let mut stop = self.stop.subscribe();
        let result = self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = stop.wait_for(|cancel| *cancel) => Err(TunnelError::Cancelled),
                result = connect(initial) => result,
            }
        });
        if *self.stop.borrow() {
            if let Ok((bridge, _)) = result {
                self.runtime.block_on(bridge.shutdown());
            }
            return Err(TunnelError::Cancelled);
        }
        let (bridge, path) = result?;
        if let Some(error) = bridge.close_reason() {
            self.runtime.block_on(bridge.shutdown());
            return Err(error);
        }
        *phase = Phase::Ready(
            Box::new(bridge),
            Link { path, carrier: Carrier::QuicV2 },
        );
        Ok(())
    }

    fn stats(&self) -> String {
        let Ok(phase) = self.phase.try_lock() else {
            return "state=connecting".into();
        };
        let (bridge, link) = match &*phase {
            Phase::Reserved => return "state=connecting".into(),
            #[cfg(feature = "native-ice")]
            Phase::Gathered(_) => return "state=connecting".into(),
            Phase::Ended => return "state=closed".into(),
            Phase::Ready(bridge, link) => (bridge, link),
        };
        let state = bridge.close_reason().map_or("ready", category);
        let t = bridge.telemetry();
        format!(
            "state={state} video_rx={} audio_rx={} control_tx={} control_rx={} video_bytes={} path={} transport={}",
            t.video.recv_packets,
            t.audio.recv_packets,
            t.control.sent_packets,
            t.control.recv_packets,
            t.video.recv_bytes,
            link.path.name(),
            link.carrier.name(),
        )
    }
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
        let attempt = lookup(id).ok_or(TunnelError::Cancelled)?;
        let mut read = |s: &JString| -> Result<String, TunnelError> {
            env.get_string(s)
                .map(Into::into)
                .map_err(|_| TunnelError::Protocol)
        };
        let session = PairedSession::verify(
            &serde_json::from_str(&read(&offer)?).map_err(|_| TunnelError::Protocol)?,
            &serde_json::from_str(&read(&answer)?).map_err(|_| TunnelError::Protocol)?,
            &read(&nonce)?,
        )?;
        // The pinned host and authorized numeric destination come from the
        // local pairing and experiment settings, independently of the answer.
        let remote_addr: SocketAddr = read(&endpoint)?.parse().map_err(|_| TunnelError::Binding)?;
        let config = ClientBridgeConfig {
            base_port: base.try_into().map_err(|_| TunnelError::Local)?,
            bind_addr: if remote_addr.is_ipv4() {
                (Ipv4Addr::UNSPECIFIED, 0).into()
            } else {
                (Ipv6Addr::UNSPECIFIED, 0).into()
            },
            remote_addr,
            expected_host_fingerprint: read(&host_pin)?,
            tuning: TransportTuning::paired_streaming(),
        };
        attempt.connect(
            identity(&mut env, cert, signer)?,
            config,
            session,
            automatic == JNI_TRUE,
        )
    })();
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(error) => java_string(&mut env, category(error)),
    }
}

// No agent or service is started by default builds. The Java experiment
// fails before it can sign an offer when the adapter isn't installed.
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
fn gather(
    id: jlong,
    start: impl FnOnce() -> Option<flashlink_wan_tunnel::ice_agent::Agent>,
) -> Option<String> {
    let attempt = lookup(id)?;
    let mut phase = attempt.phase.lock().ok()?;
    if !matches!(*phase, Phase::Reserved) || *attempt.stop.borrow() {
        return None;
    }
    let agent = start()?;
    let description = agent.description().ok()?;
    let data = if agent.is_turn() {
        flashlink_wan_tunnel::ice_signaling::turn_offer_data(&description)
    } else {
        flashlink_wan_tunnel::ice_signaling::offer_data(&description)
    }
    .ok()?;
    if *attempt.stop.borrow() {
        return None;
    }
    if !agent.is_turn() {
        let _ = attempt.mapping.set(agent.mapping());
    }
    *phase = Phase::Gathered(agent);
    Some(data)
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceOffer(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
    stun: JString,
) -> jstring {
    let offer = gather(id, || {
        let stun: String = env.get_string(&stun).ok()?.into();
        flashlink_wan_tunnel::ice_agent::Agent::offer(&stun).ok()
    });
    match offer {
        Some(data) => java_string(&mut env, &data),
        None => std::ptr::null_mut(),
    }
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
    let offer = gather(id, || {
        let stun: String = env.get_string(&stun).ok()?.into();
        let alternate: String = if alternate.is_null() {
            String::new()
        } else {
            env.get_string(&alternate).ok()?.into()
        };
        let agent =
            flashlink_wan_tunnel::ice_agent::Agent::offer_observed(&stun, &alternate).ok()?;
        Some(if allow_silent_relay == JNI_TRUE {
            agent.with_silent_relay()
        } else {
            agent
        })
    });
    offer.map_or(std::ptr::null_mut(), |s| java_string(&mut env, &s))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceMapping(
    mut env: JNIEnv,
    _: JClass,
    _id: jlong,
) -> jstring {
    #[cfg(feature = "native-ice")]
    let mapping = lookup(_id)
        .and_then(|a| a.mapping.get().copied())
        .unwrap_or("unknown");
    #[cfg(not(feature = "native-ice"))]
    let mapping = "unknown";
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
    let offer = gather(id, || {
        let url: String = env.get_string(&url).ok()?.into();
        let username: String = env.get_string(&username).ok()?.into();
        let password: String = env.get_string(&password).ok()?.into();
        flashlink_wan_tunnel::ice_agent::Agent::offer_turn(&url, &username, &password).ok()
    });
    match offer {
        Some(data) => java_string(&mut env, &data),
        None => std::ptr::null_mut(),
    }
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_connectIce(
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
) -> jstring {
    let result = (|| {
        let attempt = lookup(id).ok_or(TunnelError::Cancelled)?;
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
        let nomination_ms = &attempt.nomination_ms;
        attempt.run(|phase| async move {
            let Phase::Gathered(agent) = phase else {
                return Err(TunnelError::Closed);
            };
            // The local gather policy fixes the permitted signed dialect.
            let relay = agent.is_turn();
            let verify = if relay {
                flashlink_wan_tunnel::NetworkIce::verify_turn
            } else {
                flashlink_wan_tunnel::NetworkIce::verify
            };
            let pair = verify(&offer, &answer, &nonce, &host, identity.fingerprint(), base)?;
            let started = std::time::Instant::now();
            let (session, path) = pair.nominate(agent, &identity).await?;
            nomination_ms.store(
                started.elapsed().as_millis().try_into().unwrap_or(i32::MAX),
                std::sync::atomic::Ordering::Relaxed,
            );
            let config = ClientBridgeConfig {
                base_port: base,
                bind_addr: path.local_addr().map_err(|_| TunnelError::Local)?,
                remote_addr: path.peer_addr().map_err(|_| TunnelError::Network)?,
                expected_host_fingerprint: host,
                tuning: TransportTuning::paired_streaming(),
            };
            let bridge = ClientBridge::connect_ice(&identity, config, path, session).await?;
            Ok((bridge, if relay { Path::Relay } else { Path::IceDirect }))
        })
    })();
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(error) => java_string(&mut env, category(error)),
    }
}

#[cfg(feature = "native-ice")]
#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_iceNominationMillis(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jint {
    lookup(id).map_or(-1, |attempt| {
        attempt
            .nomination_ms
            .load(std::sync::atomic::Ordering::Relaxed)
    })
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
    let metrics = lookup(id).and_then(|attempt| {
        let phase = attempt.phase.try_lock().ok()?;
        let Phase::Ready(bridge, _) = &*phase else {
            return None;
        };
        let stats = bridge.telemetry();
        Some(stats.path_metrics(stats.quic.as_ref()?))
    });
    metrics.map_or(std::ptr::null_mut(), |s| java_string(&mut env, &s))
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_videoPacketSize(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) -> jint {
    let Some(attempt) = lookup(id) else { return 0 };
    let Ok(phase) = attempt.phase.try_lock() else {
        return 0;
    };
    match &*phase {
        Phase::Ready(bridge, _) if !*attempt.stop.borrow() && bridge.close_reason().is_none() => {
            bridge.video_packet_size().map_or(0, jint::from)
        }
        _ => 0,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_stats(
    mut env: JNIEnv,
    _: JClass,
    id: jlong,
) -> jstring {
    let stats = lookup(id).map_or_else(|| "state=closed".to_owned(), |attempt| attempt.stats());
    java_string(&mut env, &stats)
}

#[no_mangle]
pub extern "system" fn Java_com_limelight_FlashLinkQuicTunnel_close(
    _: JNIEnv,
    _: JClass,
    id: jlong,
) {
    let Some(attempt) = lookup(id) else { return };
    // Interrupt before waiting on connect's lock. Hold the seat until the
    // listeners have actually stopped so the next owner can reuse its ports.
    attempt.stop.send_replace(true);
    let Ok(mut phase) = attempt.phase.lock() else {
        return;
    };
    if let Phase::Ready(bridge, _) = std::mem::replace(&mut *phase, Phase::Ended) {
        attempt.runtime.block_on(bridge.shutdown());
    }
    if let Ok(mut seat) = SEAT.lock() {
        if seat.generation == id {
            seat.attempt = None;
        }
    }
}
