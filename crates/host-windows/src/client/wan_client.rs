//! Client-side WAN signaling for paired streaming and one-time WAN pairing.
mod paired;
pub(super) use paired::{open_paired_session, PairedRequest, PairedTunnel};
use super::identity::ClientIdentity;
use super::turn::PersonalTurnConfig;
use crate::wan_http::{self, Coordinator};
use crate::windows_job::KillOnClose;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use flashlink_wan_signaling::{
    normalize_pair_code, transport, unix_time, valid_sdp, Envelope, CLOCK_SKEW_SECS, MAX_DATA,
    UNPAIRED_HOST_SENTINEL,
};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use flashlink_client::{session::Request, transport::Path as NetworkPath};
use std::thread;
use std::time::{Duration, Instant};

pub use flashlink_client::transport::{ChannelError as WanError, ChannelErrorKind as WanErrorKind};
pub struct WanLocatedPair {
    pub host_id: String,
    pub host_cert_der: Vec<u8>,
    pub host_name: String,
    #[allow(dead_code)]
    pub remote_base: u16,
}

pub struct WanBridgeSession {
    pub local_base: u16,
    pub remote_base: u16,
    pub path: NetworkPath,
    signal_dir: PathBuf,
    child: Child,
    _job: KillOnClose,
    output: Option<thread::JoinHandle<()>>,
    trace: Arc<Mutex<Vec<String>>>,
    relay: RelayState,
}

impl WanBridgeSession {
    pub fn has_unused_relay(&self) -> bool {
        self.relay == RelayState::Offered && self.path != NetworkPath::Relay
    }

    pub fn diagnostic_summary(&self) -> String {
        self.trace
            .lock()
            .map(|events| events.join(" -> "))
            .unwrap_or_default()
    }
}

impl Drop for WanBridgeSession {
    fn drop(&mut self) {
        let _ = fs::write(self.signal_dir.join("stop"), []);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.child.try_wait().is_ok_and(|s| s.is_some()) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.output.take() {
            let _ = h.join();
        }
        let _ = fs::remove_dir_all(&self.signal_dir);
    }
}

/// Choose a loopback base port for the client bridge that does not conflict with a local Sunshine host.
pub fn select_local_bridge_base(preferred_base: u16, allow_pair: bool) -> io::Result<u16> {
    if loopback_block_available(preferred_base, allow_pair) {
        return Ok(preferred_base);
    }
    for base in (51000u16..=58000u16).step_by(50) {
        if loopback_block_available(base, allow_pair) {
            return Ok(base);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "本机回环端口不足，无法建立跨网桥接",
    ))
}

fn loopback_block_available(base: u16, allow_pair: bool) -> bool {
    let tcp_offsets: &[i32] = if allow_pair {
        &[-8, -5, 0, 21]
    } else {
        &[-8, -5, 21]
    };
    let mut tcp_guards = Vec::new();
    for &off in tcp_offsets {
        let Some(port) = u16::try_from(i32::from(base) + off).ok() else {
            return false;
        };
        let Ok(l) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)) else {
            return false;
        };
        tcp_guards.push(l);
    }
    let mut udp_guards = Vec::new();
    for &off in &[9i32, 10, 11] {
        let Some(port) = u16::try_from(i32::from(base) + off).ok() else {
            return false;
        };
        let Ok(u) = UdpSocket::bind((Ipv4Addr::LOCALHOST, port)) else {
            return false;
        };
        udp_guards.push(u);
    }
    true
}

fn signal(
    cancel: &Request,
    coordinator: &Coordinator,
    envelope: &Envelope,
) -> io::Result<Option<serde_json::Value>> {
    exchange(cancel, || {
        coordinator.exchange_json_guarded(
            envelope,
            |host, port| cancel.resolve(host, port),
            |limit| cancel.timeout(limit).map_err(|_| io::ErrorKind::Interrupted.into()),
            |socket| {
                let socket = socket.try_clone()?;
                cancel.pending(move || {
                    let _ = socket.shutdown(std::net::Shutdown::Both);
                }).map_err(|_| io::ErrorKind::Interrupted.into())
            },
        )
    })
}

// Keep a single signed session across transient losses, especially after
// pair-offer has claimed a one-time code but its acknowledgement was lost.
fn exchange<T>(cancel: &Request, mut send: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    if cancel.check().is_err() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    match send() {
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::WouldBlock
                    | io::ErrorKind::NotConnected
            ) && cancel.check().is_ok() =>
        {
            cancel.wait(Duration::from_millis(300)).map_err(|_| io::ErrorKind::Interrupted)?;
            send()
        }
        result => result,
    }
}

// A new authorization may miss an in-flight host poll and its first retry.
// Leave room for two 9 s poll intervals and a slow response. Space out lookups
// because the coordinator charges a higher rate-limit cost for each locate.
fn registration_retry_delay(
    just_paired: bool,
    status: Option<u16>,
    elapsed: Duration,
) -> Option<Duration> {
    let remaining = Duration::from_secs(30).checked_sub(elapsed)?;
    if !just_paired || status != Some(404) || remaining.is_zero() {
        return None;
    }
    let delay = if elapsed < Duration::from_secs(2) {
        Duration::from_millis(400)
    } else {
        Duration::from_millis(1500)
    };
    Some(delay.min(remaining))
}

fn locate(
    coordinator: &Coordinator,
    wan_id: &flashlink_wan_signaling::Identity,
    host_id: &str,
    session_id: &str,
    wait_for_registration: bool,
    cancel: &Request,
    progress: &dyn Fn(&str),
) -> Result<(serde_json::Value, u16), WanError> {
    let locate_env = wan_id
        .sign("locate", host_id, wan_id.id(), session_id, "")
        .map_err(signing_failure)?;
    let started = Instant::now();
    let locate_body = loop {
        match signal(cancel, coordinator, &locate_env) {
            Ok(Some(body)) => break body,
            Err(e) => {
                let Some(delay) = registration_retry_delay(
                    wait_for_registration,
                    wan_http::http_status(&e),
                    started.elapsed(),
                ) else {
                    return Err(classify_signaling_error(&e, false));
                };
                if cancel.check().is_err() {
                    return Err(classify_signaling_error(&e, false));
                }
                progress("配对已完成，正在等待被控电脑更新授权信息…");
                if cancel.wait(delay).is_err() {
                    return Err(classify_signaling_error(&e, false));
                }
            }
            Ok(None) => {
                return Err(WanError::new(
                    WanErrorKind::HostOffline,
                    "未找到被控电脑。请确认对方已开启「允许其他设备连接本机」，并检查两端的信令服务器是否一致。",
                    "locate returned 204",
                ))
            }
        }
    };
    let remote_base = locate_body
        .get("base")
        .and_then(|v| v.as_u64())
        .and_then(|v| u16::try_from(v).ok())
        .filter(|p| (1032..=65514).contains(p))
        .ok_or_else(|| {
            WanError::new(
                WanErrorKind::SignalingUnavailable,
                "被控电脑的连接端口无效。请检查对方的串流服务。",
                "locate_invalid_port",
            )
        })?;

    Ok((locate_body, remote_base))
}

// Older coordinators ignore the answer wait header. Front-load a few reads
// for them, then return to the original cadence. Pairing codes are unchanged.
fn answer_delay(pairing: bool, empty_reads: usize) -> Duration {
    let ms = match (pairing, empty_reads) {
        (false, 0) => 150,
        (false, 1) => 350,
        (false, 2) => 650,
        _ => 1000,
    };
    Duration::from_millis(ms)
}

struct SignedAnswer {
    envelope: Envelope,
    offer_ms: u128,
    answer_ms: u128,
}

fn signed_answer(
    coordinator: &Coordinator,
    wan_id: &flashlink_wan_signaling::Identity,
    host_cert_der: &[u8],
    offer_env: &Envelope,
    cancel: &Request,
    progress: &dyn Fn(&str),
    mut check: impl FnMut() -> Result<(), WanError>,
) -> Result<SignedAnswer, WanError> {
    let allow_pair = offer_env.op == "pair-offer";
    let (read_op, answer_op) = if allow_pair { ("pair-read", "pair-answer") } else { ("read", "answer") };
    let host_id = offer_env.host.as_str();
    let session_id = offer_env.session.as_str();
    let submitted = Instant::now();
    signal(cancel, coordinator, offer_env)
        .map_err(|e| classify_signaling_error(&e, allow_pair))?;
    let accepted = Instant::now();

    progress("已发送连接请求，正在等待被控电脑响应…");
    // Poll for host answer.
    let answer_deadline = accepted + Duration::from_secs(60);
    let mut empty_reads = 0;
    let answer_env: Envelope = loop {
        check()?;
        let read_env = wan_id
            .sign(read_op, host_id, wan_id.id(), session_id, "")
            .map_err(signing_failure)?;
        match signal(cancel, coordinator, &read_env) {
            Ok(Some(json)) => {
                let env: Envelope = serde_json::from_value(json).map_err(|_| {
                    WanError::new(
                        WanErrorKind::SignalingUnavailable,
                        "无法识别被控电脑的响应。请检查两端的 FlashLink 版本。",
                        "invalid_answer",
                    )
                })?;
                break env;
            }
            Ok(None) => {}
            Err(e) => return Err(classify_signaling_error(&e, allow_pair)),
        }
        if Instant::now() >= answer_deadline {
            return Err(WanError::new(
                WanErrorKind::HostOffline,
                "等待被控电脑响应超时。请确认对方已唤醒，且 FlashLink 正在运行。",
                "answer_timeout",
            ));
        }
        // The guard checks cancellation or expiry before the next poll.
        let _ = cancel.wait(answer_delay(allow_pair, empty_reads));
        empty_reads += 1;
    };

    // Cryptographically verify the host's answer against the pinned host certificate.
    let now = unix_time();
    if answer_env.op != answer_op
        || answer_env.host != host_id
        || answer_env.client != wan_id.id()
        || answer_env.session != session_id
        || now.abs_diff(answer_env.time) > CLOCK_SKEW_SECS
        || answer_env.verify(now).is_err()
    {
        return Err(WanError::new(
            WanErrorKind::AuthRevoked,
            "无法验证被控电脑的响应。请检查两端的系统时间后重试。",
            "invalid host answer signature",
        ));
    }
    let answer_cert = STANDARD.decode(&answer_env.cert).unwrap_or_default();
    if answer_cert != host_cert_der {
        return Err(WanError::new(
            WanErrorKind::AuthRevoked,
            "被控电脑的证书与预期不符，已停止连接。请核实设备身份。",
            "answer cert mismatch",
        ));
    }
    Ok(SignedAnswer {
        envelope: answer_env,
        offer_ms: accepted.duration_since(submitted).as_millis(),
        answer_ms: accepted.elapsed().as_millis(),
    })
}

/// Locate an unpaired host by its 8-character temporary pairing code, and open a temporary pairing bridge.
#[allow(clippy::too_many_arguments)]
pub fn open_pairing_session(
    state_dir: &Path,
    signal_config_dir: &Path,
    bridge_exe: &Path,
    identity: &ClientIdentity,
    raw_code: &str,
    turn: Option<&PersonalTurnConfig>,
    cancel: &Request,
    progress: &dyn Fn(&str),
) -> Result<(WanLocatedPair, WanBridgeSession), WanError> {
    let code = normalize_pair_code(raw_code).ok_or_else(|| {
        WanError::new(
            WanErrorKind::PairCodeInvalid,
            "配对码格式无效，请输入被控端显示的 8 位配对码。",
            "invalid pair code format",
        )
    })?;
    let coordinator = Coordinator::load(signal_config_dir).map_err(|e| {
        WanError::new(
            WanErrorKind::SignalingUnavailable,
            "无法读取信令配置。请在设置中检查信令服务器或恢复官方信令。",
            wan_http::failure_category(&e),
        )
    })?;
    let wan_id = identity.wan_identity().map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法读取本机身份信息，请重启 FlashLink 后重试。",
            e.to_string(),
        )
    })?;
    let session_id = super::gamestream::random_hex(16).map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法创建配对请求，请重试。",
            e.to_string(),
        )
    })?;

    // Step 1: Resolve pairing code to host identity & certificate.
    let locate_env = wan_id
        .sign(
            "pair-locate",
            UNPAIRED_HOST_SENTINEL,
            wan_id.id(),
            &session_id,
            &code,
        )
        .map_err(signing_failure)?;
    let locate_body = signal(cancel, &coordinator, &locate_env)
        .map_err(|e| classify_signaling_error(&e, true))?
        .ok_or_else(|| {
            WanError::new(
                WanErrorKind::PairCodeInvalid,
                "未找到对应的电脑。请核对配对码和两端的信令服务器设置。",
                "pair-locate returned 204",
            )
        })?;

    let host_id = locate_body
        .get("host")
        .and_then(|v| v.as_str())
        .filter(|s| s.len() == 64)
        .ok_or_else(|| {
            WanError::new(
                WanErrorKind::SignalingUnavailable,
                "无法识别被控电脑。请重新发起配对。",
                "pair_locate_invalid_host",
            )
        })?
        .to_owned();
    let cert_b64 = locate_body
        .get("cert")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            WanError::new(
                WanErrorKind::SignalingUnavailable,
                "未收到被控电脑的证书。请重新发起配对。",
                "pair_locate_missing_certificate",
            )
        })?;
    let host_cert_der = STANDARD.decode(cert_b64).map_err(|e| {
        WanError::new(
            WanErrorKind::SignalingUnavailable,
            "无法解码主机证书。",
            e.to_string(),
        )
    })?;
    if flashlink_client::pairing::verify_certificate(&host_id, &host_cert_der).is_err() {
        return Err(WanError::new(
            WanErrorKind::AuthRevoked,
            "信令返回的主机证书与指纹不一致。",
            "host cert fingerprint mismatch",
        ));
    }
    let host_name = locate_body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Windows 电脑")
        .to_owned();
    let remote_base = locate_body
        .get("base")
        .and_then(|v| v.as_u64())
        .and_then(|v| u16::try_from(v).ok())
        .filter(|p| (1032..=65514).contains(p))
        .ok_or_else(|| {
            WanError::new(
                WanErrorKind::SignalingUnavailable,
                "被控电脑的连接端口无效。请检查对方的串流服务。",
                "pair_locate_invalid_port",
            )
        })?;

    let active_turn = resolve_personal_turn(&locate_body, turn)?;

    let session = negotiate_bridge(
        state_dir,
        bridge_exe,
        &coordinator,
        &wan_id,
        &host_id,
        &host_cert_der,
        &session_id,
        remote_base,
        Some(&code),
        active_turn,
        cancel,
        progress,
    )?;

    Ok((
        WanLocatedPair {
            host_id,
            host_cert_der,
            host_name,
            remote_base,
        },
        session,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelayState {
    Disabled,
    Unsupported,
    Gathering,
    Unavailable,
    Offered,
    Required,
}

fn resolve_personal_turn<'a>(
    locate_body: &serde_json::Value,
    saved: Option<&'a PersonalTurnConfig>,
) -> Result<(RelayState, Option<&'a PersonalTurnConfig>), WanError> {
    let Some(turn) = saved.filter(|t| t.enabled) else {
        return Ok((RelayState::Disabled, None));
    };
    if locate_body
        .get("clientTurnSupported")
        .and_then(|v| v.as_bool())
        != Some(true)
    {
        if turn.relay_only {
            return Err(WanError::new(
                WanErrorKind::RelayFailed,
                "被控电脑或信令服务器不支持个人中继。请检查版本，或关闭「始终使用此中继」后尝试直连。",
                "clientTurnSupported=false",
            ));
        }
        return Ok((RelayState::Unsupported, None));
    }
    Ok((
        if turn.relay_only {
            RelayState::Required
        } else {
            RelayState::Gathering
        },
        Some(turn),
    ))
}

fn has_relay_candidate(sdp: &str) -> bool {
    sdp.lines()
        .filter(|line| line.starts_with("a=candidate:"))
        .any(|line| line.split_ascii_whitespace().nth(7) == Some("relay"))
}

fn decorate_offer_sdp(sdp: &str, using_personal_turn: bool) -> String {
    if !using_personal_turn {
        return sdp.to_owned();
    }
    let sep = if sdp.ends_with('\n') { "" } else { "\r\n" };
    format!("{sdp}{sep}a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n")
}

#[allow(clippy::too_many_arguments)]
fn negotiate_bridge(
    state_dir: &Path,
    bridge_exe: &Path,
    coordinator: &Coordinator,
    wan_id: &flashlink_wan_signaling::Identity,
    host_id: &str,
    host_cert_der: &[u8],
    session_id: &str,
    remote_base: u16,
    pair_code: Option<&str>,
    (relay, turn): (RelayState, Option<&PersonalTurnConfig>),
    cancel: &Request,
    progress: &dyn Fn(&str),
) -> Result<WanBridgeSession, WanError> {
    let allow_pair = pair_code.is_some();
    let relay_only = relay == RelayState::Required;
    progress(match relay {
        RelayState::Required => "正在向个人中继申请转发地址…",
        RelayState::Gathering => "正在准备直连和个人中继线路…",
        RelayState::Unsupported => "此连接暂不支持个人中继，正在尝试直连…",
        _ => "正在检查本机网络…",
    });
    let local_base = select_local_bridge_base(remote_base, allow_pair).map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "本机没有可用的连接端口。请关闭其他串流会话后重试。",
            e.to_string(),
        )
    })?;
    let signal_dir = state_dir.join(format!("wan-client-{session_id}"));
    fs::create_dir_all(&signal_dir).map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法创建连接所需的临时目录。请检查本机的可用空间和写入权限。",
            e.to_string(),
        )
    })?;
    if let Some(turn_cfg) = turn {
        let turn_bytes = serde_json::to_vec(&turn_cfg.to_bridge_json()).map_err(|e| {
            let _ = fs::remove_dir_all(&signal_dir);
            WanError::new(
                WanErrorKind::ConnectionSetupFailed,
                "无法读取个人中继配置。请重新保存中继设置。",
                e.to_string(),
            )
        })?;
        fs::write(signal_dir.join("turn.json"), &turn_bytes).map_err(|e| {
            let _ = fs::remove_dir_all(&signal_dir);
            WanError::new(
                WanErrorKind::ConnectionSetupFailed,
                "无法写入个人中继配置。请检查本机的可用空间和写入权限。",
                e.to_string(),
            )
        })?;
    }

    let job = KillOnClose::new().map_err(|e| {
        let _ = fs::remove_dir_all(&signal_dir);
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法初始化跨网连接组件。请重启 FlashLink 后重试。",
            e.to_string(),
        )
    })?;
    let mut cmd = Command::new(bridge_exe);
    cmd.args([
        "--role",
        "client",
        "--base",
        &remote_base.to_string(),
        "--local-base",
        &local_base.to_string(),
        "--signal-dir",
    ])
    .arg(&signal_dir)
    .args(["--stun", &coordinator.stun]);
    if let Some(alt) = &coordinator.stun_alternate {
        cmd.args(["--stun-alternate", alt]);
    }
    if allow_pair {
        cmd.args(["--allow-pair", "1"]);
    }
    let mut child = cmd
        .current_dir(&signal_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&signal_dir);
            WanError::new(
                WanErrorKind::ConnectionSetupFailed,
                "无法启动跨网连接组件。请检查 FlashLink 是否安装完整。",
                e.to_string(),
            )
        })?;
    if let Err(e) = job.attach(&child) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&signal_dir);
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "跨网连接组件未能就绪。请重启 FlashLink 后重试。",
            e.to_string(),
        ));
    }

    let trace = Arc::new(Mutex::new(vec![format!("id={}", &session_id[..12])]));
    let trace_reader = trace.clone();
    let stdout = child.stdout.take().expect("piped bridge stdout");
    let output = thread::Builder::new()
        .name("FlashLink client WAN trace".into())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if line.len() <= 512 {
                    if let Some(event) = flashlink_host_core::wan::native_event(&line) {
                        if let Ok(mut list) = trace_reader.lock() {
                            if list.len() < 64 {
                                list.push(event);
                            }
                        }
                    }
                }
            }
        })
        .ok();

    let mut session = WanBridgeSession {
        local_base,
        remote_base,
        path: NetworkPath::Unknown,
        signal_dir: signal_dir.clone(),
        child,
        _job: job,
        output,
        trace,
        relay,
    };

    // Wait for local.sdp (candidate gathering).
    let raw_offer_sdp = wait_file(
        &mut session,
        "local.sdp",
        Duration::from_secs(35),
        MAX_DATA,
        cancel,
        BridgeStage::Gather,
    )?;
    let using_turn = turn.is_some() && has_relay_candidate(&raw_offer_sdp);
    if relay_only && !using_turn {
        return Err(WanError::new(
            WanErrorKind::RelayFailed,
            "未取得中继地址。请检查 TURN 服务器地址、用户名、密码和 UDP 端口。",
            session.diagnostic_summary(),
        ));
    }
    if relay == RelayState::Gathering {
        session.relay = if using_turn {
            RelayState::Offered
        } else {
            RelayState::Unavailable
        };
    }
    let offer_sdp = decorate_offer_sdp(&raw_offer_sdp, using_turn);
    let offer_sdp = if allow_pair {
        offer_sdp
    } else {
        transport::bridge_offer(offer_sdp).map_err(|reason| {
            WanError::new(WanErrorKind::ConnectionSetupFailed, "本机跨网协商信息无效。", reason)
        })?
    };
    if offer_sdp.len() > MAX_DATA || !valid_sdp(offer_sdp.as_bytes(), using_turn) {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "未找到可用的本机网络地址。请检查网络连接后重试。",
            session.diagnostic_summary(),
        ));
    }

    // Post offer / pair-offer.
    let (offer_op, offer_data) = match pair_code {
        Some(code) => ("pair-offer", format!("{code}\n{offer_sdp}")),
        None => ("offer", offer_sdp),
    };
    let offer_env = wan_id
        .sign(offer_op, host_id, wan_id.id(), session_id, &offer_data)
        .map_err(signing_failure)?;
    let answer = signed_answer(
        coordinator, wan_id, host_cert_der, &offer_env, cancel, progress,
        || check_alive(&mut session, cancel, BridgeStage::Answer),
    )?;
    if let Ok(mut events) = session.trace.lock() {
        events.push(format!("offer_ms={} answer_ms={}", answer.offer_ms, answer.answer_ms));
    }
    let answer_env = answer.envelope;
    if !valid_sdp(answer_env.data.as_bytes(), false) {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "被控电脑未提供有效的连接地址。请检查对方的网络后重试。",
            "invalid answer sdp",
        ));
    }

    // A legacy host may omit the selection. An explicit selection must
    // authenticate the exact offer, including its TURN flags.
    if !allow_pair {
        transport::Negotiation::from_offer(&offer_env.data)
            .and_then(|n| n.check_answer(&answer_env.data))
            .map_err(|reason| {
                WanError::new(WanErrorKind::AuthRevoked, "跨网传输协商校验失败。", reason)
            })?;
    }

    // Hand remote SDP atomically to wan_bridge.
    let tmp_remote = signal_dir.join("answer.tmp");
    fs::write(&tmp_remote, answer_env.data.as_bytes())
        .and_then(|_| fs::rename(&tmp_remote, signal_dir.join("remote.sdp")))
        .map_err(|e| {
            WanError::new(
                WanErrorKind::ConnectionSetupFailed,
                "无法将响应交给本机的跨网连接组件。请重启 FlashLink 后重试。",
                e.to_string(),
            )
        })?;

    progress(match session.relay {
        RelayState::Required => "被控电脑已响应，正在通过个人中继连接…",
        RelayState::Offered => "被控电脑已响应，正在尝试直连和个人中继…",
        RelayState::Unavailable => "未取得中继地址，正在尝试直连…",
        _ => "被控电脑已响应，正在尝试直连…",
    });
    // Wait for ICE/DTLS channel readiness.
    let ready_timeout = if using_turn {
        Duration::from_secs(65)
    } else {
        Duration::from_secs(45)
    };
    let ready_text = wait_file(
        &mut session,
        "ready",
        ready_timeout,
        128,
        cancel,
        BridgeStage::Connect,
    )?;
    if ready_text.trim() != format!("127.0.0.1:{local_base}") {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "本机连接端口与预期不符。请重启 FlashLink 后重试。",
            ready_text,
        ));
    }
    let selected = fs::read_to_string(signal_dir.join("route")).unwrap_or_default();
    let route_key = selected.trim();
    if route_key == "relay" && !using_turn {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "本次连接不允许使用中继，已停止连接。请检查个人中继设置。",
            route_key,
        ));
    }
    if relay_only && route_key != "relay" {
        return Err(WanError::new(
            WanErrorKind::RelayFailed,
            "已开启「始终使用此中继」，但未能通过指定的中继连接。请检查个人中继设置。",
            route_key,
        ));
    }
    session.path = match route_key {
        "relay" => NetworkPath::Relay,
        "ipv6" => NetworkPath::Ipv6,
        "ipv4" => NetworkPath::Ipv4,
        "direct" | "srflx" | "prflx" | "host" => NetworkPath::IceDirect,
        _ => NetworkPath::Unknown,
    };
    Ok(session)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BridgeStage {
    Gather,
    Answer,
    Connect,
}

fn bridge_failure(stage: BridgeStage, relay: RelayState, detail: String) -> WanError {
    use WanErrorKind::{ConnectionSetupFailed, DirectConnectFailed, RelayFailed};
    let (kind, message) = match (stage, relay) {
        (BridgeStage::Gather, RelayState::Required) => (
            RelayFailed,
            "未取得中继地址。请检查 TURN 服务器地址、用户名、密码和 UDP 端口。",
        ),
        (BridgeStage::Gather, _) => (
            ConnectionSetupFailed,
            "未能获取本机连接地址。请检查网络连接后重试。",
        ),
        (BridgeStage::Answer, _) => (
            ConnectionSetupFailed,
            "等待被控电脑响应时，本机的跨网连接组件已退出。请重新连接。",
        ),
        (_, RelayState::Unsupported) => (
            RelayFailed,
            "未能直连，且被控电脑或信令服务器不支持个人中继。请检查两端的版本和信令设置。",
        ),
        (_, RelayState::Unavailable) => (
            RelayFailed,
            "未能直连，个人中继也未分配地址。请检查 TURN 服务器地址、用户名、密码和 UDP 端口。",
        ),
        (_, RelayState::Required) => (
            RelayFailed,
            "已开启「始终使用此中继」。请检查两端能否通过 UDP 访问中继服务器，或关闭该选项后重试。",
        ),
        (_, RelayState::Offered) => (
            RelayFailed,
            "已取得中继地址，但直连和中继均未成功。请检查两端网络和服务器的 UDP 中继端口范围。",
        ),
        (_, _) if detail.contains("stun_mapping_changed") => (
            DirectConnectFailed,
            "检测到公网端口映射变化。请重试，或使用个人中继连接。",
        ),
        _ => (
            DirectConnectFailed,
            "被控电脑已响应，但未能建立直连。请检查两端网络是否允许 UDP 通信，或配置个人中继后重试。",
        ),
    };
    WanError::new(kind, message, detail)
}

fn check_alive(
    session: &mut WanBridgeSession,
    cancel: &Request,
    stage: BridgeStage,
) -> Result<(), WanError> {
    if cancel.check().is_err() {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "已取消连接。",
            "cancelled",
        ));
    }
    if let Ok(Some(status)) = session.child.try_wait() {
        // Drain the last ICE events before taking the diagnostic snapshot.
        if let Some(reader) = session.output.take() {
            let _ = reader.join();
        }
        let detail = format!("{} (exit={status})", session.diagnostic_summary());
        return Err(bridge_failure(stage, session.relay, detail));
    }
    Ok(())
}

fn wait_file(
    session: &mut WanBridgeSession,
    name: &str,
    timeout: Duration,
    limit: usize,
    cancel: &Request,
    stage: BridgeStage,
) -> Result<String, WanError> {
    let path = session.signal_dir.join(name);
    let deadline = Instant::now() + timeout;
    while !path.is_file() {
        check_alive(session, cancel, stage)?;
        if Instant::now() >= deadline {
            let detail = format!("{} (timeout)", session.diagnostic_summary());
            return Err(bridge_failure(stage, session.relay, detail).network_timeout());
        }
        thread::sleep(Duration::from_millis(80));
    }
    let bytes = fs::read(&path).map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法读取本机连接状态。请重试。",
            format!("{name}: {e}"),
        )
    })?;
    if bytes.len() > limit {
        return Err(WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "连接数据过大，无法继续。请检查两端的 FlashLink 版本。",
            format!("{} bytes", bytes.len()),
        ));
    }
    String::from_utf8(bytes).map_err(|e| {
        WanError::new(
            WanErrorKind::ConnectionSetupFailed,
            "无法识别连接数据。请检查两端的 FlashLink 版本。",
            e.to_string(),
        )
    })
}

fn signing_failure(detail: String) -> WanError {
    WanError::new(
        WanErrorKind::ConnectionSetupFailed,
        "无法为本次请求签名，请重启 FlashLink 后重试。",
        detail,
    )
}

fn classify_signaling_error(err: &io::Error, is_pair: bool) -> WanError {
    match wan_http::http_status(err) {
        Some(404) if is_pair => WanError::new(
            WanErrorKind::PairCodeInvalid,
            "无法使用此配对码。请核对输入的内容，并确认两端使用同一台信令服务器。",
            "HTTP 404",
        ),
        Some(404) => WanError::new(
            WanErrorKind::HostOffline,
            "请确认被控电脑在线、两端使用同一台信令服务器，并检查本机是否仍在对方的「已授权设备」中。",
            "HTTP 404",
        ),
        Some(401) => WanError::new(
            WanErrorKind::AuthRevoked,
            "信令服务器无法验证本次请求。请检查两端的系统时间和信令设置。",
            "HTTP 401",
        ),
        Some(429) => WanError::new(
            WanErrorKind::SignalingUnavailable,
            "信令请求过于频繁，请稍后再试。",
            "HTTP 429",
        ),
        Some(code) => WanError::new(
            WanErrorKind::SignalingUnavailable,
            format!("信令服务器未能处理请求（HTTP {code}）。请稍后重试，如仍失败请检查信令设置。"),
            format!("HTTP {code}"),
        ),
        None => WanError::new(
            match err.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::NotConnected | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof => WanErrorKind::Network,
                _ => WanErrorKind::SignalingUnavailable,
            },
            "无法连接信令服务器。请检查网络连接和信令设置后重试。",
            wan_http::failure_category(err),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_reads_back_off_and_pairing_keeps_its_cadence() {
        assert_eq!(
            [0, 1, 2, 3, 60].map(|n| answer_delay(false, n).as_millis()),
            [150, 350, 650, 1000, 1000]
        );
        for n in 0..5 {
            assert_eq!(answer_delay(true, n), Duration::from_secs(1));
        }
    }

    #[test]
    fn forced_relay_after_lan_consent_waits_for_the_new_grant() {
        use super::super::{pairing::Next, ConnectionPlan};
        let plan = ConnectionPlan::new(Some(Next::VerifyLan), true);
        assert!(plan.bridge_only);
        assert!(registration_retry_delay(plan.wait_for_registration, Some(404), Duration::ZERO).is_some());
        assert!(!ConnectionPlan::new(Some(Next::VerifyLan), false).bridge_only);
        assert!(ConnectionPlan::new(Some(Next::OpenPairedBridge), false).bridge_only);
        assert!(!ConnectionPlan::new(None, true).wait_for_registration);
    }

    #[test]
    fn only_new_pairings_wait_for_delayed_registration() {
        let delay = |secs| registration_retry_delay(true, Some(404), Duration::from_secs(secs));
        assert!(delay(0).unwrap() < delay(18).unwrap());
        assert_eq!(delay(29), Some(Duration::from_secs(1)));
        assert_eq!(delay(30), None);
        assert_eq!(registration_retry_delay(false, Some(404), Duration::ZERO), None);
        for status in [None, Some(401), Some(429), Some(500)] {
            assert_eq!(registration_retry_delay(true, status, Duration::ZERO), None);
        }
    }

    #[test]
    fn retry_transient_transport_loss_once_but_not_bad_responses_or_cancellation() {
        let cancel = Request::default();
        let mut attempts = 0;
        let reply = exchange(&cancel, || {
            attempts += 1;
            if attempts == 1 {
                Err(io::ErrorKind::ConnectionReset.into())
            } else {
                Ok("same session")
            }
        });
        assert_eq!(reply.unwrap(), "same session");
        assert_eq!(attempts, 2);
        let _ = exchange::<()>(&cancel, || {
            attempts += 1;
            Err(io::ErrorKind::InvalidData.into())
        });
        assert_eq!(attempts, 3);
        cancel.cancel();
        assert!(exchange::<()>(&cancel, || panic!("cancelled")).is_err());
    }

    #[test]
    fn ice_timeouts_are_retryable_without_reclassifying_configuration_errors() {
        for relay in [RelayState::Required, RelayState::Disabled] {
            let setup = bridge_failure(BridgeStage::Gather, relay, "exit".into());
            let timeout = bridge_failure(BridgeStage::Gather, relay, "timeout".into()).network_timeout();
            assert!(!setup.transient());
            assert!(timeout.transient());
            assert_eq!(timeout.kind, setup.kind);
            assert_eq!(timeout.message, setup.message);
        }
    }

    #[test]
    fn distinguish_blocked_direct_from_unavailable_or_unreachable_relay() {
        let sdp = "a=candidate:1 1 UDP 1 192.0.2.1 4455 typ relay\r\n";
        assert!(has_relay_candidate(sdp));
        assert!(!has_relay_candidate(&sdp.replace("typ relay", "typ srflx")));
        assert!(!has_relay_candidate("a=x-flashlink-relay:1\r\n"));
        let error = |relay| bridge_failure(BridgeStage::Connect, relay, "ice_failed".into());
        assert_eq!(
            error(RelayState::Disabled).kind,
            WanErrorKind::DirectConnectFailed
        );
        assert_eq!(error(RelayState::Required).kind, WanErrorKind::RelayFailed);
        assert!(error(RelayState::Unsupported).message.contains("不支持"));
        assert!(error(RelayState::Unavailable).message.contains("未分配"));
        assert!(error(RelayState::Offered).message.contains("已取得"));
    }

    #[test]
    fn signaling_errors_do_not_echo_endpoints_in_copyable_diagnostics() {
        let error = io::Error::new(io::ErrorKind::TimedOut, "TLS to 192.0.2.42:8443");
        for pairing in [true, false] {
            let failure = classify_signaling_error(&error, pairing);
            assert_eq!(failure.detail, "timeout");
            assert!(!failure.message.contains("192.0.2.42"));
            assert!(!failure.message.contains("8443"));
        }
    }

    #[test]
    fn connection_setup_errors_do_not_blame_the_network_path() {
        for stage in [BridgeStage::Gather, BridgeStage::Answer] {
            for relay in [RelayState::Disabled, RelayState::Gathering] {
                let failure = bridge_failure(stage, relay, "exit".into());
                assert_eq!(failure.kind, WanErrorKind::ConnectionSetupFailed);
            }
        }
        let error = bridge_failure(
            BridgeStage::Connect,
            RelayState::Disabled,
            "ice_failed".into(),
        );
        assert!(error.message.contains("已响应"));
        assert!(error.message.contains("个人中继"));
        assert_eq!(error.detail, "ice_failed");
    }

    #[test]
    fn decorate_offer_sdp_matches_personal_turn_contract() {
        let base = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 UDP 1 192.0.2.1 12345 typ relay\r\n";
        let plain = decorate_offer_sdp(base, false);
        assert_eq!(plain, base);
        assert!(!valid_sdp(plain.as_bytes(), false));

        let with_turn = decorate_offer_sdp(base, true);
        assert!(flashlink_wan_signaling::uses_personal_turn(&with_turn));
        assert!(valid_sdp(with_turn.as_bytes(), true));
    }

    #[test]
    fn resolve_personal_turn_respects_enabled_and_relay_only() {
        let cfg = PersonalTurnConfig {
            host: "turn.example.org".into(),
            port: 3478,
            username: "u".into(),
            password: "p".into(),
            enabled: true,
            relay_only: false,
        };
        let supported = serde_json::json!({"base": 47989, "clientTurnSupported": true});
        let legacy = serde_json::json!({"base": 47989});

        assert!(resolve_personal_turn(&supported, Some(&cfg)).unwrap().0 == RelayState::Gathering);
        assert!(resolve_personal_turn(&legacy, Some(&cfg)).unwrap().0 == RelayState::Unsupported);

        let forced = PersonalTurnConfig {
            relay_only: true,
            ..cfg
        };
        assert!(
            resolve_personal_turn(&supported, Some(&forced)).unwrap().0 == RelayState::Required
        );
        assert!(resolve_personal_turn(&legacy, Some(&forced)).is_err());
    }
}
