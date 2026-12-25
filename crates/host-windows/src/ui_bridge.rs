//! Loopback NDJSON bridge between the Rust host backend and the Flutter desktop UI.
//!
//! One JSON object per line, tagged by `type`. The UI process learns the listening port and a
//! one-time token from its environment and must authenticate with `hello` before anything else.
use crate::{
    host_update::{Client as Updater, Notice, Prompt},
    lan_diagnostics::{Monitor, Target},
    privacy_time::Desktop,
    service::{Action, Event, GamepadControl, PrivacyControl},
    windows_job::KillOnClose,
    Options,
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub use flashlink_host_core::ui_protocol::{
    ClientMsg, ConsentRequest, ControlKind, DeviceInfo, EngineInfo, EngineState, GamepadInfo,
    GamepadKind, OfferInfo, PrivacyInfo, ServerMsg, Snapshot, UpdateInfo, UpdateProgress,
    UpdateState, ENV_FRONTEND, ENV_PORT, ENV_TOKEN, MAX_LINE, PROTOCOL,
};
const LOG_TAIL: u64 = 256 * 1024;
const NOTICE_LIMIT: u64 = 16 * 1024 * 1024; // Same upper bound as the bundle footer.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// Backend view of the host, folded from service events and rendered as snapshots.
pub struct State {
    signaling: Option<crate::wan_http::SignalSettings>,
    wan: Option<crate::wan::Status>,
    wan_pair: Option<crate::wan::WanPairInfo>,
    host_enabled: bool,
    client: Option<crate::client::ClientSnapshot>,
    host_name: String,
    engine: EngineInfo,
    address: Option<String>,
    port: Option<u16>,
    engine_process: Option<EngineProcess>,
    consent: Option<ConsentRequest>,
    privacy: PrivacyInfo,
    gamepad: GamepadInfo,
    devices: Option<Vec<DeviceInfo>>,
    update: UpdateInfo,
    firewall_busy: bool,
    report_busy: bool,
    dirty: bool,
}

struct EngineProcess {
    exe: PathBuf,
    pid: u32,
    system: bool,
}

fn idle_update() -> UpdateInfo {
    UpdateInfo {
        state: UpdateState::Idle,
        text: String::new(),
        progress: None,
        offer: None,
    }
}

fn busy_privacy(message: &str) -> PrivacyInfo {
    PrivacyInfo {
        control: ControlKind::Busy,
        active: false,
        message: message.into(),
        can_enable: false,
        condition: None,
    }
}

fn busy_gamepad(message: &str) -> GamepadInfo {
    GamepadInfo {
        control: GamepadKind::Busy,
        message: message.into(),
    }
}

fn engine_info(state: EngineState, title: &str, details: &str) -> EngineInfo {
    EngineInfo {
        state,
        title: title.into(),
        details: details.into(),
    }
}

impl State {
    /// Resolve the preference before the first panel snapshot, even if the panel
    /// never completes the handshake and we fall back to the native window.
    pub fn for_profile(dir: &Path) -> Self {
        let mut state = Self::new(host_name());
        state.host_enabled = load_host_enabled(dir);
        if !state.host_enabled {
            state.stopped();
        }
        state
    }

    fn new(host_name: String) -> Self {
        Self {
            signaling: None,
            wan: None,
            wan_pair: None,
            host_enabled: true,
            client: None,
            host_name,
            engine: engine_info(
                EngineState::Starting,
                "正在启动串流引擎…",
                "正在检查本机端口和连接身份，请保持桌面解锁。",
            ),
            address: None,
            port: None,
            engine_process: None,
            consent: None,
            privacy: busy_privacy("防窥模式默认关闭。开启后，桌面只在已连接的远程设备上显示。"),
            gamepad: busy_gamepad("正在检查虚拟手柄驱动…"),
            devices: None,
            update: idle_update(),
            firewall_busy: false,
            report_busy: false,
            dirty: true,
        }
    }

    pub fn save_host_mode(&mut self, dir: &Path, enabled: bool) -> Result<(), String> {
        save_host_enabled(dir, enabled).map_err(|e| e.to_string())?;
        self.host_enabled = enabled;
        Ok(())
    }

    pub fn start_if_enabled(
        &self,
        start: impl FnOnce() -> (mpsc::Sender<Action>, thread::JoinHandle<()>),
    ) -> (mpsc::Sender<Action>, Option<thread::JoinHandle<()>>) {
        if self.host_enabled {
            let (commands, worker) = start();
            (commands, Some(worker))
        } else {
            // Keep the UI loop alive with a disconnected command channel.
            (mpsc::channel().0, None)
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            signaling: self.signaling.clone(),
            wan: self.wan,
            wan_pair: self.wan_pair.clone(),
            host_enabled: self.host_enabled,
            client: self.client.clone(),
            host_name: self.host_name.clone(),
            host_version: flashlink_update::WINDOWS_VERSION.to_string(),
            engine: self.engine.clone(),
            address: self.address.clone(),
            port: self.port,
            consent: self.consent.clone(),
            privacy: self.privacy.clone(),
            gamepad: self.gamepad.clone(),
            devices: self.devices.clone(),
            update: self.update.clone(),
            firewall_available: self.engine_process.is_some(),
            firewall_busy: self.firewall_busy,
            report_busy: self.report_busy,
        }
    }

    pub fn take_snapshot(&mut self) -> Option<Snapshot> {
        std::mem::take(&mut self.dirty).then(|| self.snapshot())
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_online(&self) -> bool {
        self.engine.state == EngineState::Online
    }

    pub fn consent_id(&self) -> Option<&str> {
        self.consent.as_ref().map(|c| c.id.as_str())
    }

    pub fn privacy_control(&self) -> ControlKind {
        self.privacy.control
    }

    pub fn engine_target(&self) -> Option<(PathBuf, u16)> {
        Some((self.engine_process.as_ref()?.exe.clone(), self.port?))
    }

    pub fn set_update(&mut self, update: UpdateInfo) {
        if self.update != update {
            self.update = update;
            self.dirty = true;
        }
    }

    pub fn set_firewall_busy(&mut self, busy: bool) {
        self.firewall_busy = busy;
        self.dirty = true;
    }

    pub fn set_report_busy(&mut self, busy: bool) {
        self.report_busy = busy;
        self.dirty = true;
    }

    /// Reset to the starting phase before the engine worker is launched again.
    pub fn restarting(&mut self) {
        self.wan = None;
        self.wan_pair = None;
        self.engine = engine_info(
            EngineState::Starting,
            "正在启动串流引擎…",
            "正在检查端口与本机身份。",
        );
        self.engine_process = None;
        self.port = None;
        self.consent = None;
        self.privacy = busy_privacy("正在准备内置防窥功能。");
        self.gamepad = busy_gamepad("正在检查虚拟手柄驱动…");
        self.dirty = true;
    }

    pub fn stopped(&mut self) {
        self.wan = None;
        self.wan_pair = None;
        self.engine = if self.host_enabled {
            engine_info(
                EngineState::Stopped,
                "串流引擎已停止",
                "点击“重新启动”后，其他设备即可再次发现并连接这台电脑。",
            )
        } else {
            engine_info(
                EngineState::Stopped,
                "已关闭本机被控模式",
                "当前仅作为控制端使用，未运行本机 Sunshine 引擎。开启「允许其他设备连接本机」后可恢复被控。",
            )
        };
        self.engine_process = None;
        self.port = None;
        self.consent = None;
        self.privacy = busy_privacy("串流引擎已停止，防窥模式不可用。");
        self.gamepad = busy_gamepad("串流引擎已停止，手柄转发不可用。");
        self.dirty = true;
    }

    pub fn set_client(&mut self, snapshot: crate::client::ClientSnapshot) {
        if self.client.as_ref() != Some(&snapshot) {
            self.client = Some(snapshot);
            self.dirty = true;
        }
    }

    /// Fold one service event into the state. Returns messages that must go out directly.
    pub fn apply(&mut self, event: &Event) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        match event {
            Event::Wan(status) => self.wan = Some(*status),
            Event::WanPair(pair) => self.wan_pair = pair.clone(),
            Event::UpdateIdle(_) | Event::StoppedForUpdate => return out,
            Event::Paused(desktop) => {
                let (title, details, note) = match desktop {
                    Desktop::Recovering => (
                        "正在恢复显示",
                        "恢复原显示配置后，主机会在桌面可用时自动上线。如果 Windows 暂时拒绝恢复，可在本机解锁后通过“本机恢复显示”确认。",
                        "正在恢复实体屏，请等待恢复完成。",
                    ),
                    Desktop::Locked => (
                        "等待本机解锁",
                        "Windows 已锁定。请在这台电脑上解锁后再连接。",
                        "请在本机解锁 Windows 后使用防窥模式。",
                    ),
                    Desktop::Unknown => (
                        "正在确认 Windows 桌面状态",
                        "确认当前用户的桌面已解锁后，主机会自动恢复连接。",
                        "请在本机解锁 Windows 后使用防窥模式。",
                    ),
                    Desktop::Ready => return out,
                };
                self.engine = engine_info(EngineState::Paused, title, details);
                self.wan = None;
                self.engine_process = None;
                self.consent = None;
                self.privacy = busy_privacy(note);
            }
            Event::Privacy(control, text) => {
                self.privacy = PrivacyInfo {
                    control: match control {
                        PrivacyControl::Install => ControlKind::Install,
                        PrivacyControl::Enable => ControlKind::Enable,
                        PrivacyControl::Disable => ControlKind::Disable,
                        PrivacyControl::Busy => ControlKind::Busy,
                    },
                    active: *control == PrivacyControl::Disable,
                    message: text.clone(),
                    // Wait for a verified viewer before allowing a new activation.
                    can_enable: false,
                    condition: None,
                };
            }
            Event::PrivacyAvailability {
                can_enable,
                condition,
            } => {
                // A periodic update must never erase a recovery warning or change a
                // pending, setup or disable action into a new enable request.
                if matches!(
                    self.privacy.control,
                    ControlKind::Enable | ControlKind::Install
                ) {
                    self.privacy.can_enable =
                        *can_enable && self.privacy.control == ControlKind::Enable;
                    self.privacy.condition = Some(condition.clone());
                }
            }
            Event::Gamepad(control, text) => {
                self.gamepad = GamepadInfo {
                    control: match control {
                        GamepadControl::Ready => GamepadKind::Ready,
                        GamepadControl::Install => GamepadKind::Install,
                        GamepadControl::Busy => GamepadKind::Busy,
                    },
                    message: text.clone(),
                };
            }
            Event::Devices(Ok(devices)) => {
                let list: Vec<DeviceInfo> = devices
                    .iter()
                    .map(|d| DeviceInfo {
                        id: d.uuid.clone(),
                        name: d.name.clone(),
                        enabled: d.enabled,
                    })
                    .collect();
                self.devices = Some(list.clone());
                out.push(ServerMsg::Devices { devices: list });
            }
            Event::Devices(Err(error)) => out.push(ServerMsg::Error {
                code: "devices".into(),
                message: error.clone(),
            }),
            Event::Status(text) => self.engine.title = text.clone(),
            Event::Online {
                base,
                exe,
                address,
                engine_pid,
                system_engine,
            } => {
                self.engine = engine_info(
                    EngineState::Online,
                    "已就绪，等待设备连接",
                    "首次连接时，请核对两端的确认码，确认一致后再允许连接。",
                );
                self.address = Some(address.clone());
                self.port = Some(*base);
                self.engine_process = Some(EngineProcess {
                    exe: exe.clone(),
                    pid: *engine_pid,
                    system: *system_engine,
                });
            }
            Event::Ask {
                id,
                name,
                address,
                code,
            } => {
                self.consent = Some(ConsentRequest {
                    id: id.clone(),
                    name: name.clone(),
                    address: address.clone(),
                    code: code.clone(),
                });
                out.push(ServerMsg::ShowWindow);
            }
            Event::Dismiss => self.consent = None,
            Event::Failed(text) => {
                self.wan = None;
                self.engine = engine_info(EngineState::Failed, "主机未就绪", text);
                self.engine_process = None;
                self.port = None;
                self.consent = None;
                self.privacy = busy_privacy("主机未就绪。请先重新启动串流引擎。");
                self.gamepad = busy_gamepad("主机未就绪。请先重新启动串流引擎。");
            }
        }
        self.dirty = true;
        out
    }
}

/// Prefer the developer override, then the bundled release UI, then a loose developer build.
pub fn frontend_path() -> Option<PathBuf> {
    if env::var_os(ENV_FRONTEND).is_none_or(|p| p.is_empty()) {
        match crate::bundle::prepare_ui() {
            Ok(Some(runner)) => return Some(runner),
            Ok(None) => {}
            Err(error) => {
                crate::gui::notice(&format!(
                    "无法准备 Flutter 控制面板，将使用基础界面。\n{error}"
                ));
                return None;
            }
        }
    }
    resolve_frontend(
        env::var_os(ENV_FRONTEND),
        env::current_exe().ok().as_deref(),
    )
}

fn resolve_frontend(over: Option<OsString>, exe: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = over.filter(|p| !p.is_empty()).map(PathBuf::from) {
        return path.is_file().then_some(path);
    }
    let path = exe?.parent()?.join("ui").join("flashlink_host.exe");
    path.is_file().then_some(path)
}

/// A fresh 192-bit hex token shared only with the UI process we launch.
pub fn new_token() -> Result<String, String> {
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|e| format!("生成界面桥接密钥失败：{e}"))?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare without an early exit so the check does not leak how many leading bytes matched.
pub fn token_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The Flutter UI child process. The kill-on-close job ends it if the host dies without `quit`.
pub struct Frontend {
    child: Child,
    _job: KillOnClose,
}

impl Frontend {
    pub fn spawn(exe: &Path, port: u16, token: &str, setup: bool) -> Result<Self, String> {
        let job = KillOnClose::new().map_err(|e| format!("创建界面进程管理器失败：{e}"))?;
        let mut command = Command::new(exe);
        command
            .env_remove("FLASHLINK_SETUP")
            .env_remove("FLASHLINK_TRAY")
            .env_remove("FLASHLINK_DATA_ROOT");
        if setup {
            command.env("FLASHLINK_SETUP", "1");
        } else {
            if crate::setup::tray_start() {
                command.env("FLASHLINK_TRAY", "1");
            }
            if let Some(root) = crate::setup::installed_root() {
                command.env("FLASHLINK_DATA_ROOT", root);
            }
        }
        command
            .env(ENV_PORT, port.to_string())
            .env(ENV_TOKEN, token)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = exe.parent() {
            command.current_dir(dir);
        }
        let mut child = command.spawn().map_err(|e| format!("启动界面失败：{e}"))?;
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("无法管理界面进程：{e}"));
        }
        Ok(Self { child, _job: job })
    }

    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Wait for the UI to leave after `quit`, then force it down when the grace period ends.
    pub fn finish(&mut self, grace: Duration) {
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if self.exited() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A connected, authenticated UI. Only the host loop writes; a reader thread feeds `inbox`.
pub struct Bridge {
    writer: TcpStream,
    inbox: mpsc::Receiver<ClientMsg>,
    closed: Arc<AtomicBool>,
}

/// The reader publishes a document only after its last frame. Split on UTF-8
/// boundaries and budget six wire bytes per input byte for JSON escaping.
fn write_message(writer: &mut impl Write, msg: &ServerMsg) -> std::io::Result<()> {
    let (kind, text, truncated) = match msg {
        ServerMsg::Logs { text, truncated } => ("logs", text, *truncated),
        ServerMsg::Licenses { text } => ("licenses", text, false),
        _ => {
            writer.write_all(&serde_json::to_vec(msg)?)?;
            return writer.write_all(b"\n");
        }
    };
    const TEXT_BYTES: usize = (MAX_LINE as usize - 128) / 6;
    let mut remaining = text.as_str();
    let mut first = true;
    loop {
        let mut end = remaining.len().min(TEXT_BYTES);
        while !remaining.is_char_boundary(end) {
            end -= 1;
        }
        let (part, rest) = remaining.split_at(end);
        let frame = serde_json::json!({
            "type": kind, "text": part, "truncated": truncated, "first": first, "more": !rest.is_empty()
        });
        writer.write_all(&serde_json::to_vec(&frame)?)?;
        writer.write_all(b"\n")?;
        if rest.is_empty() {
            return Ok(());
        }
        remaining = rest;
        first = false;
    }
}

pub fn decode(line: &str) -> Result<ClientMsg, String> {
    serde_json::from_str(line.trim()).map_err(|e| format!("无效的界面消息：{e}"))
}

/// The first line from the UI must be `hello` with the one-time token and our protocol version.
pub fn check_hello(expected: &str, line: &str) -> Result<(), String> {
    match decode(line)? {
        ClientMsg::Hello { token, .. } if !token_matches(expected, &token) => {
            Err("界面密钥不正确".into())
        }
        ClientMsg::Hello { protocol, .. } if protocol != PROTOCOL => {
            Err(format!("界面协议版本 {protocol} 不受支持"))
        }
        ClientMsg::Hello { .. } => Ok(()),
        _ => Err("界面必须先发送 hello".into()),
    }
}

/// Read one complete line of at most `MAX_LINE` bytes; EOF, errors and oversize lines yield `None`.
pub(crate) fn next_line(reader: &mut BufReader<TcpStream>, line: &mut String) -> Option<()> {
    line.clear();
    let n = reader.by_ref().take(MAX_LINE).read_line(line).ok()?;
    (n > 0 && line.ends_with('\n')).then_some(())
}

pub(crate) fn accept_ui(
    listener: &TcpListener,
    frontend: &mut Frontend,
) -> Result<TcpStream, String> {
    let deadline = Instant::now() + HANDSHAKE;
    loop {
        match listener.accept() {
            Ok((stream, peer)) if peer.ip().is_loopback() => return Ok(stream),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        if frontend.exited() {
            return Err("界面进程在握手前已退出".into());
        }
        if Instant::now() >= deadline {
            return Err("界面握手超时".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

impl Bridge {
    /// Complete the `hello` handshake on an accepted loopback stream and start the reader thread.
    fn from_stream(
        stream: TcpStream,
        token: &str,
        welcome: Snapshot,
        handshake: Duration,
    ) -> Result<Self, String> {
        let text = |e: std::io::Error| e.to_string();
        // Windows accepted sockets inherit the listener's non-blocking mode.
        stream.set_nonblocking(false).map_err(text)?;
        stream.set_nodelay(true).map_err(text)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(text)?;
        // Set and clear the handshake read timeout on the cloned reader socket itself: on Windows
        // `try_clone()` duplicates the Winsock handle with its own SO_RCVTIMEO, so clearing the
        // timeout on `stream` would leave `reader` timing out every 10 seconds when the UI is idle.
        let mut reader = BufReader::new(stream.try_clone().map_err(text)?);
        reader
            .get_ref()
            .set_read_timeout(Some(handshake))
            .map_err(text)?;
        let mut line = String::new();
        next_line(&mut reader, &mut line).ok_or("界面未完成握手")?;
        check_hello(token, &line)?;
        reader.get_ref().set_read_timeout(None).map_err(text)?;
        let (tx, inbox) = mpsc::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        thread::spawn(move || {
            let mut line = String::new();
            while next_line(&mut reader, &mut line).is_some() {
                match decode(&line) {
                    Ok(ClientMsg::Hello { .. }) | Err(_) => {}
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                }
            }
            flag.store(true, Ordering::SeqCst);
        });
        let mut bridge = Self {
            writer: stream,
            inbox,
            closed,
        };
        let hello = ServerMsg::Welcome {
            protocol: PROTOCOL,
            snapshot: Box::new(welcome),
        };
        if !bridge.send(&hello) {
            return Err("无法向界面发送初始状态".into());
        }
        Ok(bridge)
    }

    /// Bind a loopback port, launch the UI and complete the handshake, or fail so the caller can fall back.
    pub fn start(exe: &Path, welcome: Snapshot) -> Result<(Self, Frontend), String> {
        let text = |e: std::io::Error| e.to_string();
        let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
        listener.set_nonblocking(true).map_err(text)?;
        let port = listener.local_addr().map_err(text)?.port();
        let token = new_token()?;
        let mut frontend = Frontend::spawn(exe, port, &token, false)?;
        let stream = accept_ui(&listener, &mut frontend)?;
        drop(listener);
        let bridge = Self::from_stream(stream, &token, welcome, HANDSHAKE)?;
        Ok((bridge, frontend))
    }

    pub fn send(&mut self, msg: &ServerMsg) -> bool {
        let sent = write_message(&mut self.writer, msg).and_then(|_| self.writer.flush());
        if sent.is_err() {
            self.closed.store(true, Ordering::SeqCst);
        }
        sent.is_ok()
    }

    pub fn recv(&self) -> Vec<ClientMsg> {
        self.inbox.try_iter().collect()
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Ask the UI to exit, then drop the connection.
    pub fn shutdown(&mut self) {
        self.send(&ServerMsg::Quit);
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

const LOG_NAME: &str = "flashlink-sunshine.log";
pub(crate) const NO_LOG: &str = "本次启动尚未生成串流引擎日志。请查看主控台中的错误信息。";
const LICENSE_FALLBACK: &str = "FlashLink 采用 GNU GPL 第 3 版（GPL-3.0-only）。第三方组件的许可证和源码地址见发行包内的开源声明。";

/// Last `max` bytes of a text file, cut after a newline so no partial line leads.
pub fn read_tail(path: &Path, max: u64) -> std::io::Result<(String, bool)> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > max;
    if truncated {
        file.seek(SeekFrom::Start(len - max))?;
    }
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    if let Some(newline) = bytes.iter().position(|b| *b == b'\n').filter(|_| truncated) {
        bytes.drain(..=newline);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

fn read_head(path: &Path, max: u64) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(max)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn logs_message(profile_dir: &Path) -> ServerMsg {
    match read_tail(&profile_dir.join(LOG_NAME), LOG_TAIL) {
        Ok((text, truncated)) => ServerMsg::Logs {
            text: crate::wan_http::redact_builtin_endpoints(text),
            truncated,
        },
        Err(_) => ServerMsg::Logs {
            text: NO_LOG.into(),
            truncated: false,
        },
    }
}

/// Open-source notices shipped beside the host exe, or the GPL summary when none is present.
pub fn licenses_message(exe: Option<&Path>) -> ServerMsg {
    let dir = exe.and_then(Path::parent);
    let text = ["OpenSourceNotices.txt", "NOTICE.txt"]
        .iter()
        .filter_map(|name| dir.map(|d| d.join(name)))
        .find(|path| path.is_file())
        .and_then(|path| read_head(&path, NOTICE_LIMIT))
        .unwrap_or_else(|| LICENSE_FALLBACK.into());
    ServerMsg::Licenses { text }
}

pub fn host_name() -> String {
    env::var("COMPUTERNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "FlashLink PC".into())
}

/// Routes updater interactions to the UI; offers are answered later by `respond_update`.
struct UiPrompt {
    visible: bool,
    out: Vec<ServerMsg>,
}

impl Prompt for UiPrompt {
    fn visible(&self) -> bool {
        self.visible
    }

    fn show(&mut self, notice: Notice) -> Option<bool> {
        self.out.push(match notice {
            Notice::Info(message) => ServerMsg::UpdateNotice { message },
            Notice::Offer {
                from,
                version,
                notes,
            } => ServerMsg::UpdateOffer {
                from,
                version,
                notes,
            },
        });
        None
    }
}

const HOST_MODE_FILE: &str = "host-mode.json";

#[derive(Serialize, Deserialize)]
struct HostModePref {
    host_enabled: bool,
}

pub(crate) fn load_host_enabled(dir: &Path) -> bool {
    match fs::read(dir.join(HOST_MODE_FILE)) {
        Ok(bytes) => serde_json::from_slice::<HostModePref>(&bytes).is_ok_and(|p| p.host_enabled),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

fn save_host_enabled(dir: &Path, enabled: bool) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec(&HostModePref {
        host_enabled: enabled,
    })?;
    crate::client::store::atomic_write(&dir.join(HOST_MODE_FILE), &bytes)
}

/// The host owns its engine, client controller, and update state independently of the optional control panel.
pub struct Session {
    options: Options,
    state: State,
    bridge: Option<Bridge>,
    frontend: Option<Frontend>,
    commands: mpsc::Sender<Action>,
    worker: Option<thread::JoinHandle<()>>,
    event_tx: mpsc::Sender<Event>,
    events: mpsc::Receiver<Event>,
    client: crate::client::ClientManager,
    client_rx: mpsc::Receiver<()>,
    updater: Updater,
    offer: Option<OfferInfo>,
    update_idle: bool,
    next_idle_probe: Instant,
    lan: Monitor,
    next_lan_check: Instant,
    next_route_check: Instant,
    last_route: Option<String>,
    ui_visible: bool,
    testing_startup: bool,
    reservation: Option<(fs::File, std::net::UdpSocket)>,
    fw_tx: mpsc::Sender<String>,
    fw_rx: mpsc::Receiver<String>,
    report_tx: mpsc::Sender<Result<String, String>>,
    report_rx: mpsc::Receiver<Result<String, String>>,
    pub handoff: bool,
    quit: bool,
}

impl Session {
    pub fn new(options: Options, state: State, bridge: Bridge, frontend: Frontend) -> Self {
        Self {
            bridge: Some(bridge),
            frontend: Some(frontend),
            ..Self::start_host(options, state, crate::gui::start)
        }
    }

    fn start_host(
        options: Options,
        mut state: State,
        start: impl FnOnce(
            Options,
            mpsc::Sender<Event>,
        ) -> (mpsc::Sender<Action>, thread::JoinHandle<()>),
    ) -> Self {
        let (event_tx, events) = mpsc::channel();
        let profile = crate::service::profile_dir(&options).ok();
        state.signaling = profile
            .as_deref()
            .map(crate::wan_http::SignalSettings::load);
        let (client_tx, client_rx) = mpsc::channel();
        let client_host_dir = profile.unwrap_or_else(|| env::temp_dir().join("FlashLinkHost"));
        let client = crate::client::ClientManager::new(
            client_host_dir,
            options.sunshine.clone(),
            move || {
                let _ = client_tx.send(());
            },
        );
        state.set_client(client.snapshot());
        let (commands, worker) =
            state.start_if_enabled(|| start(options.clone(), event_tx.clone()));
        let (fw_tx, fw_rx) = mpsc::channel();
        let (report_tx, report_rx) = mpsc::channel();
        Self {
            options,
            state,
            bridge: None,
            frontend: None,
            commands,
            worker,
            event_tx,
            events,
            client,
            client_rx,
            updater: Updater::new(),
            offer: None,
            update_idle: false,
            next_idle_probe: Instant::now(),
            lan: Monitor::default(),
            next_lan_check: Instant::now(),
            next_route_check: Instant::now(),
            last_route: None,
            ui_visible: !crate::setup::tray_start(),
            testing_startup: env::var_os("FLASHLINK_UPDATE_BOOT").is_some(),
            reservation: None,
            fw_tx,
            fw_rx,
            report_tx,
            report_rx,
            handoff: false,
            quit: false,
        }
    }

    fn send(&mut self, msg: &ServerMsg) {
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.send(msg);
        }
    }

    pub fn ui_attached(&self) -> bool {
        self.bridge.as_ref().is_some_and(|b| !b.closed())
    }

    pub fn pending_consent_id(&self) -> Option<&str> {
        self.state.consent_id()
    }

    pub fn needs_launcher(&self, tray_available: bool) -> bool {
        (!self.ui_attached() && self.ui_visible)
            || (!tray_available && (!self.ui_attached() || !self.ui_visible))
    }

    pub fn open_ui(&mut self, exe: &Path) -> Result<(), String> {
        if self.bridge.is_none() {
            self.ui_visible = true;
            self.next_lan_check = Instant::now();
            let (bridge, frontend) = Bridge::start(exe, self.state.snapshot())?;
            self.bridge = Some(bridge);
            self.frontend = Some(frontend);
        }
        Ok(())
    }

    fn acknowledge_startup(&mut self) {
        if std::mem::take(&mut self.testing_startup) {
            crate::host_update::acknowledge_startup();
        }
    }

    fn drain_events(&mut self) {
        let events: Vec<Event> = self.events.try_iter().collect();
        for event in events {
            if matches!(
                event,
                Event::Online { .. } | Event::Paused(_) | Event::Failed(_)
            ) {
                self.next_lan_check = Instant::now();
            }
            match &event {
                Event::UpdateIdle(idle) => self.update_idle = *idle,
                Event::StoppedForUpdate => {
                    self.handoff = true;
                    self.quit = true;
                }
                Event::Paused(_) => {
                    self.update_idle = false;
                    self.acknowledge_startup();
                }
                Event::Online { .. } => self.acknowledge_startup(),
                Event::Failed(_) => {
                    self.update_idle = false;
                    self.updater.retry_handoff();
                    if self.testing_startup {
                        self.quit = true;
                    }
                }
                _ => {}
            }
            for msg in self.state.apply(&event) {
                if matches!(msg, ServerMsg::ShowWindow) {
                    self.ui_visible = true;
                }
                self.send(&msg);
            }
        }
    }

    fn drain_results(&mut self) {
        let firewall: Vec<String> = self.fw_rx.try_iter().collect();
        for message in firewall {
            self.state.set_firewall_busy(false);
            self.next_lan_check = Instant::now();
            self.send(&ServerMsg::FirewallResult { message });
        }
        let reports: Vec<Result<String, String>> = self.report_rx.try_iter().collect();
        for result in reports {
            self.state.set_report_busy(false);
            let (ok, message) = match result {
                Ok(path) => (true, path),
                Err(error) => (false, error),
            };
            self.send(&ServerMsg::ReportResult { ok, message });
        }
        if self.client_rx.try_iter().last().is_some() {
            self.state.set_client(self.client.snapshot());
        }
    }

    fn refresh_update(&mut self) {
        let text = self.updater.status();
        let progress = self.updater.progress();
        let state = if progress.is_some() {
            UpdateState::Downloading
        } else if text.starts_with("已下载") {
            UpdateState::Ready
        } else if text.starts_with("有新版本") {
            UpdateState::Available
        } else if text.starts_with("正在检查") {
            UpdateState::Checking
        } else {
            UpdateState::Idle
        };
        if state != UpdateState::Available {
            self.offer = None;
        }
        self.state.set_update(UpdateInfo {
            state,
            text: text.into(),
            progress: progress.map(|(done, total)| UpdateProgress { done, total }),
            offer: self.offer.clone(),
        });
    }

    fn poll_update(&mut self) {
        let stopped = self
            .worker
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished);
        if !self.updater.needs_idle() {
            self.update_idle = false;
        } else if !stopped && Instant::now() >= self.next_idle_probe {
            let _ = self.commands.send(Action::CheckUpdateIdle);
            self.next_idle_probe = Instant::now() + Duration::from_secs(1);
        }
        let mut prompt = UiPrompt {
            visible: self.ui_visible && self.ui_attached(),
            out: Vec::new(),
        };
        let idle = (self.update_idle || stopped)
            && self.state.consent_id().is_none()
            && !self.client.is_active();
        let stop = self.updater.poll_with(&mut prompt, idle);
        for msg in prompt.out {
            if let ServerMsg::UpdateOffer {
                from,
                version,
                notes,
            } = &msg
            {
                self.offer = Some(OfferInfo {
                    from: from.clone(),
                    version: version.clone(),
                    notes: notes.clone(),
                });
            }
            self.send(&msg);
        }
        if stop {
            if stopped {
                match crate::service::reserve_failed_host(&self.options) {
                    Ok(guard) => {
                        self.reservation = Some(guard);
                        self.handoff = true;
                        self.quit = true;
                    }
                    Err(message) => {
                        self.updater.cancel_handoff();
                        self.send(&ServerMsg::UpdateNotice { message });
                    }
                }
            } else {
                let _ = self.commands.send(Action::StopForUpdate);
            }
        }
        self.refresh_update();
    }
}

const NOT_READY: &str = "请先等待主机就绪并处理当前的连接请求。";

/// Tray menu actions; gui.rs translates its menu ids into these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Devices,
    Report,
    Update,
    Exit,
}

impl Session {
    fn error(&mut self, code: &str, message: &str) {
        self.send(&ServerMsg::Error {
            code: code.into(),
            message: message.into(),
        });
    }

    fn navigate(&mut self, page: &str) {
        self.ui_visible = true;
        self.send(&ServerMsg::ShowWindow);
        self.send(&ServerMsg::Navigate { page: page.into() });
    }

    fn ready_for_devices(&self) -> bool {
        self.state.is_online() && self.state.consent_id().is_none()
    }

    fn halt_worker(&mut self) {
        let _ = self.commands.send(Action::Stop);
        if let Some(old) = self.worker.take() {
            let _ = old.join();
        }
        self.update_idle = false;
        self.drain_events();
    }

    fn handle(&mut self, msg: ClientMsg) {
        match msg {
            ClientMsg::Hello { .. } => {}
            ClientMsg::RequestSnapshot => {
                self.state.mark_dirty();
                self.next_lan_check = Instant::now();
            }
            ClientMsg::ListDevices => self.list_devices(),
            ClientMsg::RevokeDevice { id } => {
                if self.ready_for_devices() {
                    let _ = self.commands.send(Action::Revoke(id));
                    let _ = self.commands.send(Action::ListDevices);
                } else {
                    self.error("not_ready", NOT_READY);
                }
            }
            ClientMsg::RespondConsent { id, allow } => {
                if self.state.consent_id() == Some(id.as_str()) {
                    let _ = self.commands.send(Action::Answer(id, allow));
                } else {
                    self.error("stale_consent", "连接请求已结束。");
                }
            }
            ClientMsg::TogglePrivacy => self.toggle_privacy(),
            ClientMsg::InstallGamepadDriver => {
                let _ = self.commands.send(Action::InstallGamepad);
            }
            ClientMsg::Maintenance { uninstall } => {
                // Starting maintenance from the Flutter child would tie the uninstaller
                // to its kill-on-close job, which ends as soon as we exit the host.
                if let Err(error) = crate::setup::maintenance(uninstall) {
                    self.error("maintenance", &error.to_string());
                }
            }
            ClientMsg::RestoreDisplay => self.restore_display(),
            ClientMsg::ConfigureFirewall => self.configure_firewall(),
            ClientMsg::ImportSignaling { profile, activate } => {
                self.set_signaling(Some(&profile), activate)
            }
            ClientMsg::RestoreSignaling => self.set_signaling(None, false),
            ClientMsg::ExportReport => self.export_report(),
            ClientMsg::RequestLogs => match crate::service::profile_dir(&self.options) {
                Ok(dir) => self.send(&logs_message(&dir)),
                Err(message) => self.error("logs", &message),
            },
            ClientMsg::RequestLicenses => {
                let exe = env::current_exe().ok();
                self.send(&licenses_message(exe.as_deref()));
            }
            ClientMsg::CheckUpdate => {
                self.updater.check(true);
                self.refresh_update();
            }
            ClientMsg::RespondUpdate { accept } => {
                self.updater.decide(accept);
                self.offer = None;
                self.refresh_update();
            }
            ClientMsg::RestartEngine => self.restart_engine(),
            ClientMsg::StopEngine => self.stop_engine(),
            ClientMsg::SetHostEnabled { enabled } => self.set_host_enabled(enabled),
            ClientMsg::GenerateWanPairCode => {
                if self.state.is_online() {
                    let _ = self.commands.send(Action::GenerateWanPairCode);
                } else {
                    self.error("not_ready", "请先开启并等待本机被控服务就绪，再生成跨网配对码。");
                }
            }
            ClientMsg::CancelWanPairCode => {
                let _ = self.commands.send(Action::CancelWanPairCode);
            }
            ClientMsg::ClientScanLan => {
                self.client.dispatch(crate::client::ClientAction::ScanLan);
            }
            ClientMsg::ClientConnectLan {
                id,
                name,
                address,
                port,
                stream_sizes,
            } => {
                self.client.dispatch_for_display(
                    crate::client::ClientAction::Connect(crate::client::Target::Lan {
                        id,
                        name,
                        address,
                        port,
                    }),
                    stream_sizes,
                );
            }
            ClientMsg::ClientConnectManual {
                address,
                port,
                stream_sizes,
            } => {
                self.client.dispatch_for_display(
                    crate::client::ClientAction::Connect(crate::client::Target::Manual {
                        address,
                        port,
                    }),
                    stream_sizes,
                );
            }
            ClientMsg::ClientConnectPaired { id, stream_sizes } => {
                self.client.dispatch_for_display(
                    crate::client::ClientAction::Connect(crate::client::Target::Paired { id }),
                    stream_sizes,
                );
            }
            ClientMsg::ClientPairWanCode { code, stream_sizes } => {
                self.client.dispatch_for_display(
                    crate::client::ClientAction::PairWanCode(crate::client::OneTimeCode::new(code)),
                    stream_sizes,
                );
            }
            ClientMsg::ClientRetrySession { stream_sizes } => self.client.retry(stream_sizes),
            ClientMsg::ClientCancelSession => {
                self.client
                    .dispatch(crate::client::ClientAction::CancelSession);
            }
            ClientMsg::ClientRemovePaired { id } => {
                self.client
                    .dispatch(crate::client::ClientAction::RemovePaired { id });
            }
            ClientMsg::ClientRenamePaired { id, name } => {
                if let Err(message) = self.client.rename_paired(&id, &name) {
                    self.error("client_rename", &message);
                }
            }
            ClientMsg::ClientFocusPlayer => {
                self.client.focus_player();
            }
            ClientMsg::ClientSetAppearance { accent, dark } => {
                self.client.set_appearance(accent, dark);
            }
            ClientMsg::ClientSavePersonalTurn {
                address,
                username,
                password,
                enabled,
                relay_only,
            } => {
                if let Err(message) = self.client.save_personal_turn(
                    &address,
                    &username,
                    password.as_deref(),
                    enabled,
                    relay_only,
                ) {
                    self.error("client_turn", &message);
                }
            }
            ClientMsg::ClientClearPersonalTurn => {
                if let Err(message) = self.client.clear_personal_turn() {
                    self.error("client_turn", &message);
                }
            }
            ClientMsg::ClientSaveStreamSettings {
                width,
                height,
                resolution_mode,
                fps,
                bitrate_kbps,
                relay_bitrate_kbps,
                capture_system_keys,
                start_fullscreen,
                show_stats_hud,
                scale_mode,
                compatibility_mode,
            } => {
                let settings = crate::client::turn::ClientStreamSettings {
                    width,
                    height,
                    resolution_mode,
                    fps,
                    bitrate_kbps,
                    relay_bitrate_kbps,
                    capture_system_keys,
                    start_fullscreen,
                    show_stats_hud,
                    scale_mode,
                    compatibility_mode,
                };
                if let Err(message) = self.client.save_stream_settings(settings) {
                    self.error("client_stream_settings", &message);
                }
            }
            ClientMsg::WindowVisibility { visible } => {
                if visible && !self.ui_visible {
                    self.next_lan_check = Instant::now();
                }
                self.ui_visible = visible;
            }
            ClientMsg::QuitHost => self.quit = true,
        }
    }

    fn list_devices(&mut self) {
        if self.ready_for_devices() {
            let _ = self.commands.send(Action::ListDevices);
        } else {
            self.error("not_ready", NOT_READY);
        }
    }

    fn set_signaling(&mut self, profile: Option<&str>, personal: bool) {
        let result = crate::service::profile_dir(&self.options).and_then(|dir| {
            crate::wan_http::SignalSettings::save(&dir, profile, personal)
                .map_err(|e| e.to_string())?;
            Ok(crate::wan_http::SignalSettings::load(&dir))
        });
        match result {
            Ok(settings) => {
                if self.state.signaling.as_ref() != Some(&settings) {
                    let active_changed = self.state.signaling.as_ref().is_none_or(|old| {
                        old.source != settings.source
                            || settings.source == crate::wan_http::SignalSource::Personal
                    });
                    self.state.signaling = Some(settings);
                    self.state.mark_dirty();
                    if active_changed {
                        let _ = self.commands.send(Action::ReloadSignaling);
                    }
                }
            }
            Err(message) => self.error("signaling", &format!("无法设置跨网信令服务器：{message}")),
        }
    }

    fn toggle_privacy(&mut self) {
        let control = self.state.privacy_control();
        if !self.state.is_online() || control == ControlKind::Busy {
            return;
        }
        let enable = control != ControlKind::Disable;
        if control == ControlKind::Enable && !self.state.privacy.can_enable {
            return;
        }
        if self.commands.send(Action::SetPrivacy(enable)).is_ok() {
            self.state.privacy.control = ControlKind::Busy;
            self.state.mark_dirty();
        }
    }

    fn restore_display(&mut self) {
        if self.state.is_online() {
            self.error(
                "restore_blocked",
                "请先结束隐私模式。串流服务停止后可在本机恢复显示。",
            );
            return;
        }
        if let Err(message) = crate::service::profile_dir(&self.options)
            .and_then(|dir| crate::privacy::request_local_restore(&dir))
        {
            self.error("restore", &message);
        }
    }

    fn check_lan(&mut self) {
        let target = match (&self.state.engine_process, self.state.port) {
            (Some(process), Some(base)) => Target::Running {
                engine: process.exe.clone(),
                base,
                pid: process.pid,
                system: process.system,
            },
            _ => return,
        };
        let msg = self.lan.inspect(target);
        self.next_lan_check = Instant::now() + Duration::from_secs(300);
        self.send(&msg);
    }

    fn poll_lan(&mut self) {
        // A controller-only session does not need host firewall or listener
        // checks. Drop stale results when the host is disabled or paused.
        if !self.state.host_enabled || !self.state.is_online() {
            self.lan = Monitor::default();
            return;
        }
        if let Some(msg) = self.lan.poll() {
            if let ServerMsg::LanStatus { status } = &msg {
                if status.base == self.state.port {
                    // Prefer physical interfaces in route metric order, even if
                    // the default route points at a VPN or a virtual switch.
                    self.state.address = status
                        .profiles
                        .first()
                        .map(|p| p.address.clone())
                        .or_else(crate::service::lan_address);
                    self.state.mark_dirty();
                }
            }
            self.send(&msg);
        }
        if !self.ui_visible
            || !self.ui_attached()
            || self.quit
            || self.state.firewall_busy
            || self.lan.busy()
        {
            return;
        }
        // Check routing locally. Only run the heavier CIM queries on change,
        // explicit refresh, or occasionally while the console stays visible.
        let now = Instant::now();
        if now >= self.next_route_check {
            self.next_route_check = now + Duration::from_secs(8);
            let route = crate::service::lan_address();
            if self.last_route != route {
                self.last_route = route;
                self.next_lan_check = now;
            }
        }
        if now >= self.next_lan_check {
            self.check_lan();
        }
    }

    fn configure_firewall(&mut self) {
        let Some((engine, base)) = self.state.engine_target() else {
            return;
        };
        if self.state.firewall_busy {
            return;
        }
        self.state.set_firewall_busy(true);
        let tx = self.fw_tx.clone();
        thread::spawn(move || {
            let status = crate::gui::firewall_setup(&engine, base)
                .unwrap_or_else(|e| format!("专用网络设置失败：{e}"));
            let _ = tx.send(status);
        });
    }

    fn export_report(&mut self) {
        if self.state.report_busy {
            return;
        }
        let dir = match crate::service::profile_dir(&self.options) {
            Ok(dir) => dir,
            Err(message) => {
                self.error("report", &message);
                return;
            }
        };
        self.state.set_report_busy(true);
        let tx = self.report_tx.clone();
        thread::spawn(move || {
            let _ = tx.send(crate::gui::export_report(&dir));
        });
    }

    fn restart_engine(&mut self) {
        if !self.state.host_enabled {
            self.error("host_mode", "请先开启「允许其他设备连接本机」。");
            return;
        }
        self.halt_worker();
        self.state.restarting();
        (self.commands, self.worker) = self
            .state
            .start_if_enabled(|| crate::gui::start(self.options.clone(), self.event_tx.clone()));
    }

    fn stop_engine(&mut self) {
        self.halt_worker();
        self.state.stopped();
        self.next_lan_check = Instant::now();
    }

    fn set_host_enabled(&mut self, enabled: bool) {
        if self.state.host_enabled == enabled && (enabled == self.state.is_online() || !enabled) {
            return;
        }
        if let Err(e) = crate::service::profile_dir(&self.options)
            .and_then(|dir| self.state.save_host_mode(&dir, enabled))
        {
            self.error("host_mode", &format!("无法保存被控模式设置：{e}"));
            return;
        }
        if enabled {
            self.restart_engine();
        } else {
            self.stop_engine();
        }
    }

    pub fn tray(&mut self, action: TrayAction) {
        match action {
            TrayAction::Open => {
                if !self.ui_visible {
                    self.next_lan_check = Instant::now();
                }
                self.ui_visible = true;
                self.send(&ServerMsg::ShowWindow);
            }
            TrayAction::Devices => self.navigate("devices"),
            TrayAction::Report => self.export_report(),
            TrayAction::Update => {
                self.navigate("update");
                self.updater.check(true);
                self.refresh_update();
            }
            TrayAction::Exit => self.quit = true,
        }
    }

    /// One pass of the host loop; returns true once the host should shut down.
    pub fn tick(&mut self) -> bool {
        self.drain_events();
        self.drain_results();
        self.poll_update();
        // The reader marks EOF only after enqueuing the final command (possibly quit_host).
        // Observe that flag before draining, so a close racing this tick is handled next time.
        let disconnected = self.bridge.as_ref().is_some_and(Bridge::closed);
        let messages = self.bridge.as_ref().map(Bridge::recv).unwrap_or_default();
        for msg in messages {
            self.handle(msg);
        }
        self.poll_lan();
        if let Some(snapshot) = self.state.take_snapshot() {
            self.send(&ServerMsg::Snapshot {
                snapshot: Box::new(snapshot),
            });
        }
        // Controller-only trials have no worker to emit Online or Paused. Confirm
        // after sending the initialized client snapshot to the authenticated panel.
        // A failed write closes the bridge, so exit and let the installer roll back.
        if self.testing_startup && !self.state.host_enabled && !self.quit {
            if self.state.client.is_some() && self.ui_attached() {
                self.acknowledge_startup();
            } else {
                self.quit = true;
            }
        }
        if disconnected {
            self.bridge.take();
            self.frontend.take();
        }
        self.quit
    }

    /// Tell the UI to quit, stop the engine, and start the installer when an update was handed off.
    pub fn finish(mut self) -> Result<(), String> {
        self.client.shutdown();
        if let Some(mut bridge) = self.bridge.take() {
            bridge.shutdown();
        }
        if let Some(mut frontend) = self.frontend.take() {
            frontend.finish(Duration::from_secs(3));
        }
        let _ = self.commands.send(Action::Stop);
        if let Some(worker) = self.worker {
            let _ = worker.join();
        }
        if self.handoff {
            self.updater
                .launch()
                .map_err(|e| format!("启动更新程序失败，请重新打开主机。{e}"))?;
        }
        drop(self.reservation.take());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::PairedDevice;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("flashlink-ui-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn online() -> Event {
        Event::Online {
            base: 47989,
            exe: PathBuf::from("sunshine.exe"),
            engine_pid: 42,
            system_engine: false,
            address: "192.168.1.5".into(),
        }
    }

    fn hello(token: &str, protocol: u32) -> String {
        serde_json::json!({"type": "hello", "token": token, "protocol": protocol}).to_string()
    }

    #[test]
    fn host_mode_defaults_only_for_a_missing_preference() {
        let dir = temp_dir("host-mode");
        assert!(load_host_enabled(&dir));
        save_host_enabled(&dir, false).unwrap();
        assert!(!load_host_enabled(&dir));
        save_host_enabled(&dir, true).unwrap();
        assert!(load_host_enabled(&dir));
        fs::write(dir.join(HOST_MODE_FILE), b"{").unwrap();
        assert!(!load_host_enabled(&dir));
        fs::remove_dir_all(dir).unwrap();
    }

    fn update_trial(name: &str, enabled: bool, check: impl FnOnce(&mut Session)) {
        let root = temp_dir(name);
        let profile = root.join("DemoHost");
        save_host_enabled(&profile, enabled).unwrap();
        let options = Options {
            state_dir: Some(profile.clone()),
            ..Options::default()
        };
        let mut state = State::new("pc".into());
        state.host_enabled = load_host_enabled(&profile);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let token = new_token().unwrap();
        writeln!(peer, "{}", hello(&token, PROTOCOL)).unwrap();
        let bridge = Bridge::from_stream(
            listener.accept().unwrap().0,
            &token,
            state.snapshot(),
            HANDSHAKE,
        )
        .unwrap();
        let mut session = Session::start_host(options, state, |_, _| {
            assert!(enabled, "controller-only trials must not start the host");
            (mpsc::channel().0, thread::spawn(|| {}))
        });
        session.bridge = Some(bridge);
        session.testing_startup = true;
        session.ui_visible = false;
        check(&mut session);
        session.finish().unwrap();
        assert!(profile.join(HOST_MODE_FILE).is_file());
        assert_eq!(load_host_enabled(&profile), enabled);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_trial_controller_acknowledges_without_a_host_event() {
        update_trial("trial-controller", false, |session| {
            assert!(session.state.client.is_some());
            assert!(!session.tick());
            assert!(!session.testing_startup);
        });
    }

    #[test]
    fn update_trial_controller_keeps_rollback_armed_when_panel_is_lost() {
        update_trial("trial-disconnected", false, |session| {
            session
                .bridge
                .as_ref()
                .unwrap()
                .closed
                .store(true, Ordering::SeqCst);
            assert!(session.tick());
            assert!(session.testing_startup);
        });
    }

    #[test]
    fn update_trial_host_requires_online_or_paused() {
        for ready in [online(), Event::Paused(Desktop::Locked)] {
            update_trial("trial-host", true, |session| {
                assert!(!session.tick());
                assert!(session.testing_startup);
                session.event_tx.send(ready).unwrap();
                assert!(!session.tick());
                assert!(!session.testing_startup);
            });
        }
    }

    #[test]
    fn update_trial_failed_host_quits_without_acknowledging() {
        update_trial("trial-failed", true, |session| {
            session
                .event_tx
                .send(Event::Failed("startup".into()))
                .unwrap();
            assert!(session.tick());
            assert!(session.testing_startup);
        });
    }

    #[test]
    fn bridge_stays_open_when_idle_longer_than_handshake_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let token = new_token().unwrap();
        let token_copy = token.clone();
        let client_handle = thread::spawn(move || {
            let mut client = TcpStream::connect(addr).unwrap();
            let line = format!("{}\n", hello(&token_copy, PROTOCOL));
            client.write_all(line.as_bytes()).unwrap();
            client.flush().unwrap();
            // Read the Welcome frame, then remain completely idle longer than the handshake timeout.
            let mut reader = BufReader::new(client.try_clone().unwrap());
            let mut welcome = String::new();
            reader.read_line(&mut welcome).unwrap();
            assert!(welcome.contains("\"welcome\""));
            thread::sleep(Duration::from_millis(350));
            client
                .write_all(b"{\"type\":\"request_snapshot\"}\n")
                .unwrap();
            client.flush().unwrap();
            thread::sleep(Duration::from_millis(100));
            client
        });
        let (stream, _) = listener.accept().unwrap();
        let mut bridge = Bridge::from_stream(
            stream,
            &token,
            State::new("PC".into()).snapshot(),
            Duration::from_millis(100),
        )
        .unwrap();
        let _client = client_handle.join().unwrap();
        assert!(
            !bridge.closed(),
            "bridge reader must not time out after handshake completes"
        );
        assert_eq!(bridge.recv(), vec![ClientMsg::RequestSnapshot]);
        bridge.shutdown();
    }

    #[test]
    fn disabled_profile_starts_neither_panel_nor_fallback_worker() {
        let root = temp_dir("disabled-host");
        let dir = root.join("DemoHost");
        save_host_enabled(&dir, false).unwrap();
        let state = State::for_profile(&dir);
        let welcome = state.snapshot();
        assert!(!welcome.host_enabled);
        assert_eq!(welcome.engine.state, EngineState::Stopped);

        // A failed handshake reaches the native startup with the same state.
        let (tx, worker) = state.start_if_enabled(|| panic!("unexpected fallback worker"));
        assert!(worker.is_none());
        assert!(tx.send(Action::Stop).is_err());

        let options = Options {
            state_dir: Some(dir.clone()),
            ..Options::default()
        };
        let mut session = Session::start_host(options, state, |_, _| panic!("unexpected worker"));
        session.handle(ClientMsg::WindowVisibility { visible: false });
        session.handle(ClientMsg::RestartEngine);
        assert!(session.worker.is_none());
        assert!(!session.state.snapshot().host_enabled);
        assert!(!load_host_enabled(&dir));
        session.finish().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn controller_only_dispatches_paired_connections_without_a_host_worker() {
        use crate::client::{ClientSessionPhase, FailureCategory};
        let root = temp_dir("paired-controller");
        let dir = root.join("DemoHost");
        save_host_enabled(&dir, false).unwrap();
        // An unreadable pin should stop before any network or player access.
        let client_dir = root.join("Client");
        fs::create_dir_all(&client_dir).unwrap();
        fs::write(
            client_dir.join("paired-hosts.json"),
            r#"{"hosts":[{"id":"peer","name":"Remote PC","uuid":"device","address":"192.168.1.20","port":47989,"cert_pem":"invalid"}]}"#,
        ).unwrap();
        let options = Options {
            state_dir: Some(dir.clone()),
            ..Options::default()
        };
        let mut session = Session::start_host(options, State::for_profile(&dir), |_, _| {
            panic!("unexpected host worker")
        });
        session.handle(ClientMsg::ClientConnectPaired {
            id: "peer".into(),
            stream_sizes: None,
        });
        loop {
            session
                .client_rx
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            let state = session.client.snapshot().session;
            if state.phase == ClientSessionPhase::Failed {
                assert_eq!(state.host_name.as_deref(), Some("Remote PC"));
                assert_eq!(state.failure_category, FailureCategory::AuthRevoked);
                assert!(state.can_retry);
                break;
            }
        }
        assert!(session.worker.is_none());
        session.finish().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn enabling_requires_a_saved_preference_and_survives_relaunch() {
        let dir = temp_dir("enable-host");
        let pref = dir.join(HOST_MODE_FILE);
        fs::create_dir(&pref).unwrap();
        let mut state = State::for_profile(&dir);
        assert!(state.save_host_mode(&dir, true).is_err());
        assert!(!state.snapshot().host_enabled);
        fs::remove_dir(pref).unwrap();
        state.save_host_mode(&dir, true).unwrap();
        for enabled in [state, State::for_profile(&dir)] {
            let (_, worker) =
                enabled.start_if_enabled(|| (mpsc::channel().0, thread::spawn(|| {})));
            worker.unwrap().join().unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lost_panel_keeps_the_worker_until_an_explicit_quit() {
        let root = temp_dir("lost-panel");
        let dir = root.join("DemoHost");
        let options = Options {
            state_dir: Some(dir.clone()),
            ..Options::default()
        };
        let mut session = Session::start_host(options, State::for_profile(&dir), |_, events| {
            let (commands, rx) = mpsc::channel();
            let worker = thread::spawn(move || {
                events.send(online()).unwrap();
                while let Ok(command) = rx.recv() {
                    if matches!(command, Action::Stop) {
                        break;
                    }
                }
            });
            (commands, worker)
        });
        // Simulate EOF with the final incoming messages already in the reader's queue.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let _peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (writer, _) = listener.accept().unwrap();
        let (tx, inbox) = mpsc::channel();
        tx.send(ClientMsg::WindowVisibility { visible: false })
            .unwrap();
        session.bridge = Some(Bridge {
            writer,
            inbox,
            closed: Arc::new(AtomicBool::new(true)),
        });
        assert!(!session.tick());
        assert!(session.bridge.is_none());
        assert!(!session.worker.as_ref().unwrap().is_finished());
        assert!(!session.needs_launcher(true));
        assert!(session.needs_launcher(false));
        session.tray(TrayAction::Exit);
        assert!(session.tick());
        session.finish().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn client_messages_use_snake_case_tags() {
        let line = r#"{"type":"respond_consent","id":"a","allow":true}"#;
        let expected = ClientMsg::RespondConsent {
            id: "a".into(),
            allow: true,
        };
        assert_eq!(decode(line).unwrap(), expected);
        let toggle = decode("{\"type\":\"toggle_privacy\"}\n").unwrap();
        assert_eq!(toggle, ClientMsg::TogglePrivacy);
        let respond = decode(r#"{"type":"respond_update","accept":false}"#).unwrap();
        assert_eq!(respond, ClientMsg::RespondUpdate { accept: false });
        assert!(decode(r#"{"type":"nope"}"#).is_err());
        assert!(decode("not json").is_err());
    }

    #[test]
    fn server_messages_round_trip_as_single_lines() {
        let messages = vec![
            ServerMsg::Quit,
            ServerMsg::Navigate {
                page: "update".into(),
            },
            ServerMsg::Logs {
                text: "a\nb".into(),
                truncated: true,
            },
            ServerMsg::Welcome {
                protocol: PROTOCOL,
                snapshot: Box::new(State::new("PC".into()).snapshot()),
            },
        ];
        for msg in messages {
            let mut bytes = Vec::new();
            write_message(&mut bytes, &msg).unwrap();
            let line = String::from_utf8(bytes).unwrap();
            assert!(line.ends_with('\n'));
            assert_eq!(line.matches('\n').count(), 1);
            let back: ServerMsg = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(back, msg);
        }
    }

    #[test]
    fn large_documents_preserve_unicode_and_stay_within_frame_limit() {
        let original = "😀\0\n中".repeat(90_000);
        for msg in [
            ServerMsg::Logs {
                text: original.clone(),
                truncated: true,
            },
            ServerMsg::Licenses {
                text: original.clone(),
            },
        ] {
            let mut bytes = Vec::new();
            write_message(&mut bytes, &msg).unwrap();
            let wire = String::from_utf8(bytes).unwrap();
            let mut restored = String::new();
            let mut lines = wire.lines().peekable();
            while let Some(line) = lines.next() {
                assert!(line.len() < MAX_LINE as usize);
                let frame: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(frame["first"], restored.is_empty());
                assert_eq!(frame["more"], lines.peek().is_some());
                restored.push_str(frame["text"].as_str().unwrap());
            }
            assert_eq!(restored, original);
        }
    }

    #[test]
    fn tokens_are_random_hex_and_compared_exactly() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_eq!(a.len(), 48);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(token_matches(&a, &a.clone()));
        assert!(!token_matches(&a, &b));
        assert!(!token_matches(&a, &a[..47]));
        assert!(!token_matches("", "x"));
    }

    #[test]
    fn handshake_requires_hello_with_the_token_and_protocol() {
        let token = new_token().unwrap();
        assert!(check_hello(&token, &hello(&token, PROTOCOL)).is_ok());
        assert!(check_hello(&token, &hello("wrong", PROTOCOL)).is_err());
        assert!(check_hello(&token, &hello(&token, PROTOCOL + 1)).is_err());
        assert!(check_hello(&token, r#"{"type":"request_snapshot"}"#).is_err());
        assert!(check_hello(&token, "garbage").is_err());
    }

    #[test]
    fn snapshot_is_emitted_once_per_change() {
        let mut state = State::new("PC".into());
        let first = state.take_snapshot().unwrap();
        assert_eq!(first.engine.state, EngineState::Starting);
        assert_eq!(first.host_name, "PC");
        assert!(!first.firewall_available);
        assert!(state.take_snapshot().is_none());
        state.mark_dirty();
        assert!(state.take_snapshot().is_some());
        let update = UpdateInfo {
            state: UpdateState::Downloading,
            text: "x".into(),
            progress: Some(UpdateProgress { done: 1, total: 2 }),
            offer: None,
        };
        state.set_update(update.clone());
        assert!(state.take_snapshot().is_some());
        state.set_update(update);
        assert!(state.take_snapshot().is_none());
    }

    #[test]
    fn changing_a_network_is_exclusive_to_setup() {
        assert!(decode(r#"{"type":"lan_make_private","token":"untrusted"}"#).is_err());
    }

    #[test]
    fn online_event_exposes_address_and_firewall_target() {
        let mut state = State::new("PC".into());
        assert!(state.apply(&online()).is_empty());
        let snapshot = state.snapshot();
        assert_eq!(snapshot.engine.state, EngineState::Online);
        assert_eq!(snapshot.address.as_deref(), Some("192.168.1.5"));
        assert_eq!(snapshot.port, Some(47989));
        assert!(snapshot.firewall_available);
        assert!(state.is_online());
        let target = state.engine_target();
        assert_eq!(target, Some((PathBuf::from("sunshine.exe"), 47989)));
    }

    #[test]
    fn consent_request_raises_the_window_until_dismissed() {
        let mut state = State::new("PC".into());
        state.apply(&online());
        let ask = Event::Ask {
            id: "pair-1".into(),
            name: "Pixel".into(),
            address: "192.168.1.9".into(),
            code: "1234".into(),
        };
        assert_eq!(state.apply(&ask), vec![ServerMsg::ShowWindow]);
        let consent = state.snapshot().consent.unwrap();
        assert_eq!(consent.code, "1234");
        assert_eq!(consent.name, "Pixel");
        assert_eq!(state.consent_id(), Some("pair-1"));
        assert!(state.apply(&Event::Dismiss).is_empty());
        assert!(state.snapshot().consent.is_none());
        assert!(state.consent_id().is_none());
    }

    #[test]
    fn privacy_events_map_to_control_and_active_flag() {
        let mut state = State::new("PC".into());
        state.apply(&Event::Privacy(PrivacyControl::Disable, "on".into()));
        let privacy = state.snapshot().privacy;
        assert_eq!(privacy.control, ControlKind::Disable);
        assert!(privacy.active);
        assert_eq!(privacy.message, "on");
        assert_eq!(state.privacy_control(), ControlKind::Disable);
        state.apply(&Event::Privacy(PrivacyControl::Enable, String::new()));
        assert!(!state.snapshot().privacy.active);
        assert!(!state.snapshot().privacy.can_enable);
        assert_eq!(state.privacy_control(), ControlKind::Enable);

        state.apply(&Event::PrivacyAvailability {
            can_enable: false,
            condition: "仅连接了 Windows 控制端".into(),
        });
        let blocked = state.snapshot().privacy;
        assert_eq!(blocked.control, ControlKind::Enable);
        assert!(!blocked.active);
        assert!(!blocked.can_enable);
        assert_eq!(
            blocked.condition.as_deref(),
            Some("仅连接了 Windows 控制端")
        );

        state.apply(&Event::PrivacyAvailability {
            can_enable: true,
            condition: "已有支持防窥心跳的设备在线".into(),
        });
        let ready = state.snapshot().privacy;
        assert!(ready.can_enable);
        assert_eq!(
            ready.condition.as_deref(),
            Some("已有支持防窥心跳的设备在线")
        );
    }

    #[test]
    fn viewer_refresh_preserves_privacy_recovery_setup_and_disable_actions() {
        let mut state = State::new("PC".into());
        let available = Event::PrivacyAvailability {
            can_enable: true,
            condition: "已收到防窥心跳".into(),
        };
        let blocked = Event::PrivacyAvailability {
            can_enable: false,
            condition: "无法确认授权".into(),
        };
        let warning = "已自动关闭防窥模式，实体屏已恢复，串流继续。";
        state.apply(&Event::Privacy(PrivacyControl::Enable, warning.into()));
        state.apply(&available);
        let snapshot = state.take_snapshot().unwrap();
        assert_eq!(snapshot.privacy.message, warning);
        assert!(snapshot.privacy.can_enable);
        state.apply(&blocked);
        assert_eq!(state.privacy.message, warning);
        assert!(!state.privacy.can_enable);

        state.apply(&Event::Privacy(PrivacyControl::Install, "待补装".into()));
        state.apply(&available);
        assert_eq!(state.privacy.control, ControlKind::Install);
        assert!(!state.privacy.can_enable);
        assert_eq!(state.privacy.message, "待补装");
        assert_eq!(state.privacy.condition.as_deref(), Some("已收到防窥心跳"));

        for control in [PrivacyControl::Busy, PrivacyControl::Disable] {
            state.apply(&Event::Privacy(control, "处理中".into()));
            let before = state.snapshot().privacy;
            state.apply(&blocked);
            state.apply(&available);
            assert_eq!(state.snapshot().privacy, before);
        }
    }

    #[test]
    fn failure_pause_and_restart_reset_the_engine_view() {
        let mut state = State::new("PC".into());
        state.apply(&online());
        state.apply(&Event::Failed("port busy".into()));
        let snapshot = state.snapshot();
        assert_eq!(snapshot.engine.state, EngineState::Failed);
        assert_eq!(snapshot.engine.details, "port busy");
        assert!(!snapshot.firewall_available);
        assert!(!state.is_online());
        state.apply(&Event::Paused(Desktop::Locked));
        assert_eq!(state.snapshot().engine.state, EngineState::Paused);
        state.restarting();
        assert_eq!(state.snapshot().engine.state, EngineState::Starting);
        state.stopped();
        let snapshot = state.snapshot();
        assert_eq!(snapshot.engine.state, EngineState::Stopped);
        assert_eq!(snapshot.privacy.control, ControlKind::Busy);
        assert!(snapshot.port.is_none());
    }

    #[test]
    fn gamepad_events_map_to_the_control_the_panel_shows() {
        let mut state = State::new("PC".into());
        assert_eq!(state.snapshot().gamepad.control, GamepadKind::Busy);
        state.apply(&Event::Gamepad(GamepadControl::Install, "missing".into()));
        let gamepad = state.snapshot().gamepad;
        assert_eq!(gamepad.control, GamepadKind::Install);
        assert_eq!(gamepad.message, "missing");
        state.apply(&Event::Gamepad(GamepadControl::Ready, "ready".into()));
        assert_eq!(state.snapshot().gamepad.control, GamepadKind::Ready);
        state.apply(&Event::Failed("port busy".into()));
        assert_eq!(state.snapshot().gamepad.control, GamepadKind::Busy);
        assert_eq!(
            decode(r#"{"type":"install_gamepad_driver"}"#).unwrap(),
            ClientMsg::InstallGamepadDriver
        );
    }

    #[test]
    fn device_lists_are_forwarded_and_cached() {
        let mut state = State::new("PC".into());
        let devices = vec![PairedDevice {
            uuid: "u1".into(),
            name: "Pixel".into(),
            enabled: true,
        }];
        let out = state.apply(&Event::Devices(Ok(devices)));
        let expected = vec![DeviceInfo {
            id: "u1".into(),
            name: "Pixel".into(),
            enabled: true,
        }];
        assert_eq!(
            out,
            vec![ServerMsg::Devices {
                devices: expected.clone()
            }]
        );
        assert_eq!(state.snapshot().devices, Some(expected));
        let out = state.apply(&Event::Devices(Err("boom".into())));
        let error = ServerMsg::Error {
            code: "devices".into(),
            message: "boom".into(),
        };
        assert_eq!(out, vec![error]);
    }

    #[test]
    fn frontend_lookup_prefers_the_override_then_the_ui_folder() {
        let dir = temp_dir("frontend");
        let exe = dir.join("FlashLink.exe");
        assert!(resolve_frontend(None, Some(exe.as_path())).is_none());
        assert!(resolve_frontend(None, None).is_none());
        fs::create_dir_all(dir.join("ui")).unwrap();
        let ui = dir.join("ui").join("flashlink_host.exe");
        fs::write(&ui, b"").unwrap();
        assert_eq!(
            resolve_frontend(None, Some(exe.as_path())),
            Some(ui.clone())
        );
        let empty = Some(OsString::new());
        assert_eq!(resolve_frontend(empty, Some(exe.as_path())), Some(ui));
        let custom = dir.join("custom.exe");
        let missing = Some(custom.clone().into_os_string());
        assert!(resolve_frontend(missing, Some(exe.as_path())).is_none());
        fs::write(&custom, b"").unwrap();
        let present = Some(custom.clone().into_os_string());
        assert_eq!(resolve_frontend(present, Some(exe.as_path())), Some(custom));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn log_tail_starts_on_a_line_boundary() {
        let dir = temp_dir("tail");
        let log = dir.join(LOG_NAME);
        fs::write(&log, "aaaa\nbbbb\ncccc\n").unwrap();
        let (text, truncated) = read_tail(&log, 8).unwrap();
        assert!(truncated);
        assert_eq!(text, "cccc\n");
        let (text, truncated) = read_tail(&log, 100).unwrap();
        assert!(!truncated);
        assert_eq!(text, "aaaa\nbbbb\ncccc\n");
        assert!(read_tail(&dir.join("missing.txt"), 8).is_err());
        let ServerMsg::Logs { text, truncated } = logs_message(&dir) else {
            panic!("expected logs");
        };
        assert!(!truncated);
        assert_eq!(text, "aaaa\nbbbb\ncccc\n");
        fs::remove_file(&log).unwrap();
        let empty = ServerMsg::Logs {
            text: NO_LOG.into(),
            truncated: false,
        };
        assert_eq!(logs_message(&dir), empty);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn licenses_fall_back_to_the_gpl_summary() {
        let dir = temp_dir("licenses");
        let exe = dir.join("FlashLink.exe");
        let fallback = ServerMsg::Licenses {
            text: LICENSE_FALLBACK.into(),
        };
        assert_eq!(licenses_message(None), fallback);
        assert_eq!(licenses_message(Some(exe.as_path())), fallback);
        fs::write(dir.join("NOTICE.txt"), "notice").unwrap();
        let found = ServerMsg::Licenses {
            text: "notice".into(),
        };
        assert_eq!(licenses_message(Some(exe.as_path())), found);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn framing_accepts_a_line_and_rejects_oversize_input() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let writer = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(br#"{"type":"quit_host"}"#).unwrap();
            stream.write_all(b"\n").unwrap();
            let big = vec![b'a'; MAX_LINE as usize + 10];
            let _ = stream.write_all(&big);
        });
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        assert!(next_line(&mut reader, &mut line).is_some());
        assert_eq!(decode(&line).unwrap(), ClientMsg::QuitHost);
        assert!(next_line(&mut reader, &mut line).is_none());
        drop(reader);
        writer.join().unwrap();
    }
}
