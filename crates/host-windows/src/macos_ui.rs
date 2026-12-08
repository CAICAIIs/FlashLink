//! Loopback NDJSON v1 UI bridge for the macOS Flutter desktop host (`apps/flashlink_host`).
//!
//! Speaks the same line-delimited JSON protocol as `ui_bridge.rs` on Windows so the shared
//! Flutter control panel runs unmodified inside `FlashLink.app`.
use crate::lan::{Approval, Nearby, StreamOp};
use crate::macos::{
    getppid, host_name, install_signal_handlers, lan_address, resolve_engine, resources_dir,
    state_dir, ChildGuard, PAIRING_TIMEOUT, STOP,
};
use crate::management::{Api, Credentials};
use crate::profile::Profile;
use crate::wan;
use crate::wan_http::SignalSettings;
use crate::{check_ports, select_port, Options};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const PROTOCOL: u32 = 1;
const ENV_PORT: &str = "FLASHLINK_UI_PORT";
const ENV_TOKEN: &str = "FLASHLINK_UI_TOKEN";
const MAX_LINE: u64 = 64 * 1024;
const CHUNK_BYTES: usize = 32 * 1024;
const LOG_TAIL: u64 = 256 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMsg {
    Hello { token: String, protocol: u32 },
    RequestSnapshot,
    ListDevices,
    RevokeDevice { id: String },
    RespondConsent { id: String, allow: bool },
    TogglePrivacy,
    RestoreDisplay,
    ConfigureFirewall,
    ImportSignaling { profile: String, activate: bool },
    RestoreSignaling,
    ExportReport,
    RequestLogs,
    RequestLicenses,
    CheckUpdate,
    RespondUpdate {
        #[allow(dead_code)]
        accept: bool,
    },
    RestartEngine,
    StopEngine,
    WindowVisibility {
        #[allow(dead_code)]
        visible: bool,
    },
    QuitHost,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerMsg {
    Welcome {
        protocol: u32,
        snapshot: Box<Snapshot>,
    },
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    Devices {
        devices: Vec<DeviceInfo>,
    },
    Logs {
        text: String,
        truncated: bool,
        first: bool,
        more: bool,
    },
    Licenses {
        text: String,
        first: bool,
        more: bool,
    },
    ReportResult {
        ok: bool,
        message: String,
    },
    FirewallResult {
        message: String,
    },
    UpdateNotice {
        message: String,
    },
    Error {
        code: String,
        message: String,
    },
    ShowWindow,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct DeviceInfo {
    id: String,
    name: String,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EngineState {
    Starting,
    Online,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct EngineInfo {
    state: EngineState,
    title: String,
    details: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct ConsentRequest {
    id: String,
    name: String,
    address: String,
    code: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ControlKind {
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct PrivacyInfo {
    control: ControlKind,
    active: bool,
    message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum UpdateState {
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct UpdateInfo {
    state: UpdateState,
    text: String,
    progress: Option<()>,
    offer: Option<()>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Snapshot {
    signaling: Option<SignalSettings>,
    wan: Option<wan::Status>,
    host_name: String,
    host_version: String,
    engine: EngineInfo,
    address: Option<String>,
    port: Option<u16>,
    consent: Option<ConsentRequest>,
    privacy: PrivacyInfo,
    devices: Option<Vec<DeviceInfo>>,
    update: UpdateInfo,
    firewall_available: bool,
    firewall_busy: bool,
    report_busy: bool,
}

struct PendingStart {
    rx: Receiver<Result<RunningEngine, String>>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl PendingStart {
    fn spawn(options: Options, directory: PathBuf, name: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_flag = cancel.clone();
        let worker = thread::Builder::new()
            .name("FlashLink macOS engine start".into())
            .spawn(move || {
                let result = start_engine(&options, &directory, &name, &cancel_flag);
                if cancel_flag.load(Ordering::Acquire) || STOP.load(Ordering::Acquire) {
                    drop(result);
                    return;
                }
                let _ = tx.send(result);
            })
            .ok();
        Self { rx, cancel, worker }
    }

    fn cancel_and_join(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for PendingStart {
    fn drop(&mut self) {
        self.cancel_and_join();
    }
}
struct ActivePairing {
    id: String,
    approval: Approval,
    deadline: Instant,
}

struct RunningEngine {
    base: u16,
    engine_path: PathBuf,
    log_path: PathBuf,
    sunshine: ChildGuard,
    api: Api,
    nearby: Nearby,
    wan_host: Option<wan::Host>,
    wan_rx: Receiver<wan::Status>,
    pairing: Option<ActivePairing>,
    next_pending: Instant,
    next_child_check: Instant,
    api_failures: u8,
}

enum BridgeEvent {
    Connected(Sender<ServerMsg>),
    Command(ClientMsg),
    Disconnected,
}

pub fn run(options: Options) -> ExitCode {
    STOP.store(false, Ordering::Release);
    install_signal_handlers();
    match run_bridge(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if STOP.load(Ordering::Acquire) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("FlashLink macOS UI 桥接启动失败：{error}");
            ExitCode::FAILURE
        }
    }
}

fn resolve_ui_endpoint(options: &Options) -> Result<(u16, String), String> {
    let port = match options.ui_port {
        Some(port) => port,
        None => env::var(ENV_PORT)
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|port| *port >= 1024)
            .ok_or_else(|| "缺少有效的 --ui-port 或 FLASHLINK_UI_PORT".to_string())?,
    };
    let token = match options.ui_token.as_deref() {
        Some(token) if !token.is_empty() => token.to_owned(),
        _ => env::var(ENV_TOKEN)
            .ok()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "缺少有效的 --ui-token 或 FLASHLINK_UI_TOKEN".to_string())?,
    };
    Ok((port, token))
}

fn token_matches(expected: &str, actual: &str) -> bool {
    let a = expected.as_bytes();
    let b = actual.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn bind_ui_listener(port: u16, token: String) -> io::Result<Receiver<BridgeEvent>> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("FlashLink UI bridge".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if STOP.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                if handle_client(stream, &token, &tx).is_err() {
                    let _ = tx.send(BridgeEvent::Disconnected);
                }
            }
        })?;
    Ok(rx)
}

fn handle_client(
    stream: TcpStream,
    expected_token: &str,
    events: &Sender<BridgeEvent>,
) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let mut writer_stream = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let Some(first) = read_client_msg(&mut reader)? else {
        return Ok(());
    };
    match first {
        ClientMsg::Hello { token, protocol }
            if protocol == PROTOCOL && token_matches(expected_token, &token) => {}
        _ => return Ok(()),
    }
    let _ = reader.get_ref().set_read_timeout(None);

    let (out_tx, out_rx) = mpsc::channel::<ServerMsg>();
    let writer_thread = thread::Builder::new()
        .name("FlashLink UI writer".into())
        .spawn(move || {
            for msg in out_rx {
                let Ok(mut line) = serde_json::to_string(&msg) else {
                    continue;
                };
                line.push('\n');
                if writer_stream.write_all(line.as_bytes()).is_err()
                    || writer_stream.flush().is_err()
                {
                    break;
                }
                if matches!(msg, ServerMsg::Quit) {
                    break;
                }
            }
        })?;

    if events.send(BridgeEvent::Connected(out_tx)).is_err() {
        return Ok(());
    }
    while let Some(msg) = read_client_msg(&mut reader)? {
        let quit = matches!(msg, ClientMsg::QuitHost);
        if events.send(BridgeEvent::Command(msg)).is_err() || quit {
            break;
        }
    }
    let _ = events.send(BridgeEvent::Disconnected);
    let _ = writer_thread.join();
    Ok(())
}

fn read_client_msg(reader: &mut BufReader<TcpStream>) -> io::Result<Option<ClientMsg>> {
    let mut buf = Vec::new();
    let n = reader.take(MAX_LINE + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() as u64 > MAX_LINE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let line = std::str::from_utf8(&buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if line.trim().is_empty() {
        return Ok(None);
    }
    let msg: ClientMsg = serde_json::from_str(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(msg))
}

fn start_engine(
    options: &Options,
    directory: &Path,
    name: &str,
    cancel: &AtomicBool,
) -> Result<RunningEngine, String> {
    if cancel.load(Ordering::Acquire) || STOP.load(Ordering::Acquire) {
        return Err("已取消启动。".into());
    }
    let engine_path = resolve_engine(options.sunshine.as_deref())?;
    let base = select_port(options.port, check_ports)?;
    let profile =
        Profile::prepare(directory, base).map_err(|e| format!("无法打开主机配置：{e}"))?;
    let credentials = Credentials::create(&profile.auth)?;
    let cert = directory.join("flashlink-cert.pem");
    let key = directory.join("flashlink-key.pem");
    profile.remember_stream_log();

    let mut command = Command::new(&engine_path);
    command
        .arg(&profile.config)
        .args(&profile.overrides)
        .env("FLASHLINK_ENGINE_STATE_DIR", directory);
    if let Some(resources) = resources_dir(&engine_path) {
        command.current_dir(&resources);
        command.arg(format!("assets_dir={}", resources.join("assets").display()));
    } else if let Some(parent) = engine_path.parent() {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command
        .spawn()
        .map_err(|e| format!("启动 Sunshine 引擎 {} 失败：{e}", engine_path.display()))?;
    let mut sunshine = ChildGuard::new(child);
    let api = wait_ready_cancellable(&mut sunshine, base, &cert, credentials, cancel)?;
    if cancel.load(Ordering::Acquire) || STOP.load(Ordering::Acquire) {
        return Err("已取消启动。".into());
    }
    let nearby = Nearby::start(base, name, &cert, &key)
        .map_err(|e| format!("无法开启附近发现或安全配对：{e}"))?;
    let (wan_tx, wan_rx) = mpsc::channel();
    let wan_host = wan::Host::start(
        directory,
        &engine_path,
        base,
        nearby.session_controls.clone(),
        options.wan_bridge.as_deref(),
        move |status| {
            let _ = wan_tx.send(status);
        },
    );
    Ok(RunningEngine {
        base,
        engine_path,
        log_path: profile.log,
        sunshine,
        api,
        nearby,
        wan_host,
        wan_rx,
        pairing: None,
        next_pending: Instant::now(),
        next_child_check: Instant::now() + Duration::from_secs(1),
        api_failures: 0,
    })
}

fn wait_ready_cancellable(
    sunshine: &mut ChildGuard,
    base: u16,
    cert: &Path,
    credentials: Credentials,
    cancel: &AtomicBool,
) -> Result<Api, String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut api = None;
    let mut last_error: Option<String> = None;
    loop {
        if cancel.load(Ordering::Acquire) || STOP.load(Ordering::Acquire) {
            return Err("已停止。".into());
        }
        if let Some(status) = sunshine
            .try_wait()
            .map_err(|e| format!("无法查询 Sunshine 进程状态：{e}"))?
        {
            return Err(format!("Sunshine 在端口 {base} 就绪前退出（{status}）。"));
        }
        if crate::ready(base).unwrap_or(false) {
            if api.is_none() {
                match Api::new(
                    base,
                    cert,
                    Credentials {
                        authorization: credentials.authorization.clone(),
                    },
                ) {
                    Ok(client) => api = Some(client),
                    Err(e) => last_error = Some(e),
                }
            }
            if let Some(client) = api.as_ref() {
                match client.pending() {
                    Ok(_) => return Ok(api.take().expect("management API initialized")),
                    Err(e) => last_error = Some(e),
                }
            }
        }
        if Instant::now() >= deadline {
            return match last_error {
                Some(e) => Err(format!("等待 Sunshine 在端口 {base} 就绪超时：{e}")),
                None => Err(format!("等待 Sunshine 在端口 {base} 就绪超时。")),
            };
        }
        thread::sleep(Duration::from_millis(80));
    }
}

fn initial_snapshot(name: &str, directory: &Path) -> Snapshot {
    Snapshot {
        signaling: Some(SignalSettings::load(directory)),
        wan: None,
        host_name: name.to_owned(),
        host_version: HOST_VERSION.to_owned(),
        engine: EngineInfo {
            state: EngineState::Starting,
            title: "正在启动串流引擎…".into(),
            details: "正在初始化本机 Sunshine 串流引擎与发现服务。".into(),
        },
        address: lan_address(),
        port: None,
        consent: None,
        privacy: PrivacyInfo {
            control: ControlKind::Busy,
            active: false,
            message: "macOS 暂不支持防窥虚拟屏；普通串流、跨网 P2P 和系统声音均可直接使用。".into(),
        },
        devices: None,
        update: UpdateInfo {
            state: UpdateState::Idle,
            text: "当前为 macOS 版本，请通过 GitHub Releases 获取新版本。".into(),
            progress: None,
            offer: None,
        },
        firewall_available: false,
        firewall_busy: false,
        report_busy: false,
    }
}

fn send_snapshot(client: &Option<Sender<ServerMsg>>, snapshot: &Snapshot) {
    if let Some(tx) = client {
        let _ = tx.send(ServerMsg::Snapshot {
            snapshot: Box::new(snapshot.clone()),
        });
    }
}

fn send_logs(tx: &Sender<ServerMsg>, log_path: &Path) {
    let Ok(mut file) = fs::File::open(log_path) else {
        let _ = tx.send(ServerMsg::Error {
            code: "logs".into(),
            message: "尚未生成串流引擎日志。".into(),
        });
        return;
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = len > LOG_TAIL;
    if truncated {
        let _ = file.seek(SeekFrom::Start(len - LOG_TAIL));
    }
    let mut bytes = Vec::new();
    if file.take(LOG_TAIL).read_to_end(&mut bytes).is_err() {
        let _ = tx.send(ServerMsg::Error {
            code: "logs".into(),
            message: "读取日志失败。".into(),
        });
        return;
    }
    let text = String::from_utf8_lossy(&bytes);
    send_chunked_text(tx, &text, |chunk, first, more| ServerMsg::Logs {
        text: chunk.to_owned(),
        truncated,
        first,
        more,
    });
}

fn send_licenses(tx: &Sender<ServerMsg>) {
    let text = load_notice_text();
    send_chunked_text(tx, &text, |chunk, first, more| ServerMsg::Licenses {
        text: chunk.to_owned(),
        first,
        more,
    });
}

fn load_notice_text() -> String {
    let mut candidates = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("NOTICE.txt"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("NOTICE.txt"));
                candidates.push(parent.join("Resources").join("NOTICE.txt"));
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("crates/host-windows/assets/NOTICE.txt"));
    }
    for path in candidates {
        if let Ok(text) = fs::read_to_string(&path) {
            return text;
        }
    }
    "FlashLink (GPL-3.0-only)\nIncludes Sunshine (GPL-3.0), libdatachannel (MPL-2.0), Mbed TLS (Apache-2.0 / GPL-2.0), and Flutter (BSD-3-Clause).\n".into()
}

fn send_chunked_text(
    tx: &Sender<ServerMsg>,
    text: &str,
    mut make: impl FnMut(&str, bool, bool) -> ServerMsg,
) {
    if text.is_empty() {
        let _ = tx.send(make("", true, false));
        return;
    }
    let mut start = 0;
    let mut first = true;
    while start < text.len() {
        let mut end = (start + CHUNK_BYTES).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        let more = end < text.len();
        let _ = tx.send(make(&text[start..end], first, more));
        first = false;
        start = end;
    }
}

fn engine_online_info(log_path: &Path) -> EngineInfo {
    let screen_missing = fs::read_to_string(log_path)
        .is_ok_and(|log| log.contains("No screen capture permission"));
    if screen_missing {
        EngineInfo {
            state: EngineState::Online,
            title: "已就绪（需授予屏幕录制权限）".into(),
            details: "请在「系统设置 → 隐私与安全性 → 屏幕录制 / 辅助功能」勾选 FlashLink 后点重启引擎。".into(),
        }
    } else {
        EngineInfo {
            state: EngineState::Online,
            title: "串流引擎已就绪".into(),
            details: "局域网与跨网已就绪，手机打开 FlashLink 即可发现并连接这台 Mac。".into(),
        }
    }
}

fn refresh_devices(engine: &RunningEngine) -> Result<Vec<DeviceInfo>, String> {
    engine.api.devices().map(|list| {
        list.into_iter()
            .map(|d| DeviceInfo {
                id: d.uuid,
                name: d.name,
                enabled: d.enabled,
            })
            .collect()
    })
}

fn run_bridge(options: Options) -> Result<(), String> {
    let (ui_port, ui_token) = resolve_ui_endpoint(&options)?;
    let directory = std::path::absolute(state_dir(options.state_dir.as_deref())?)
        .map_err(|e| format!("无法确定状态目录：{e}"))?;
    fs::create_dir_all(&directory)
        .map_err(|e| format!("无法创建状态目录 {}：{e}", directory.display()))?;
    let name = host_name();
    let ui_events = bind_ui_listener(ui_port, ui_token)
        .map_err(|e| format!("无法监听 UI 端口 127.0.0.1:{ui_port}：{e}"))?;

    let initial_ppid = unsafe { getppid() };
    let mut snapshot = initial_snapshot(&name, &directory);
    let mut client: Option<Sender<ServerMsg>> = None;
    let mut engine: Option<RunningEngine> = None;
    let mut pending_start: Option<PendingStart> = Some(PendingStart::spawn(
        options.clone(),
        directory.clone(),
        name.clone(),
    ));
    let mut next_ppid_check = Instant::now() + Duration::from_secs(1);

    loop {
        if STOP.load(Ordering::Acquire) {
            break;
        }
        if Instant::now() >= next_ppid_check {
            next_ppid_check = Instant::now() + Duration::from_secs(1);
            if initial_ppid > 1 && unsafe { getppid() } != initial_ppid {
                break;
            }
        }

        // Check async engine startup completion.
        if let Some(pending) = pending_start.as_ref() {
            match pending.rx.try_recv() {
                Ok(Ok(running)) => {
                    if let Some(mut p) = pending_start.take() {
                        if let Some(w) = p.worker.take() {
                            let _ = w.join();
                        }
                    }
                    snapshot.port = Some(running.base);
                    snapshot.address = lan_address();
                    snapshot.engine = engine_online_info(&running.log_path);
                    snapshot.devices = refresh_devices(&running).ok();
                    engine = Some(running);
                    send_snapshot(&client, &snapshot);
                }
                Ok(Err(err)) => {
                    if let Some(mut p) = pending_start.take() {
                        if let Some(w) = p.worker.take() {
                            let _ = w.join();
                        }
                    }
                    snapshot.engine = EngineInfo {
                        state: EngineState::Failed,
                        title: "串流引擎启动失败".into(),
                        details: err,
                    };
                    snapshot.port = None;
                    snapshot.consent = None;
                    send_snapshot(&client, &snapshot);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    pending_start = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        // Process incoming UI events.
        let mut quit_requested = false;
        for event in ui_events.try_iter() {
            match event {
                BridgeEvent::Connected(tx) => {
                    let _ = tx.send(ServerMsg::Welcome {
                        protocol: PROTOCOL,
                        snapshot: Box::new(snapshot.clone()),
                    });
                    client = Some(tx);
                }
                BridgeEvent::Disconnected => {
                    client = None;
                }
                BridgeEvent::Command(cmd) => match cmd {
                    ClientMsg::Hello { .. } | ClientMsg::WindowVisibility { .. } => {}
                    ClientMsg::RequestSnapshot => send_snapshot(&client, &snapshot),
                    ClientMsg::ListDevices => {
                        if let Some(running) = engine.as_ref() {
                            match refresh_devices(running) {
                                Ok(devices) => {
                                    snapshot.devices = Some(devices.clone());
                                    if let Some(tx) = &client {
                                        let _ = tx.send(ServerMsg::Devices { devices });
                                    }
                                }
                                Err(message) => {
                                    if let Some(tx) = &client {
                                        let _ = tx.send(ServerMsg::Error {
                                            code: "devices".into(),
                                            message,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    ClientMsg::RevokeDevice { id } => {
                        if let Some(running) = engine.as_ref() {
                            match running.api.revoke(&id) {
                                Ok(()) => {
                                    if let Ok(devices) = refresh_devices(running) {
                                        snapshot.devices = Some(devices.clone());
                                        if let Some(tx) = &client {
                                            let _ = tx.send(ServerMsg::Devices { devices });
                                        }
                                    }
                                    send_snapshot(&client, &snapshot);
                                }
                                Err(message) => {
                                    if let Some(tx) = &client {
                                        let _ = tx.send(ServerMsg::Error {
                                            code: "revoke".into(),
                                            message,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    ClientMsg::RespondConsent { id, allow } => {
                        if let Some(running) = engine.as_mut() {
                            if running.pairing.as_ref().is_some_and(|p| p.id == id) {
                                let active = running.pairing.take().unwrap();
                                snapshot.consent = None;
                                let valid = Instant::now() < active.deadline;
                                let resp = if allow && valid {
                                    running.api.respond(
                                        &active.id,
                                        Some((
                                            active.approval.pin.as_str(),
                                            active.approval.name.as_str(),
                                        )),
                                    )
                                } else {
                                    running.api.respond(&active.id, None)
                                };
                                if let Err(message) = resp {
                                    if let Some(tx) = &client {
                                        let _ = tx.send(ServerMsg::Error {
                                            code: "consent".into(),
                                            message,
                                        });
                                    }
                                } else if allow && valid {
                                    if let Ok(devices) = refresh_devices(running) {
                                        snapshot.devices = Some(devices);
                                    }
                                }
                                send_snapshot(&client, &snapshot);
                            }
                        }
                    }
                    ClientMsg::ImportSignaling { profile, activate } => {
                        let input = (!profile.trim().is_empty()).then_some(profile.as_str());
                        match SignalSettings::save(&directory, input, activate) {
                            Ok(()) => {
                                snapshot.signaling = Some(SignalSettings::load(&directory));
                                if let Some(running) = engine.as_mut() {
                                    drop(running.wan_host.take());
                                    let (wan_tx, wan_rx) = mpsc::channel();
                                    running.wan_rx = wan_rx;
                                    running.wan_host = wan::Host::start(
                                        &directory,
                                        &running.engine_path,
                                        running.base,
                                        running.nearby.session_controls.clone(),
                                        options.wan_bridge.as_deref(),
                                        move |status| {
                                            let _ = wan_tx.send(status);
                                        },
                                    );
                                }
                                send_snapshot(&client, &snapshot);
                            }
                            Err(e) => {
                                if let Some(tx) = &client {
                                    let _ = tx.send(ServerMsg::Error {
                                        code: "signaling".into(),
                                        message: format!("无法设置跨网信令服务器：{e}"),
                                    });
                                }
                            }
                        }
                    }
                    ClientMsg::RestoreSignaling => {
                        match SignalSettings::save(&directory, None, false) {
                            Ok(()) => {
                                snapshot.signaling = Some(SignalSettings::load(&directory));
                                if let Some(running) = engine.as_mut() {
                                    drop(running.wan_host.take());
                                    let (wan_tx, wan_rx) = mpsc::channel();
                                    running.wan_rx = wan_rx;
                                    running.wan_host = wan::Host::start(
                                        &directory,
                                        &running.engine_path,
                                        running.base,
                                        running.nearby.session_controls.clone(),
                                        options.wan_bridge.as_deref(),
                                        move |status| {
                                            let _ = wan_tx.send(status);
                                        },
                                    );
                                }
                                send_snapshot(&client, &snapshot);
                            }
                            Err(e) => {
                                if let Some(tx) = &client {
                                    let _ = tx.send(ServerMsg::Error {
                                        code: "signaling".into(),
                                        message: format!("恢复官方信令失败：{e}"),
                                    });
                                }
                            }
                        }
                    }
                    ClientMsg::RequestLogs => {
                        let log_path = engine
                            .as_ref()
                            .map(|e| e.log_path.clone())
                            .unwrap_or_else(|| directory.join("flashlink-sunshine.log"));
                        if let Some(tx) = &client {
                            send_logs(tx, &log_path);
                        }
                    }
                    ClientMsg::RequestLicenses => {
                        if let Some(tx) = &client {
                            send_licenses(tx);
                        }
                    }
                    ClientMsg::TogglePrivacy | ClientMsg::RestoreDisplay => {
                        if let Some(tx) = &client {
                            let _ = tx.send(ServerMsg::Error {
                                code: "privacy".into(),
                                message: "macOS 暂不支持防窥虚拟屏。".into(),
                            });
                        }
                    }
                    ClientMsg::ConfigureFirewall => {
                        if let Some(tx) = &client {
                            let _ = tx.send(ServerMsg::FirewallResult {
                                message: "macOS 无需 Windows 防火墙配置；如开启了系统防火墙，请在系统设置中允许 FlashLink。".into(),
                            });
                        }
                    }
                    ClientMsg::ExportReport => {
                        if let Some(tx) = &client {
                            let _ = tx.send(ServerMsg::ReportResult {
                                ok: false,
                                message: format!("日志位于：{}", directory.join("flashlink-sunshine.log").display()),
                            });
                        }
                    }
                    ClientMsg::CheckUpdate | ClientMsg::RespondUpdate { .. } => {
                        if let Some(tx) = &client {
                            let _ = tx.send(ServerMsg::UpdateNotice {
                                message: "macOS 版本请前往 GitHub Releases 检查更新。".into(),
                            });
                        }
                    }
                    ClientMsg::StopEngine => {
                        pending_start = None;
                        drop(engine.take());
                        snapshot.engine = EngineInfo {
                            state: EngineState::Stopped,
                            title: "串流引擎已停止".into(),
                            details: "点击「重新启动引擎」即可恢复手机发现与连接。".into(),
                        };
                        snapshot.port = None;
                        snapshot.consent = None;
                        snapshot.wan = None;
                        send_snapshot(&client, &snapshot);
                    }
                    ClientMsg::RestartEngine => {
                        drop(pending_start.take());
                        drop(engine.take());
                        snapshot.engine = EngineInfo {
                            state: EngineState::Starting,
                            title: "正在重启串流引擎…".into(),
                            details: "正在重新启动本机 Sunshine 引擎并重新检测权限。".into(),
                        };
                        snapshot.port = None;
                        snapshot.consent = None;
                        snapshot.wan = None;
                        send_snapshot(&client, &snapshot);
                        pending_start = Some(PendingStart::spawn(
                            options.clone(),
                            directory.clone(),
                            name.clone(),
                        ));
                    }
                    ClientMsg::QuitHost => {
                        STOP.store(true, Ordering::Release);
                        if let Some(tx) = &client {
                            let _ = tx.send(ServerMsg::Quit);
                        }
                        quit_requested = true;
                        break;
                    }
                },
            }
        }
        if quit_requested {
            break;
        }

        // Tick running engine: WAN status, control replies, pairing poll, child health.
        let mut engine_crashed: Option<String> = None;
        if let Some(running) = engine.as_mut() {
            let mut changed = false;
            for status in running.wan_rx.try_iter() {
                if snapshot.wan != Some(status) {
                    snapshot.wan = Some(status);
                    changed = true;
                }
            }
            for request in running.nearby.control_requests() {
                let reply = match request.op {
                    StreamOp::Privacy(_) => "PRIVACY/1 UNAVAILABLE macOS 暂不支持防窥模式\n",
                    StreamOp::Displays(_) => "DISPLAYS/1 UNAVAILABLE\n",
                };
                let _ = request.reply.send(reply.into());
            }
            if Instant::now() >= running.next_pending {
                running.next_pending = Instant::now() + Duration::from_millis(650);
                match running.api.pending() {
                    Ok(pending) => {
                        running.api_failures = 0;
                        if let Some(active) = running.pairing.as_ref() {
                            let still_present = pending.iter().any(|p| p.id == active.id);
                            if !still_present || Instant::now() >= active.deadline {
                                if still_present {
                                    let _ = running.api.respond(&active.id, None);
                                }
                                running.pairing = None;
                                snapshot.consent = None;
                                changed = true;
                            }
                        }
                        if running.pairing.is_none() {
                            for p in pending {
                                if let Some(approval) =
                                    running.nearby.take_request(p.address, &p.name)
                                {
                                    snapshot.consent = Some(ConsentRequest {
                                        id: p.id.clone(),
                                        name: approval.name.clone(),
                                        address: p.address.to_string(),
                                        code: approval.code.clone(),
                                    });
                                    running.pairing = Some(ActivePairing {
                                        id: p.id,
                                        approval,
                                        deadline: Instant::now() + PAIRING_TIMEOUT,
                                    });
                                    if let Some(tx) = &client {
                                        let _ = tx.send(ServerMsg::ShowWindow);
                                    }
                                    changed = true;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        running.api_failures += 1;
                        if running.api_failures >= 3 {
                            engine_crashed = Some(format!("无法与本机 Sunshine 管理接口通信：{e}"));
                        }
                    }
                }
            }
            if Instant::now() >= running.next_child_check {
                running.next_child_check = Instant::now() + Duration::from_secs(1);
                if let Ok(Some(status)) = running.sunshine.try_wait() {
                    engine_crashed = Some(format!("Sunshine 串流引擎已退出（{status}）。"));
                }
            }
            if changed {
                send_snapshot(&client, &snapshot);
            }
        }

        if let Some(reason) = engine_crashed {
            drop(engine.take());
            snapshot.engine = EngineInfo {
                state: EngineState::Failed,
                title: "串流引擎已停止".into(),
                details: reason,
            };
            snapshot.port = None;
            snapshot.consent = None;
            snapshot.wan = None;
            send_snapshot(&client, &snapshot);
        }

        thread::sleep(Duration::from_millis(40));
    }

    STOP.store(true, Ordering::Release);
    drop(pending_start);
    drop(engine);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison_requires_exact_match() {
        assert!(token_matches("abc123", "abc123"));
        assert!(!token_matches("abc123", "abc124"));
        assert!(!token_matches("abc123", "abc12"));
    }

    #[test]
    fn chunked_text_preserves_utf8_boundaries() {
        let (tx, rx) = mpsc::channel();
        let text = "中文日志".repeat(12_000);
        send_chunked_text(&tx, &text, |chunk, first, more| ServerMsg::Logs {
            text: chunk.to_owned(),
            truncated: false,
            first,
            more,
        });
        drop(tx);
        let frames: Vec<ServerMsg> = rx.iter().collect();
        assert!(frames.len() >= 2);
        let mut rebuilt = String::new();
        for (i, frame) in frames.iter().enumerate() {
            let ServerMsg::Logs {
                text: part,
                first,
                more,
                ..
            } = frame
            else {
                panic!("expected logs frame");
            };
            assert_eq!(*first, i == 0);
            assert_eq!(*more, i + 1 < frames.len());
            assert!(part.len() <= CHUNK_BYTES);
            rebuilt.push_str(part);
        }
        assert_eq!(rebuilt, text);
    }

    #[test]
    fn ui_listener_rejects_wrong_token_and_accepts_valid_hello() {
        let probe = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let rx = bind_ui_listener(port, "valid-secret".into()).unwrap();

        // Wrong token must be rejected without emitting Connected.
        let mut bad = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).unwrap();
        bad.write_all(b"{\"type\":\"hello\",\"token\":\"wrong\",\"protocol\":1}\n")
            .unwrap();
        let mut reply = String::new();
        let _ = bad.read_to_string(&mut reply);
        assert!(reply.is_empty());

        // Valid token must emit Connected and accept commands.
        let mut good = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).unwrap();
        good.write_all(b"{\"type\":\"hello\",\"token\":\"valid-secret\",\"protocol\":1}\n")
            .unwrap();
        good.write_all(b"{\"type\":\"quit_host\"}\n").unwrap();
        let mut got_connected = false;
        let mut got_quit = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !(got_connected && got_quit) {
            if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
                match ev {
                    BridgeEvent::Connected(_) => got_connected = true,
                    BridgeEvent::Command(ClientMsg::QuitHost) => got_quit = true,
                    _ => {}
                }
            }
        }
        assert!(got_connected && got_quit);
    }
}
