// SPDX-License-Identifier: GPL-3.0-only
//! The Windows paired WAN entry point. Pairing codes never enter this module.
#[cfg(all(test, feature = "native-ice"))]
mod probe;

use super::*;
#[cfg(feature = "native-ice")]
use flashlink_client::quic_tunnel::{failure_from_tunnel, IceConnect, QuicTunnel};
use flashlink_client::session::Failure;
use flashlink_client::transport::{Carrier, Channel, Link};
#[cfg(feature = "native-ice")]
use flashlink_wan_tunnel::TunnelError;
use wan_http::PairedCapabilities;

enum Backend {
    Bridge(WanBridgeSession),
    #[cfg(feature = "native-ice")]
    Quic(Arc<QuicTunnel>),
}

pub(in crate::client) struct PairedTunnel {
    pub local_base: u16,
    pub port_offset: i32,
    backend: Backend,
    pub selection: String,
    first_frame: std::sync::OnceLock<String>,
}

impl PairedTunnel {
    pub fn mark_first_frame(&self, timing: String) {
        let _ = self.first_frame.set(timing);
    }

    pub fn diagnostic_summary(&self) -> String {
        let trace = match &self.backend {
            Backend::Bridge(session) => session.diagnostic_summary(),
            #[cfg(feature = "native-ice")]
            Backend::Quic(tunnel) => format!(
                "{} ice_mapping={} {}",
                tunnel.stats(),
                tunnel.ice_mapping(),
                tunnel.path_metrics().unwrap_or_default()
            ),
        };
        match self.first_frame.get() {
            Some(frame) => format!("{} {trace} {frame}", self.selection),
            None => format!("{} {trace}", self.selection),
        }
    }

    // A player or loopback HTTPS failure may be a consequence of a terminal
    // tunnel error. Never let a secondary socket reset authorize a new route.
    pub fn failure(&self) -> Option<Failure> {
        match &self.backend {
            Backend::Bridge(_) => None,
            #[cfg(feature = "native-ice")]
            Backend::Quic(tunnel) => tunnel.close_reason().map(|error| match error {
                TunnelError::Timeout | TunnelError::Network => {
                    Failure::Transport("QUIC 网络连接中断。".into())
                }
                TunnelError::Identity | TunnelError::Revoked | TunnelError::Cancelled => {
                    failure_from_tunnel(error, false)
                }
                _ => Failure::Protocol("QUIC 通道已终止，请检查两端的授权和连接设置。".into()),
            }),
        }
    }

    pub fn check_result<T>(&self, result: Result<T, Failure>) -> Result<T, Failure> {
        match result {
            Err(Failure::Transport(_)) | Err(Failure::Interrupted(_)) => {
                if let Some(error) = self.failure() {
                    return Err(error);
                }
                result
            }
            _ => result,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    Bridge(&'static str),
    Direct { backup: bool },
    Relay,
}

#[cfg(any(test, feature = "native-ice"))]
impl Plan {
    // Only shorten nomination if a second room could actually be useful.
    fn can_handoff(self, local_bridge: bool, host_quic_only: bool) -> bool {
        match self {
            Self::Direct { backup } => backup || (local_bridge && !host_quic_only),
            _ => false,
        }
    }
}

// Missing flags identify an older host. A malformed flag, invalid response
// or failed capability request is never an invitation to try another carrier.
fn plan(
    location: &serde_json::Value,
    turn: Option<&PersonalTurnConfig>,
    compatibility: bool,
    native: bool,
    handoff: bool,
    capabilities: impl FnOnce() -> Result<PairedCapabilities, Failure>,
) -> Result<Plan, Failure> {
    let flag = |key: &str| match location.get(key) {
        None => Ok(false),
        Some(serde_json::Value::Bool(value)) => Ok(*value),
        _ => Err(Failure::Protocol("信令服务器返回的传输能力无效。".into())),
    };
    let ice = flag("pairedQuicIceV1")?;
    let relay = flag("pairedQuicIceTurnV1")?;
    let client_turn = flag("clientTurnSupported")?;
    let host_turn = flag("relaySupported")?;
    if flag("pairedQuicOnlyV1")? && !(ice && relay && client_turn && host_turn) {
        return Err(Failure::Protocol("主机的 QUIC 能力声明不完整。".into()));
    }
    if handoff && turn.is_none() {
        return Ok(Plan::Bridge("ice_no_response"));
    }
    if compatibility {
        return Ok(Plan::Bridge("compatibility"));
    }
    if !native {
        return Ok(Plan::Bridge("quic_unavailable"));
    }
    let forced = turn.is_some_and(|t| t.relay_only);
    if (!forced && !ice) || (turn.is_some() && !(relay && client_turn && host_turn)) {
        return Ok(Plan::Bridge("quic_description_host_unavailable"));
    }
    let caps = capabilities()?;
    if (!forced && !caps.ice) || (turn.is_some() && !caps.relay) {
        return Ok(Plan::Bridge("quic_description_service_unavailable"));
    }
    Ok(if forced {
        Plan::Relay
    } else {
        Plan::Direct {
            backup: turn.is_some(),
        }
    })
}

pub(in crate::client) struct PairedRequest<'a> {
    pub state_dir: &'a Path,
    pub signal_config_dir: &'a Path,
    pub identity: &'a ClientIdentity,
    pub host_id: &'a str,
    pub host_cert_der: &'a [u8],
    pub turn: Option<&'a PersonalTurnConfig>,
    pub compatibility: bool,
    pub wait_for_registration: bool,
    pub cancel: &'a Request,
    pub progress: &'a dyn Fn(&str),
}

fn capabilities(
    coordinator: &Coordinator,
    cancel: &Request,
) -> Result<PairedCapabilities, Failure> {
    let result = exchange(cancel, || {
        coordinator.paired_capabilities_guarded(
            |host, port| cancel.resolve(host, port),
            |limit| {
                cancel
                    .timeout(limit)
                    .map_err(|_| io::ErrorKind::Interrupted.into())
            },
            |socket| {
                let socket = socket.try_clone()?;
                cancel
                    .pending(move || {
                        let _ = socket.shutdown(std::net::Shutdown::Both);
                    })
                    .map_err(|_| io::ErrorKind::Interrupted.into())
            },
        )
    });
    cancel.check()?;
    result.map_err(|e| Failure::Channel(classify_signaling_error(&e, false)))
}

pub(in crate::client) fn open_paired_session(
    req: PairedRequest<'_>,
    bridge_exe: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Channel<PairedTunnel>, Failure> {
    let started = Instant::now();
    req.cancel.check()?;
    let coordinator = Coordinator::load(req.signal_config_dir).map_err(|e| {
        Failure::Channel(WanError::new(
            WanErrorKind::SignalingUnavailable,
            "无法读取信令配置。请在设置中检查信令服务器或恢复官方信令。",
            wan_http::failure_category(&e),
        ))
    })?;
    let wan_id = req.identity.wan_identity().map_err(|_| Failure::Identity)?;
    let mut result = open_room(&req, &coordinator, &wan_id, bridge_exe, false)?;
    result.handle.selection.push_str(&format!(
        " tunnel_ready_ms={}", started.elapsed().as_millis()
    ));
    Ok(result)
}

// One record per signed room. Keep the previous direct duration separate
// from the winning room's stages when a silent path needs a fresh offer.
#[derive(Default)]
struct RoomTimes {
    locate_ms: u128,
    capabilities_ms: Option<u128>,
    #[cfg(feature = "native-ice")]
    gather_ms: Option<u128>,
    #[cfg(feature = "native-ice")]
    exchange: Option<(u128, u128)>,
}

impl RoomTimes {
    fn record(self, mut channel: Channel<PairedTunnel>) -> Channel<PairedTunnel> {
        let trace = &mut channel.handle.selection;
        trace.push_str(&format!(" locate_ms={}", self.locate_ms));
        if let Some(ms) = self.capabilities_ms {
            trace.push_str(&format!(" capabilities_ms={ms}"));
        }
        #[cfg(feature = "native-ice")]
        if let Backend::Quic(tunnel) = &channel.handle.backend {
            if let Some(ms) = self.gather_ms {
                trace.push_str(&format!(" gather_ms={ms}"));
            }
            if let Some((offer, answer)) = self.exchange {
                trace.push_str(&format!(" offer_ms={offer} answer_ms={answer}"));
            }
            trace.push_str(&format!(
                " ice_nomination_ms={} quic_handshake_ms={}",
                tunnel.ice_nomination_ms(), tunnel.quic_handshake_ms()
            ));
        }
        channel
    }
}

// The second room can only use TURN or the legacy bridge, never direct QUIC.
fn open_room(
    req: &PairedRequest<'_>,
    coordinator: &Coordinator,
    wan_id: &flashlink_wan_signaling::Identity,
    bridge_exe: impl FnOnce() -> Result<PathBuf, String>,
    handoff: bool,
) -> Result<Channel<PairedTunnel>, Failure> {
    let turn = req.turn.filter(|t| t.enabled);
    req.cancel.check()?;
    let started = Instant::now();
    let nonce = crate::client::gamestream::random_hex(16)
        .map_err(|_| Failure::Setup("无法创建连接请求，请重试。".into()))?;
    let (location, base) = locate(
        coordinator,
        wan_id,
        req.host_id,
        &nonce,
        !handoff && req.wait_for_registration,
        req.cancel,
        req.progress,
    )
    .map_err(Failure::Channel)?;
    let mut times = RoomTimes {
        locate_ms: started.elapsed().as_millis(),
        ..Default::default()
    };
    req.cancel.check()?;
    let active_turn = resolve_personal_turn(&location, turn).map_err(Failure::Channel)?;
    let policy = plan(
        &location,
        turn,
        req.compatibility,
        flashlink_client::quic_tunnel::ice_available(),
        handoff,
        || {
            let start = Instant::now();
            let caps = capabilities(coordinator, req.cancel)?;
            times.capabilities_ms = Some(start.elapsed().as_millis());
            Ok(caps)
        },
    )?;
    let preference = if req.compatibility {
        "compatibility"
    } else {
        "auto"
    };
    if handoff && turn.is_some() && !matches!(policy, Plan::Direct { backup: true }) {
        return Err(Failure::Protocol("个人中继能力已改变，请重新连接。".into()));
    }
    let fallback = match policy {
        Plan::Bridge(reason) => reason,
        #[cfg(feature = "native-ice")]
        _ => {
            let room = Room {
                coordinator,
                wan_id,
                nonce: &nonce,
                base,
            };
            let selected = if handoff { Plan::Relay } else { policy };
            let can_handoff = selected.can_handoff(
                crate::bundle::LEGACY_BRIDGE_ENABLED,
                location["pairedQuicOnlyV1"] == true,
            );
            match req.quic(room, selected, can_handoff, &mut times)? {
                Attempt::Ready(tunnel, link, local_base) => {
                    req.cancel.check()?;
                    let reason = if handoff { "ice_no_response" } else { "none" };
                    return Ok(times.record(channel(
                        Backend::Quic(tunnel),
                        link,
                        local_base,
                        base,
                        !handoff && matches!(policy, Plan::Direct { backup: true }),
                        preference,
                        reason,
                    )));
                }
                Attempt::Silent => {
                    if handoff {
                        return Err(Failure::Protocol("重复的跨网切换请求。".into()));
                    }
                    let elapsed = started.elapsed().as_millis();
                    let mut next = open_room(req, coordinator, wan_id, bridge_exe, true)?;
                    next.handle.selection.push_str(&format!(" direct_attempt_ms={elapsed}"));
                    return Ok(next);
                }
                Attempt::GatherFailed => "quic_ice_gather_failed",
            }
        }
        #[cfg(not(feature = "native-ice"))]
        _ => unreachable!("native ICE unavailable"),
    };
    req.cancel.check()?;
    if location["pairedQuicOnlyV1"] == true {
        return Err(Failure::Setup(
            "主机仅支持 QUIC 跨网连接，无法使用兼容桥。请检查自动连接设置和网络。".into(),
        ));
    }
    let bridge = negotiate_bridge(
        req.state_dir,
        &bridge_exe().map_err(Failure::Setup)?,
        coordinator,
        wan_id,
        req.host_id,
        req.host_cert_der,
        &nonce,
        base,
        None,
        active_turn,
        req.cancel,
        req.progress,
    )
    .map_err(Failure::Channel)?;
    let local = bridge.local_base;
    let link = Link {
        path: bridge.path,
        carrier: Carrier::BridgeV1,
    };
    let unused = bridge.has_unused_relay();
    Ok(times.record(channel(
        Backend::Bridge(bridge),
        link,
        local,
        base,
        unused,
        preference,
        fallback,
    )))
}

fn channel(
    backend: Backend,
    link: Link,
    local_base: u16,
    remote_base: u16,
    unused_relay: bool,
    preference: &str,
    fallback: &str,
) -> Channel<PairedTunnel> {
    let selection = format!(
        "transport_preference={preference} path={} transport={} fallback={fallback}",
        link.path.name(),
        link.carrier.name()
    );
    Channel {
        handle: PairedTunnel {
            local_base,
            port_offset: i32::from(local_base) - i32::from(remote_base),
            backend,
            selection,
            first_frame: std::sync::OnceLock::new(),
        },
        link,
        unused_relay,
    }
}

#[cfg(feature = "native-ice")]
struct Room<'a> {
    coordinator: &'a Coordinator,
    wan_id: &'a flashlink_wan_signaling::Identity,
    nonce: &'a str,
    base: u16,
}

#[cfg(feature = "native-ice")]
enum Attempt {
    Ready(Arc<QuicTunnel>, Link, u16),
    GatherFailed,
    Silent,
}

#[cfg(feature = "native-ice")]
impl PairedRequest<'_> {
    fn quic(
        &self,
        room: Room<'_>,
        plan: Plan,
        can_handoff: bool,
        times: &mut RoomTimes,
    ) -> Result<Attempt, Failure> {
        let relay = plan == Plan::Relay;
        let identity = self
            .identity
            .tunnel_identity()
            .map_err(|_| Failure::Identity)?;
        let tunnel = Arc::new(QuicTunnel::new().map_err(|e| failure_from_tunnel(e, relay))?);
        let interrupt = || {
            let tunnel = Arc::clone(&tunnel);
            self.cancel.pending(move || tunnel.cancel())
        };
        let local_base = select_local_bridge_base(room.base, false)
            .map_err(|e| Failure::Setup(e.to_string()))?;
        let gathering = Instant::now();
        let offer_data = {
            let _guard = interrupt()?;
            if relay {
                (self.progress)("正在通过个人中继连接…");
                let turn = self.turn.ok_or(Failure::MissingPairing)?;
                let url = format!("turn:{}", turn.address());
                tunnel
                    .offer_turn(&url, &turn.username, &turn.password)
                    .map_err(|_| {
                        Failure::Channel(WanError::new(
                            WanErrorKind::RelayFailed,
                            "无法申请个人中继地址，请检查中继设置。",
                            "quic_turn_gather_failed",
                        ))
                    })?
            } else {
                (self.progress)("正在检查跨网直连线路…");
                match tunnel.offer_ice_observed(
                    &room.coordinator.stun,
                    room.coordinator
                        .stun_alternate
                        .as_deref()
                        .unwrap_or_default(),
                    can_handoff,
                ) {
                    Ok(data) => data,
                    Err(TunnelError::Network | TunnelError::Local) => {
                        self.cancel.check()?;
                        return Ok(Attempt::GatherFailed);
                    }
                    Err(error) => return Err(failure_from_tunnel(error, false)),
                }
            }
        };
        times.gather_ms = Some(gathering.elapsed().as_millis());
        self.cancel.check()?;
        let offer = room
            .wan_id
            .sign(
                "offer",
                self.host_id,
                room.wan_id.id(),
                room.nonce,
                &offer_data,
            )
            .map_err(|e| Failure::Channel(signing_failure(e)))?;
        let answer = signed_answer(
            room.coordinator,
            room.wan_id,
            self.host_cert_der,
            &offer,
            self.cancel,
            self.progress,
            || {
                self.cancel.check().map_err(|_| {
                    WanError::new(
                        WanErrorKind::ConnectionSetupFailed,
                        "已取消连接。",
                        "cancelled",
                    )
                })
            },
        )
        .map_err(Failure::Channel)?;
        times.exchange = Some((answer.offer_ms, answer.answer_ms));
        (self.progress)("正在验证已配对的 QUIC 通道…");
        let _guard = interrupt()?;
        let result = tunnel.connect_ice_for_session(
            IceConnect {
                offer: &offer,
                answer: &answer.envelope,
                nonce: room.nonce,
                host_pin: self.host_id,
                remote_base: room.base,
                local_base,
            },
            identity,
            matches!(plan, Plan::Direct { backup: true }),
        );
        self.cancel.check()?;
        match result {
            Ok(link) => Ok(Attempt::Ready(tunnel, link, local_base)),
            Err(TunnelError::IceNoResponse) if can_handoff => Ok(Attempt::Silent),
            Err(error) => Err(failure_from_tunnel(error, relay)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn silent_direct_waits_for_full_ice_unless_another_path_exists() {
        for local in [true, false] {
            for only in [true, false] {
                let direct = Plan::Direct { backup: false };
                assert_eq!(direct.can_handoff(local, only), local && !only);
                assert!(Plan::Direct { backup: true }.can_handoff(local, only));
                assert!(!Plan::Relay.can_handoff(local, only));
            }
        }
    }

    fn host() -> Value {
        json!({"pairedQuicIceV1":true, "pairedQuicIceTurnV1":true,
            "clientTurnSupported":true, "relaySupported":true})
    }

    fn turn(forced: bool) -> PersonalTurnConfig {
        PersonalTurnConfig {
            host: "relay.example".into(),
            port: 3478,
            username: "u".into(),
            password: "p".into(),
            enabled: true,
            relay_only: forced,
        }
    }

    fn service() -> Result<PairedCapabilities, Failure> {
        Ok(PairedCapabilities {
            direct: false,
            ice: true,
            relay: true,
            quic_only: true,
        })
    }

    #[test]
    fn quic_only_is_a_restriction_not_a_grant_of_ice_capability() {
        for incomplete in [
            json!({"pairedQuicOnlyV1":true}),
            json!({"pairedQuicOnlyV1":"true"}),
        ] {
            assert!(matches!(
                plan(&incomplete, None, false, true, false, || panic!(
                    "extra GET"
                )),
                Err(Failure::Protocol(_))
            ));
        }
        let mut location = host();
        location["pairedQuicOnlyV1"] = true.into();
        assert_eq!(
            plan(&location, None, false, true, false, service),
            Ok(Plan::Direct { backup: false })
        );
    }

    #[test]
    fn auto_negotiates_ice_only_for_a_capable_pair() {
        assert_eq!(
            plan(&host(), None, false, true, false, service),
            Ok(Plan::Direct { backup: false })
        );
        assert_eq!(
            plan(&host(), Some(&turn(false)), false, true, false, service),
            Ok(Plan::Direct { backup: true })
        );
        assert_eq!(
            plan(&host(), Some(&turn(true)), false, true, false, service),
            Ok(Plan::Relay)
        );
        for (old, compatibility, native, reason) in [
            (json!({}), false, true, "quic_description_host_unavailable"),
            (
                json!({"pairedTransportV2":true}),
                false,
                true,
                "quic_description_host_unavailable",
            ),
            (host(), true, true, "compatibility"),
            (host(), false, false, "quic_unavailable"),
        ] {
            assert_eq!(
                plan(&old, None, compatibility, native, false, || panic!(
                    "extra GET"
                )),
                Ok(Plan::Bridge(reason))
            );
        }
        assert_eq!(
            plan(&host(), None, false, true, false, || Ok(
                PairedCapabilities::default()
            )),
            Ok(Plan::Bridge("quic_description_service_unavailable"))
        );
    }

    #[test]
    fn relay_only_never_probes_direct_or_converts_to_optional() {
        let required = turn(true);
        assert!(resolve_personal_turn(&json!({}), Some(&required)).is_err());
        let legacy = json!({"clientTurnSupported":true, "relaySupported":true});
        let (mode, active) = resolve_personal_turn(&legacy, Some(&required)).unwrap();
        assert!(mode == RelayState::Required && active.unwrap().relay_only);
        assert!(matches!(
            plan(&legacy, active, false, true, false, || panic!("extra GET")),
            Ok(Plan::Bridge(_))
        ));
        let mut relay = host();
        relay["pairedQuicIceV1"] = false.into();
        assert_eq!(
            plan(&relay, active, false, true, false, || Ok(
                PairedCapabilities {
                    relay: true,
                    ..Default::default()
                }
            )),
            Ok(Plan::Relay)
        );
    }

    #[test]
    fn ipv6_turn_listener_preserves_the_relay_policy() {
        let mut required = turn(true);
        required.host = "2001:db8::1".into();
        assert_eq!(required.address(), "[2001:db8::1]:3478");
        assert_eq!(
            plan(&host(), Some(&required), false, true, false, service),
            Ok(Plan::Relay)
        );
        assert_eq!(
            plan(&host(), Some(&required), false, true, false, || Err(
                Failure::Revoked
            )),
            Err(Failure::Revoked)
        );
        let optional = PersonalTurnConfig {
            relay_only: false,
            ..required
        };
        assert_eq!(
            plan(&host(), Some(&optional), false, true, false, service),
            Ok(Plan::Direct { backup: true })
        );
    }

    #[test]
    fn invalid_capabilities_or_rejections_do_not_select_a_bridge() {
        for field in [
            "pairedQuicIceV1",
            "pairedQuicIceTurnV1",
            "clientTurnSupported",
            "relaySupported",
        ] {
            for invalid in [json!("true"), json!(null), json!(1)] {
                let mut bad = host();
                bad[field] = invalid;
                for handoff in [false, true] {
                    assert!(matches!(
                        plan(&bad, None, false, true, handoff, || panic!("extra GET")),
                        Err(Failure::Protocol(_))
                    ));
                }
            }
        }
        for error in [
            Failure::Identity,
            Failure::Revoked,
            Failure::Cancelled,
            Failure::RecoveryExpired,
        ] {
            assert_eq!(
                plan(&host(), None, false, true, false, || Err(error.clone())),
                Err(error)
            );
        }
    }

    #[test]
    fn only_the_second_room_skips_quic_after_proven_silence_without_turn() {
        assert_eq!(
            plan(&host(), None, false, true, true, || panic!(
                "second QUIC offer"
            )),
            Ok(Plan::Bridge("ice_no_response"))
        );
        let direct_only = PairedCapabilities {
            ice: true,
            ..Default::default()
        };
        assert!(matches!(
            plan(&host(), Some(&turn(false)), false, true, false, || Ok(
                direct_only
            )),
            Ok(Plan::Bridge("quic_description_service_unavailable"))
        ));
    }
}
