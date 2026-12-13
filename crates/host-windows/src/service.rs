#[path = "engine_log.rs"]
mod engine_log;
#[path = "service_privacy.rs"]
mod service_privacy;
use super::{
    check_legacy_recovery, check_ports,
    gamepad::State as GamepadState,
    lan::Nearby,
    management::{Api, Credentials},
    privacy_driver::Readiness,
    privacy_time::{desktop_state, Desktop},
    profile::Profile,
    ready,
    stream_runtime::{self, Runtime},
    windows_job::KillOnClose,
    Options,
};
use engine_log::StartupLog;
use service_privacy::PrivacySession;
use std::{
    env, fs,
    net::UdpSocket,
    os::windows::{
        io::{AsHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    time::{Duration, Instant},
};

pub enum Event {
    Wan(crate::wan::Status),
    WanPair(Option<crate::wan::WanPairInfo>),
    UpdateIdle(bool),
    StoppedForUpdate,
    Paused(Desktop),
    Privacy(PrivacyControl, String),
    PrivacyAvailability {
        can_enable: bool,
        condition: String,
    },
    Gamepad(GamepadControl, String),
    Devices(Result<Vec<super::management::PairedDevice>, String>),
    Status(String),
    Online {
        base: u16,
        exe: PathBuf,
        engine_pid: u32,
        system_engine: bool,
        address: String,
    },
    Ask {
        id: String,
        name: String,
        address: String,
        code: String,
    },
    Dismiss,
    Failed(String),
}
pub enum Action {
    ReloadSignaling,
    GenerateWanPairCode,
    CancelWanPairCode,
    CheckUpdateIdle,
    StopForUpdate,
    SetPrivacy(bool),
    InstallGamepad,
    ListDevices,
    Revoke(String),
    Answer(String, bool),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PrivacyControl {
    Install,
    Enable,
    Disable,
    Busy,
}

// The setup worker can wait for Windows consent while discovery and pairing continue.
// Its result survives lock/unlock; an intent to enter privacy belongs to one engine session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupAction {
    Startup,
    Enable,
}

enum PrivacySetup {
    New,
    Checking(SetupAction, Receiver<Result<Readiness, String>>),
    Checked(Result<Readiness, String>),
}

impl PrivacySetup {
    fn start(&mut self, action: SetupAction) {
        if matches!(
            self,
            Self::Checking(..) | Self::Checked(Ok(Readiness::RestartRequired))
        ) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = match action {
                SetupAction::Startup => super::privacy_driver::inspect_for_startup(),
                SetupAction::Enable => super::privacy_driver::prepare(std::ptr::null_mut()),
            };
            let _ = tx.send(result);
        });
        *self = Self::Checking(action, rx);
    }

    fn poll<T>(&mut self, request: &mut Option<T>, ui: &Sender<Event>) -> Option<T> {
        let Self::Checking(action, rx) = self else {
            return None;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("准备过程意外中断。".into()),
        };
        let may_activate =
            *action == SetupAction::Enable && matches!(outcome, Ok(Readiness::Ready));
        *self = Self::Checked(outcome);
        let owner = request.take();
        if may_activate && owner.is_some() {
            return owner;
        }
        self.show(ui);
        None
    }

    fn show(&self, ui: &Sender<Event>) {
        use PrivacyControl::{Busy, Enable, Install};
        let (control, message) = match self {
            Self::New | Self::Checking(SetupAction::Startup, _) => (
                Busy,
                "正在检查本机防窥组件。普通串流可直接使用。".into(),
            ),
            Self::Checking(SetupAction::Enable, _) => (
                Busy,
                "正在检查防窥虚拟屏。若 Windows 请求 FlashLink 的管理员授权，请确认以配置显示驱动和服务。".into(),
            ),
            Self::Checked(Ok(Readiness::Ready)) => (Enable, String::new()),
            Self::Checked(Ok(Readiness::RestartRequired)) => (
                Busy,
                "驱动已安装，Windows 要求重启电脑。重启后可开启防窥，当前仍可普通串流。".into(),
            ),
            Self::Checked(Err(e)) => (Install, format!("{e}\r\n请点击“准备防窥组件”重试。若已有支持防窥心跳的已授权设备连接，准备完成后将自动开启防窥。")),
        };
        let _ = ui.send(Event::Privacy(control, message));
    }
}

/// What the host may do next about the virtual gamepad driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamepadControl {
    Ready,
    Install,
    Busy,
}

/// Tracks the virtual gamepad driver without ever blocking the engine or a running stream.
enum GamepadSetup {
    New,
    Installing(Receiver<Result<GamepadState, String>>),
    Checked(Result<GamepadState, String>),
}

impl GamepadSetup {
    fn install(&mut self, dir: &Path) {
        if matches!(self, Self::Installing(..)) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(super::gamepad::install(&dir, std::ptr::null_mut()));
        });
        *self = Self::Installing(rx);
    }

    /// Starts a new engine session from the detection the engine itself was configured with, so an
    /// answer left over from a previous session can never strand the card without a retry.
    fn begin_session(&mut self, state: &Result<GamepadState, String>) {
        if matches!(self, Self::Installing(..)) {
            // A running install must keep its receiver, or its result would be lost.
            return;
        }
        *self = Self::Checked(state.clone());
    }

    /// Returns the result of the install that just finished.
    fn poll(&mut self) -> Option<Result<GamepadState, String>> {
        let Self::Installing(rx) = self else {
            return None;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("手柄驱动安装意外中断。".into()),
        };
        *self = Self::Checked(outcome.clone());
        Some(outcome)
    }

    /// `engine_forwards_gamepads` is what the running engine was started with: a driver that only
    /// became ready afterwards still needs a new engine instance before it can forward gamepads.
    fn show(&self, ui: &Sender<Event>, engine_forwards_gamepads: bool) {
        use GamepadControl::{Busy, Install, Ready};
        // ViGEmBus is a known offender on machines that enforce memory integrity.
        let warning = if super::gamepad::memory_integrity() {
            "\r\n注意：这台电脑已开启内存完整性（核心隔离），ViGEmBus 在部分机器上可能不稳定。"
        } else {
            ""
        };
        let (control, message) = match self {
            Self::New => (Busy, "正在检查虚拟手柄驱动…".to_owned()),
            Self::Installing(_) => (
                Busy,
                "正在下载并安装虚拟手柄驱动。若 Windows 请求管理员授权，请确认。".to_owned(),
            ),
            Self::Checked(Ok(GamepadState::Ready)) if engine_forwards_gamepads => (
                Ready,
                format!("手柄转发已就绪：控制端连接的手柄会映射到这台电脑。{warning}"),
            ),
            Self::Checked(Ok(GamepadState::Ready)) => (
                Busy,
                "虚拟手柄驱动已就绪，等待重启串流引擎后启用手柄。".to_owned(),
            ),
            Self::Checked(Ok(GamepadState::RestartRequired)) => (
                Busy,
                "虚拟手柄驱动已安装，需要重启电脑后才能使用手柄。".to_owned(),
            ),
            Self::Checked(Ok(GamepadState::Missing)) => (
                Install,
                format!(
                    "未安装虚拟手柄驱动。安装后控制端的手柄才能操控这台电脑；未安装时键鼠串流不受影响。{warning}"
                ),
            ),
            Self::Checked(Ok(GamepadState::Starting)) => {
                (Install, "虚拟手柄驱动正在启动，请稍后重试。".to_owned())
            }
            Self::Checked(Ok(GamepadState::Problem(problem))) => (
                Install,
                format!("虚拟手柄驱动状态异常（问题代码 {problem}）。可重新安装。{warning}"),
            ),
            Self::Checked(Err(error)) => (
                Install,
                format!("{error}未安装驱动时键鼠串流不受影响。"),
            ),
        };
        let _ = ui.send(Event::Gamepad(control, message));
    }
}

/// Keeps what the host is asked to do while the engine is still coming up. The native window
/// disables its install button as soon as it sends the request, so a request that was merely
/// dropped would leave the user without a prompt and without a way to ask again.
#[derive(Default)]
struct StartupCommands {
    install_gamepad: bool,
}

impl StartupCommands {
    /// Returns true when the host has to stop.
    fn take(&mut self, command: Result<Action, RecvTimeoutError>) -> bool {
        match command {
            Ok(Action::Stop) | Err(RecvTimeoutError::Disconnected) => true,
            Ok(Action::InstallGamepad) => {
                self.install_gamepad = true;
                false
            }
            _ => false,
        }
    }

    fn install_requested(&self) -> bool {
        self.install_gamepad
    }
}

/// A driver that only became ready after the engine started takes effect on the next engine start.
fn needs_gamepad_restart(
    engine_forwards_gamepads: bool,
    outcome: &Result<GamepadState, String>,
) -> bool {
    !engine_forwards_gamepads && matches!(outcome, Ok(GamepadState::Ready))
}

pub fn profile_dir(options: &Options) -> Result<PathBuf, String> {
    if let Some(dir) = &options.state_dir {
        return Ok(dir.clone());
    }
    crate::bundle::appdata()
        .map(|root| root.join("DemoHost"))
        .map_err(|e| e.to_string())
}

/// A failed startup may have been caused by another host. Hold the same profile and discovery
/// locks as a running host while handing the verified package to the installer.
pub fn reserve_failed_host(options: &Options) -> Result<(fs::File, UdpSocket), String> {
    let dir = profile_dir(options)?;
    if super::privacy::locked() != Some(false)
        || !matches!(dir.join(super::privacy::MARKER).try_exists(), Ok(false))
    {
        return Err("请解锁 Windows 并完成防窥显示恢复，再检查更新。".into());
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("flashlink-demo.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| "另一台主机进程仍在运行，请在它的主机菜单中检查更新。")?;
    let socket = UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, super::lan::DISCOVERY_PORT))
        .map_err(|_| "附近发现端口正在使用，请关闭其他主机实例后重新检查更新。")?;
    super::select_port(options.port, check_ports)?;
    Ok((lock, socket))
}

pub fn serve(
    options: &Options,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<(), String> {
    let _ = ui.send(Event::Status("正在准备 FlashLink 串流引擎…".into()));
    let engine = super::bundle::prepare_engine(options.sunshine.as_deref())
        .map_err(|e| format!("准备串流引擎失败：{e}"))?;
    let dir = std::path::absolute(profile_dir(options)?).map_err(|e| e.to_string())?;
    let mut setup = PrivacySetup::New;
    let mut gamepad = GamepadSetup::New;
    loop {
        if !wait_for_desktop(&dir, ui, commands)? {
            return Ok(());
        }
        let _ = ui.send(Event::Status("正在启动并验证串流引擎…".into()));
        match run_engine(
            options,
            &engine,
            &dir,
            ui,
            commands,
            &mut setup,
            &mut gamepad,
        )? {
            Exit::Stop => return Ok(()),
            Exit::DesktopChanged | Exit::Restart => {}
        }
    }
}

enum Exit {
    Stop,
    DesktopChanged,
    /// Start a new engine instance on the same profile, e.g. after a driver became available.
    Restart,
}

fn wait_for_desktop(
    dir: &Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<bool, String> {
    let mut last = None;
    let mut recovery: Option<Child> = None;
    loop {
        if super::privacy_shutdown::ending() {
            // Windows is ending this session: never start a recovery it will terminate.
            super::privacy_vdd_service::notify_ending();
            return Ok(false);
        }
        let pending = dir
            .join(super::privacy::MARKER)
            .try_exists()
            .map_err(|e| e.to_string())?;
        let state = desktop_state(pending, super::privacy::locked());
        if state == Desktop::Ready {
            super::privacy::reconcile_deferred_restore(dir);
            return Ok(true);
        }
        if last != Some(state) {
            let _ = ui.send(Event::Paused(state));
            last = Some(state);
        }
        if pending {
            if let Some(child) = recovery.as_mut() {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    if !status.success() && dir.join(super::privacy::MARKER).exists() {
                        return Err("隐私恢复进程意外结束，请在本机检查显示后重新启动。".into());
                    }
                    recovery = None;
                }
            } else {
                recovery = super::privacy::recover_if_abandoned(dir)?;
            }
        }
        if matches!(
            commands.recv_timeout(Duration::from_millis(600)),
            Ok(Action::Stop) | Err(RecvTimeoutError::Disconnected)
        ) {
            return Ok(false);
        }
    }
}

/// Finish tearing down the old instance before reusing its ports and profile.
fn end_engine(handle: &OwnedHandle, exit: Exit) -> Result<Exit, String> {
    stream_runtime::kill(handle).map_err(|e| e.to_string())?;
    Ok(exit)
}

fn pause_engine(handle: &OwnedHandle) -> Result<Exit, String> {
    end_engine(handle, Exit::DesktopChanged)
}

fn start_runtime(
    runtime: &Runtime,
    base: u16,
    gamepad: bool,
    commands: &Receiver<Action>,
    startup: &mut StartupCommands,
) -> Result<Option<(stream_runtime::Lease, Api, u32, OwnedHandle)>, String> {
    let path = runtime.dir.join("engine.log");
    let log = StartupLog::watch(&path);
    let failure = |e| format!("{e}\r\n{}", log.note());
    let lease = runtime.start(base, gamepad).map_err(failure)?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if super::privacy_shutdown::ending() {
            super::privacy_vdd_service::notify_ending();
            return Ok(None);
        }
        if super::privacy::locked() != Some(false) {
            break;
        }
        if ready(base).unwrap_or(false) {
            let api = runtime.api(base).map_err(failure)?;
            let pid = api.secure_desktop_process().map_err(failure)?;
            let handle = stream_runtime::process(pid).map_err(|e| e.to_string())?;
            return Ok(Some((lease, api, pid, handle)));
        }
        if let Some(reason) = lease.stop_reason().map_err(|e| e.to_string())? {
            return Err(format!("{reason}\r\n{}", log.note()));
        }
        if startup.take(commands.recv_timeout(Duration::from_millis(150))) {
            return Ok(None);
        }
    }
    Err(format!("系统串流引擎未就绪。\r\n{}", log.note()))
}

fn run_engine(
    options: &Options,
    engine: &super::bundle::Engine,
    dir: &Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
    setup: &mut PrivacySetup,
    gamepad: &mut GamepadSetup,
) -> Result<Exit, String> {
    let base = super::select_port(options.port, check_ports)?;
    let engine_dir = engine.path.parent().ok_or("引擎目录无效")?;
    if !engine.isolated {
        let program_data = env::var_os("ProgramData").map(PathBuf::from);
        check_legacy_recovery(engine_dir, program_data.as_deref())?;
    }
    // Sunshine forwards client gamepads only while Windows can attach a virtual gamepad, and only
    // when this engine instance was started with them. The card reports the same detection.
    let driver = super::gamepad::detect().map_err(|e| format!("无法检查虚拟手柄驱动：{e}"));
    let engine_forwards_gamepads = matches!(driver, Ok(GamepadState::Ready));
    let profile = Profile::prepare(dir, base, engine_forwards_gamepads)
        .map_err(|e| format!("无法打开主机配置。请确认 FlashLink 只运行了一次。\r\n{e}"))?;
    if matches!(setup, PrivacySetup::New) {
        setup.start(SetupAction::Startup);
        setup.show(ui);
    }
    gamepad.begin_session(&driver);
    gamepad.show(ui, engine_forwards_gamepads);
    let mut startup = StartupCommands::default();
    let supports_runtime = options.sunshine.is_none() && options.state_dir.is_none();
    let mut runtime = supports_runtime
        .then(|| Runtime::prepare(&engine.path, dir))
        .flatten();
    if super::privacy_shutdown::ending() {
        super::privacy_vdd_service::notify_ending();
        return Ok(Exit::Stop);
    }
    runtime = runtime.filter(|runtime| runtime.matches_profile(dir));
    let machine = match runtime.as_ref() {
        Some(runtime) => match start_runtime(
            runtime,
            base,
            engine_forwards_gamepads,
            commands,
            &mut startup,
        ) {
            Ok(Some(session)) => Some(session),
            Ok(None) => return Ok(Exit::Stop),
            Err(error) => {
                super::privacy::record(
                    dir,
                    &format!("stream_runtime_start_failed {}", error.replace("\r\n", " ")),
                );
                let _ = ui.send(Event::Status(format!(
                    "系统串流组件未就绪，正在启动普通串流：{error}"
                )));
                None
            }
        },
        None => None,
    };
    if super::privacy_shutdown::ending() {
        super::privacy_vdd_service::notify_ending();
        return Ok(Exit::Stop);
    }
    if machine.is_none() && super::privacy::locked() != Some(false) {
        return Ok(Exit::DesktopChanged);
    }
    let mut ordinary_job = None;
    let mut machine_lease = None;
    let cert;
    let key;
    let roster;
    let engine_path;
    let api;
    let engine_pid;
    let engine_handle;
    let capture_event;
    let system_engine = machine.is_some();
    if let Some((lease, manager, pid, handle)) = machine {
        let runtime = runtime.as_ref().unwrap();
        machine_lease = Some(lease);
        cert = runtime.dir.join("host.pem");
        key = runtime.dir.join("host.key");
        roster = runtime.dir.join("state.json");
        engine_path = runtime.exe.clone();
        api = manager;
        engine_pid = pid;
        engine_handle = handle;
        capture_event = crate::audio::capture_event(pid).map_err(|e| e.to_string())?;
        runtime.mirror_roster(dir);
    } else {
        cert = dir.join("flashlink-cert.pem");
        key = dir.join("flashlink-key.pem");
        roster = profile.paired_devices.clone();
        engine_path = engine.path.clone();
        let needs_identity = !cert.is_file();
        let credentials = Credentials::create(&profile.auth)?;
        let job = KillOnClose::new().map_err(|e| format!("创建进程管理器失败：{e}"))?;
        profile.remember_stream_log();
        let mut log = StartupLog::watch(&profile.log);
        let (stdout, stderr) = log
            .pipes()
            .map_err(|e| format!("无法读取串流引擎启动输出：{e}"))?;
        let mut child = Command::new(&engine.path)
            .current_dir(engine_dir)
            .env("FLASHLINK_ENGINE_STATE_DIR", dir)
            .arg(&profile.config)
            .args(&profile.overrides)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| format!("启动串流引擎 {} 失败：{e}", engine.path.display()))?;
        let early_exit = |exit| {
            format!(
                "串流引擎在端口 {base} 就绪前退出（{exit}）。\r\n{}",
                log.after_exit()
            )
        };
        if let Err(e) = job.attach(&child) {
            // A config failure can beat the host's first call to AssignProcessToJobObject.
            if let Ok(Some(exit)) = child.try_wait() {
                return Err(early_exit(exit));
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("无法管理串流进程：{e}\r\n{}", log.after_exit()));
        }
        ordinary_job = Some(job);
        engine_pid = child.id();
        engine_handle = child
            .as_handle()
            .try_clone_to_owned()
            .map_err(|e| e.to_string())?;
        // Create the route event before advertising the engine to clients.
        capture_event = crate::audio::capture_event(engine_pid)
            .map_err(|e| format!("无法初始化串流声音路由：{e}"))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        api = loop {
            if super::privacy_shutdown::ending() {
                super::privacy_vdd_service::notify_ending();
                let _ = end_engine(&engine_handle, Exit::Stop);
                return Ok(Exit::Stop);
            }
            if super::privacy::locked() != Some(false) {
                return pause_engine(&engine_handle);
            }
            if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
                return Err(early_exit(exit));
            }
            if startup.take(commands.recv_timeout(Duration::from_millis(210))) {
                return Ok(Exit::Stop);
            }
            if ready(base).unwrap_or(false) {
                let failure = |e| format!("引擎已监听，但本机管理验证失败：{e}\r\n{}", log.note());
                let api = Api::new(base, &cert, credentials).map_err(failure)?;
                api.pending().map_err(failure)?;
                break api;
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "等待串流引擎在端口 {base} 就绪超时。\r\n{}",
                    log.note()
                ));
            }
        };
        drop(log);
        if supports_runtime && needs_identity && Runtime::prepare(&engine.path, dir).is_some() {
            return pause_engine(&engine_handle);
        }
        runtime = None;
    }
    let _ordinary_job = ordinary_job;
    let _machine_lease = machine_lease;
    if startup.install_requested() {
        gamepad.install(dir);
        gamepad.show(ui, engine_forwards_gamepads);
    }
    let name = env::var("COMPUTERNAME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "FlashLink PC".into());
    let secure_desktop_available = runtime.is_some();
    let nearby = Nearby::start(
        base,
        &name,
        "Windows 电脑",
        &cert,
        &key,
        &roster,
        std::sync::Arc::new(crate::wallpaper::WallpaperCache::new(dir.to_owned())),
        std::sync::Arc::new(move || {
            !secure_desktop_available && crate::privacy::input_desktop_restricted()
        }),
    )
    .map_err(|e| format!("无法开启附近发现或安全配对。请关闭另一个 FlashLink 后重试。\r\n{e}"))?;
    let mut audio =
        crate::audio::Playback::new(&nearby, &api, ui, engine_pid, base, dir, capture_event);
    let _ = ui.send(Event::Online {
        base,
        exe: engine_path,
        engine_pid,
        system_engine,
        address: lan_address().unwrap_or_else(|| "等待局域网连接".into()),
    });
    let start_wan = || {
        super::wan::Host::start(
            dir,
            &engine.path,
            base,
            name.clone(),
            nearby.session_controls.clone(),
            ui,
        )
    };
    let mut wan = start_wan();
    setup.show(ui);
    let mut active: Option<(String, super::lan::Approval, Instant)> = None;
    let mut next_poll = Instant::now();
    let mut next_audio_poll = next_poll;
    let mut next_deferred = Instant::now();
    let mut failures = 0;
    let mut privacy = PrivacySession::new(
        dir,
        &nearby,
        &api,
        ui,
        engine_handle.try_clone().map_err(|e| e.to_string())?,
    );
    let mut guard_outcome = None;
    let mut last_media = None;
    let mut restart_for_gamepad = false;
    let mut gamepad_deferred = false;
    loop {
        if super::privacy_shutdown::ending() {
            // Windows is ending this session: stop the guard from protecting the desktop
            // and leave the engine to Windows instead of pausing or restarting it.
            if let Some(g) = privacy.guard.as_mut() {
                g.end_for_shutdown(dir);
            }
            // A guard that already exited cannot report this over its lease pipe.
            super::privacy_vdd_service::notify_ending();
            return Ok(Exit::Stop);
        }
        if let Some(owner) = setup.poll(&mut privacy.requested_owner, ui) {
            privacy.setup_finished(owner, active.is_some());
        }
        if let Some(outcome) = gamepad.poll() {
            if needs_gamepad_restart(engine_forwards_gamepads, &outcome) {
                restart_for_gamepad = true;
            }
            gamepad.show(ui, engine_forwards_gamepads);
        }
        if let Some(g) = privacy.guard.as_mut() {
            let exited = g.exited();
            let mut ending = false;
            for message in g.messages.try_iter() {
                if matches!(message.as_str(), "RECOVERING" | "RESTORED") {
                    ending = true;
                }
                privacy.confirmed = matches!(message.as_str(), "PRIVATE" | "GRACE");
                let (control, text) = match message.as_str() {
                    "PRIVATE" => (
                        PrivacyControl::Disable,
                        "防窥模式已开启，只有远程设备显示桌面。",
                    ),
                    "CONFIRMING" => (PrivacyControl::Busy, "正在确认实体屏已关闭…"),
                    "GRACE" => (
                        PrivacyControl::Disable,
                        "连接中断，正在等待已授权设备重新连接…",
                    ),
                    "DISPLAY_UNSTABLE" => (
                        PrivacyControl::Busy,
                        "显示配置不稳定，正在退出防窥模式并恢复实体屏。",
                    ),
                    "RECOVERING" => (PrivacyControl::Busy, "串流已结束，正在恢复实体屏。"),
                    "RESTORED" => (PrivacyControl::Busy, "已恢复原显示布局。"),
                    msg => {
                        if let Some(e) = msg.strip_prefix("ERROR ").or_else(|| {
                            (msg == "VISIBLE_FALLBACK").then_some("显示配置不稳定，实体屏已恢复。")
                        }) {
                            privacy.last_error = Some((e.to_owned(), Instant::now()));
                        }
                        guard_outcome = Some(
                            match msg {
                                "VISIBLE" => "已关闭防窥模式，原显示布局已恢复，串流继续。",
                                "VISIBLE_FALLBACK" => {
                                    "已自动关闭防窥模式，实体屏已恢复，串流继续。"
                                }
                                msg => msg.strip_prefix("ERROR ").unwrap_or(msg),
                            }
                            .to_owned(),
                        );
                        continue;
                    }
                };
                let _ = ui.send(Event::Privacy(control, text.into()));
            }
            let pending = dir
                .join(super::privacy::MARKER)
                .try_exists()
                .map_err(|e| e.to_string())?;
            if ending
                || (pending
                    && (exited
                        || stream_runtime::exit_status(&engine_handle)
                            .map_err(|e| e.to_string())?
                            .is_some()))
            {
                let _ = ui.send(Event::Paused(Desktop::Recovering));
                return pause_engine(&engine_handle);
            }
            if exited {
                privacy.guard = None;
                privacy.invalidate_availability();
                let _ = ui.send(Event::Privacy(
                    PrivacyControl::Enable,
                    guard_outcome
                        .take()
                        .unwrap_or_else(|| "防窥会话已结束。".into()),
                ));
            }
        }
        if let Some(exit) =
            stream_runtime::exit_status(&engine_handle).map_err(|e| e.to_string())?
        {
            // The guard marks its own process exit. This also covers the race where the child
            // exits after try_wait above but before RECOVERING arrives on the guard's stdout pipe.
            if exit.code() == Some(super::privacy::ENGINE_EXIT as i32)
                || super::privacy::locked() != Some(false)
                || (privacy.guard.is_some() && dir.join(super::privacy::MARKER).exists())
            {
                let _ = ui.send(Event::Paused(Desktop::Recovering));
                return Ok(Exit::DesktopChanged);
            }
            let machine_log = runtime
                .as_ref()
                .map(|runtime| runtime.dir.join("engine.log"));
            return Err(format!(
                "串流引擎已退出（{exit}）。\r\n{}",
                engine_log::log_note(machine_log.as_deref().unwrap_or(&profile.log))
            ));
        }
        let wait = next_audio_poll
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(150));
        let command = commands.recv_timeout(wait);
        let stopping_for_update = matches!(&command, Ok(Action::StopForUpdate));
        let check_update = stopping_for_update || matches!(&command, Ok(Action::CheckUpdateIdle));
        match command {
            Ok(Action::ReloadSignaling) => {
                drop(wan.take());
                wan = start_wan();
            }
            Ok(Action::GenerateWanPairCode) => {
                if !wan.as_ref().is_some_and(|w| w.open_pair_code()) {
                    let _ = ui.send(Event::WanPair(Some(crate::wan::WanPairInfo {
                        code: String::new(),
                        expires_in_secs: 0,
                        status: "跨网服务未能启动。请检查信令设置，重新开启本机被控后再试。".into(),
                    })));
                }
            }
            Ok(Action::CancelWanPairCode) => {
                if let Some(w) = &wan {
                    w.close_pair_code();
                }
                let _ = ui.send(Event::WanPair(None));
            }
            Ok(Action::SetPrivacy(enable)) => privacy.local(enable, setup, active.is_some()),
            Ok(Action::InstallGamepad) => {
                gamepad.install(dir);
                gamepad.show(ui, engine_forwards_gamepads);
            }
            Ok(Action::ListDevices) => {
                let _ = ui.send(Event::Devices(api.devices()));
            }
            Ok(Action::Revoke(uuid)) => {
                let status = match api.revoke(&uuid) {
                    Ok(()) => "已移除设备，下次连接需要重新授权。".into(),
                    Err(error) => format!("移除设备时出错：{error}"),
                };
                if let Some(runtime) = &runtime {
                    runtime.mirror_roster(dir);
                }
                let _ = ui.send(Event::Status(status));
            }
            Ok(Action::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(Exit::Stop),
            Ok(Action::Answer(id, allow))
                if active
                    .as_ref()
                    .is_some_and(|(current, _, _)| current == &id) =>
            {
                let (_, approval, deadline) = active.take().unwrap();
                let _ = ui.send(Event::Dismiss);
                let valid = Instant::now() < deadline;
                let requested =
                    (allow && valid).then_some((approval.pin.as_str(), approval.name.as_str()));
                let result = match (&runtime, requested) {
                    (Some(runtime), Some((pin, name))) => {
                        let result = stream_runtime::approve_pair(base, &id, pin, name);
                        runtime.mirror_roster(dir);
                        result
                    }
                    _ => api.respond(&id, requested),
                };
                let status = match result {
                    Ok(true) if allow && valid => "设备已配对，可以开始串流。".into(),
                    Ok(_) if !allow || !valid => "连接请求已拒绝或过期。".into(),
                    Ok(false) => "配对未完成，请在控制端重新发起连接。".into(),
                    Err(e) => format!("本机配对接口失败：{e}"),
                    _ => unreachable!(),
                };
                let _ = ui.send(Event::Status(status));
            }
            _ => {}
        }
        let gamepad_reply = if engine_forwards_gamepads {
            "GAMEPAD/1 READY\n"
        } else if restart_for_gamepad {
            "GAMEPAD/1 UNAVAILABLE 虚拟手柄驱动已安装，串流结束后将自动启用。\n"
        } else {
            "GAMEPAD/1 UNAVAILABLE 请先在电脑端「常规设置 → 手柄转发」安装虚拟手柄驱动。\n"
        };
        privacy.remote(setup, active.is_some(), gamepad_reply);
        if Instant::now() >= next_audio_poll || check_update {
            audio.poll();
            next_audio_poll = Instant::now() + audio.poll_interval();
        }
        if !check_update && Instant::now() < next_poll {
            continue;
        }
        next_poll = Instant::now() + Duration::from_millis(650);
        if super::privacy::locked() != Some(false) {
            if let Some(g) = privacy.guard.as_mut() {
                g.finish(dir, "guard_desktop_unavailable");
            }
            return pause_engine(&engine_handle);
        }
        privacy.heartbeat();
        // Only the scheduled poll reads the engine and roster for the UI.
        privacy.sync_availability(setup);
        if privacy.guard.is_none()
            && Instant::now() >= next_deferred
            && super::privacy::reconcile_deferred_restore(dir)
        {
            next_deferred = Instant::now() + Duration::from_millis(1500);
        }
        let pending = match api.pending() {
            Ok(p) => {
                failures = 0;
                p
            }
            Err(e) => {
                if check_update {
                    let _ = ui.send(Event::UpdateIdle(false));
                }
                failures += 1;
                if failures >= 3 {
                    if privacy.guard.is_some() {
                        super::privacy::record(dir, "guard_management_unavailable");
                    }
                    return Err(format!("无法与本机引擎通信：{e}。请重新开始。"));
                }
                continue;
            }
        };
        if restart_for_gamepad {
            // A driver that became ready while the engine runs only takes effect on the next start.
            let idle = active.is_none()
                && pending.is_empty()
                && privacy.guard.is_none()
                && audio.media_idle()
                && !nearby.may_resume();
            if idle {
                let _ = ui.send(Event::Gamepad(
                    GamepadControl::Busy,
                    "虚拟手柄驱动已就绪，正在重启串流引擎以启用手柄…".into(),
                ));
                return end_engine(&engine_handle, Exit::Restart);
            }
            if !gamepad_deferred {
                gamepad_deferred = true;
                let _ = ui.send(Event::Gamepad(
                    GamepadControl::Busy,
                    "虚拟手柄驱动已就绪。当前有设备正在串流，串流结束后会自动重启串流引擎以启用手柄。"
                        .into(),
                ));
            }
        }
        if check_update {
            let media_idle = audio.media_idle();
            if !media_idle {
                last_media = Some(Instant::now());
            }
            let idle = active.is_none()
                && pending.is_empty()
                && privacy.guard.is_none()
                && privacy.requested_owner.is_none()
                && !matches!(setup, PrivacySetup::Checking(..))
                && !nearby.may_resume()
                && media_idle
                && last_media.is_none_or(|seen| seen.elapsed() >= super::privacy_time::GRACE)
                && super::privacy::locked() == Some(false)
                && matches!(dir.join(super::privacy::MARKER).try_exists(), Ok(false));
            let _ = ui.send(Event::UpdateIdle(idle));
            if stopping_for_update && idle {
                let _ = ui.send(Event::StoppedForUpdate);
                return Ok(Exit::Stop);
            }
        }
        if let Some((id, _, deadline)) = &active {
            let present = pending.iter().any(|p| p.id == *id);
            if !present || Instant::now() >= *deadline {
                if present {
                    let _ = api.respond(id, None);
                }
                active = None;
                let _ = ui.send(Event::Dismiss);
                let _ = ui.send(Event::Status("请求已结束，等待设备连接。".into()));
            }
        }
        if active.is_none() {
            for p in pending {
                if privacy.guard.is_some() {
                    let _ = api.respond(&p.id, None);
                    continue;
                }
                if let Some(req) = nearby.take_request(p.address, &p.name) {
                    let _ = ui.send(Event::Ask {
                        id: p.id.clone(),
                        name: req.name.clone(),
                        address: p.address.to_string(),
                        code: req.code.clone(),
                    });
                    active = Some((p.id, req, Instant::now() + Duration::from_secs(45)));
                    break;
                }
            }
        }
    }
}

pub(crate) fn lan_address() -> Option<String> {
    // Connecting a datagram socket selects the default route without sending a packet.
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_startup_setup_never_activates_privacy() {
        let (ui, events) = mpsc::channel();
        let (done, task) = mpsc::channel();
        let mut setup = PrivacySetup::Checking(SetupAction::Startup, task);
        // An enable request cannot start another setup while first-run provisioning is in flight.
        setup.start(SetupAction::Enable);
        let mut old_request = Some([1; 32]);
        assert_eq!(setup.poll(&mut old_request, &ui), None);
        assert!(old_request.is_some());
        // A startup result must never blank the screen, even with a stale request.
        done.send(Ok(Readiness::Ready)).unwrap();
        assert_eq!(setup.poll(&mut old_request, &ui), None);
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Privacy(PrivacyControl::Enable, _))
        ));
        assert_eq!(setup.poll(&mut old_request, &ui), None);
    }

    #[test]
    fn an_install_keeps_its_result_and_a_finished_one_stays_retryable() {
        let (ui, events) = mpsc::channel();
        let (done, task) = mpsc::channel();
        let mut setup = GamepadSetup::Installing(task);
        assert_eq!(setup.poll(), None);
        done.send(Ok(GamepadState::Missing)).unwrap();
        assert_eq!(setup.poll(), Some(Ok(GamepadState::Missing)));
        assert_eq!(setup.poll(), None);
        setup.show(&ui, false);
        let Event::Gamepad(control, text) = events.recv().unwrap() else {
            panic!("missing gamepad state");
        };
        assert_eq!(control, GamepadControl::Install);
        assert!(text.contains("未安装"));
        assert!(text.contains("键鼠串流不受影响"));
    }

    #[test]
    fn a_running_driver_offers_nothing_and_a_failed_check_stays_retryable() {
        let (ui, events) = mpsc::channel();
        for (outcome, control) in [
            (Ok(GamepadState::Ready), GamepadControl::Ready),
            (Ok(GamepadState::RestartRequired), GamepadControl::Busy),
            (Err("安装失败".to_owned()), GamepadControl::Install),
        ] {
            let setup = GamepadSetup::Checked(outcome);
            setup.show(&ui, true);
            let Event::Gamepad(shown, _) = events.recv().unwrap() else {
                panic!("missing gamepad state");
            };
            assert_eq!(shown, control);
        }
    }

    #[test]
    fn a_new_engine_session_starts_from_the_detection_the_engine_used() {
        let (ui, events) = mpsc::channel();
        // The previous session ended with a running driver; this one starts without it, so the
        // card has to offer the install again instead of waiting for a restart that cannot help.
        let mut stale = GamepadSetup::Checked(Ok(GamepadState::Ready));
        stale.begin_session(&Ok(GamepadState::Missing));
        stale.show(&ui, false);
        let Event::Gamepad(control, text) = events.recv().unwrap() else {
            panic!("missing gamepad state");
        };
        assert_eq!(control, GamepadControl::Install);
        assert!(text.contains("未安装"), "{text}");

        // A driver that is ready again is reported as ready, not as waiting for a restart.
        let mut ready = GamepadSetup::Checked(Ok(GamepadState::Missing));
        ready.begin_session(&Ok(GamepadState::Ready));
        ready.show(&ui, true);
        let Event::Gamepad(control, _) = events.recv().unwrap() else {
            panic!("missing gamepad state");
        };
        assert_eq!(control, GamepadControl::Ready);

        // A running install keeps its receiver, so its result is never dropped.
        let (done, task) = mpsc::channel();
        let mut installing = GamepadSetup::Installing(task);
        installing.begin_session(&Ok(GamepadState::Missing));
        done.send(Err("安装失败".to_owned())).unwrap();
        assert_eq!(installing.poll(), Some(Err("安装失败".to_owned())));
    }

    #[test]
    fn an_install_request_survives_the_engine_startup_wait() {
        let mut startup = StartupCommands::default();
        assert!(!startup.take(Err(RecvTimeoutError::Timeout)));
        assert!(!startup.install_requested());
        // The window already disabled its button, so the request must not be dropped.
        assert!(!startup.take(Ok(Action::InstallGamepad)));
        assert!(startup.install_requested());
        assert!(!startup.take(Err(RecvTimeoutError::Timeout)));
        assert!(startup.install_requested());
        // Anything else keeps waiting; a stop still ends the host.
        assert!(!startup.take(Ok(Action::ListDevices)));
        assert!(startup.take(Ok(Action::Stop)));
        assert!(startup.take(Err(RecvTimeoutError::Disconnected)));
    }

    #[test]
    fn a_driver_that_became_ready_later_cannot_forward_gamepads_yet() {
        let (ui, events) = mpsc::channel();
        GamepadSetup::Checked(Ok(GamepadState::Ready)).show(&ui, false);
        let Event::Gamepad(control, text) = events.recv().unwrap() else {
            panic!("missing gamepad state");
        };
        assert_eq!(control, GamepadControl::Busy);
        assert!(text.contains("重启串流引擎"), "{text}");

        assert!(needs_gamepad_restart(false, &Ok(GamepadState::Ready)));
        assert!(!needs_gamepad_restart(true, &Ok(GamepadState::Ready)));
        assert!(!needs_gamepad_restart(false, &Ok(GamepadState::Starting)));
        assert!(!needs_gamepad_restart(false, &Err("检查失败".to_owned())));
    }

    #[test]
    fn consent_and_restart_results_release_the_pending_request() {
        let (ui, events) = mpsc::channel();
        let owner = [2; 32];
        for (outcome, can_retry) in [
            (Err("授权已取消".into()), true),
            (Ok(Readiness::RestartRequired), false),
        ] {
            let (done, task) = mpsc::channel();
            let mut setup = PrivacySetup::Checking(SetupAction::Enable, task);
            let mut request = Some(owner);
            done.send(outcome).unwrap();
            assert_eq!(setup.poll(&mut request, &ui), None);
            assert_eq!(request, None);
            let Event::Privacy(control, text) = events.recv().unwrap() else {
                panic!("missing privacy state")
            };
            assert_eq!(control == PrivacyControl::Install, can_retry);
            assert!(text.contains(if can_retry { "重试" } else { "重启" }));
            if !can_retry {
                assert!(text.contains("普通串流"));
            }
        }
        let (done, task) = mpsc::channel();
        let mut retry = PrivacySetup::Checking(SetupAction::Enable, task);
        let mut request = Some(owner);
        done.send(Ok(Readiness::Ready)).unwrap();
        assert_eq!(retry.poll(&mut request, &ui), Some(owner));
        assert_eq!(retry.poll(&mut request, &ui), None);
    }
}
