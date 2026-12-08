#[path = "service_privacy.rs"]
mod service_privacy;
use super::{
    check_legacy_recovery, check_ports,
    lan::Nearby,
    management::{Api, Credentials},
    privacy_driver::Readiness,
    privacy_time::{desktop_state, Desktop},
    profile::Profile,
    ready,
    windows_job::KillOnClose,
    Options,
};
use service_privacy::PrivacySession;
use std::{
    env, fs,
    net::UdpSocket,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    time::{Duration, Instant},
};

pub enum Event {
    Wan(crate::wan::Status),
    UpdateIdle(bool),
    StoppedForUpdate,
    Paused(Desktop),
    Privacy(PrivacyControl, String),
    Devices(Result<Vec<super::management::PairedDevice>, String>),
    Status(String),
    Online {
        base: u16,
        exe: PathBuf,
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
    CheckUpdateIdle,
    StopForUpdate,
    SetPrivacy(bool),
    ListDevices,
    Revoke(String),
    Answer(String, bool),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PrivacyControl {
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
        use PrivacyControl::{Busy, Enable};
        let (control, message) = match self {
            Self::New | Self::Checking(SetupAction::Startup, _) => (
                Busy,
                "正在检查本机防窥组件。普通串流可直接使用。".into(),
            ),
            Self::Checking(SetupAction::Enable, _) => (
                Busy,
                "正在检查防窥虚拟屏。若 Windows 请求 FlashLink 的管理员授权，请确认以配置显示驱动和服务。".into(),
            ),
            Self::Checked(Ok(Readiness::Ready)) => (
                Enable,
                "防窥模式已就绪，当前为普通模式。连接远程桌面后即可开启。".into(),
            ),
            Self::Checked(Ok(Readiness::RestartRequired)) => (
                Busy,
                "驱动已安装，Windows 要求重启电脑。重启后可开启防窥，当前仍可普通串流。".into(),
            ),
            Self::Checked(Err(e)) => (Enable, format!("{e}\r\n可在 Windows 主机上点击“开启防窥模式”重试。")),
        };
        let _ = ui.send(Event::Privacy(control, message));
    }
}

pub fn profile_dir(options: &Options) -> Result<PathBuf, String> {
    options
        .state_dir
        .clone()
        .or_else(|| {
            env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("FlashLink").join("DemoHost"))
        })
        .ok_or_else(|| "找不到当前 Windows 用户目录".into())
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
    loop {
        if !wait_for_desktop(&dir, ui, commands)? {
            return Ok(());
        }
        let _ = ui.send(Event::Status("正在启动并验证串流引擎…".into()));
        match run_engine(options, &engine, &dir, ui, commands, &mut setup)? {
            Exit::Stop => return Ok(()),
            Exit::DesktopChanged => {}
        }
    }
}

enum Exit {
    Stop,
    DesktopChanged,
}

fn wait_for_desktop(
    dir: &Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<bool, String> {
    let mut last = None;
    let mut recovery: Option<Child> = None;
    loop {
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

/// Finish tearing down the old instance before reusing its ports and profile on unlock.
fn pause_engine(child: &mut Child) -> Result<Exit, String> {
    if child.try_wait().map_err(|e| e.to_string())?.is_none() {
        child.kill().map_err(|e| e.to_string())?;
        child.wait().map_err(|e| e.to_string())?;
    }
    Ok(Exit::DesktopChanged)
}

fn run_engine(
    options: &Options,
    engine: &super::bundle::Engine,
    dir: &Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
    setup: &mut PrivacySetup,
) -> Result<Exit, String> {
    let base = super::select_port(options.port, check_ports)?;
    let engine_dir = engine.path.parent().ok_or("引擎目录无效")?;
    if !engine.isolated {
        let program_data = env::var_os("ProgramData").map(PathBuf::from);
        check_legacy_recovery(engine_dir, program_data.as_deref())?;
    }
    let profile = Profile::prepare(dir, base)
        .map_err(|e| format!("无法打开主机配置。请确认 FlashLink 只运行了一次。\r\n{e}"))?;
    if matches!(setup, PrivacySetup::New) {
        setup.start(SetupAction::Startup);
        setup.show(ui);
    }
    let cert = dir.join("flashlink-cert.pem");
    let key = dir.join("flashlink-key.pem");
    let creds = Credentials::create(&profile.auth)?;
    let name = env::var("COMPUTERNAME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "FlashLink PC".into());
    let job = KillOnClose::new().map_err(|e| format!("创建进程管理器失败：{e}"))?;
    profile.remember_stream_log();
    let mut child = Command::new(&engine.path)
        .current_dir(engine_dir)
        .env("FLASHLINK_ENGINE_STATE_DIR", dir)
        .arg(&profile.config)
        .args(&profile.overrides)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| format!("启动串流引擎 {} 失败：{e}", engine.path.display()))?;
    if let Err(e) = job.attach(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("无法管理串流进程：{e}"));
    }
    // A paired client can reconnect as soon as the engine starts listening.
    // Give its first capture object the route event before waiting for readiness.
    let capture_event = crate::audio::capture_event(child.id())
        .map_err(|e| format!("无法初始化串流声音路由：{e}"))?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let api = loop {
        if super::privacy::locked() != Some(false) {
            return pause_engine(&mut child);
        }
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!(
                "串流引擎在端口 {base} 就绪前退出（{exit}）。\r\n{}",
                log_note(&profile.log)
            ));
        }
        if matches!(
            commands.recv_timeout(Duration::from_millis(210)),
            Ok(Action::Stop) | Err(RecvTimeoutError::Disconnected)
        ) {
            return Ok(Exit::Stop);
        }
        if ready(base).unwrap_or(false) {
            // Authenticate against the private TLS certificate and freshly generated manager
            // credentials before advertising the host or calling it ready.
            let api = Api::new(base, &cert, creds)?;
            api.pending().map_err(|e| {
                format!(
                    "引擎已监听，但本机管理验证失败：{e}\r\n{}",
                    log_note(&profile.log)
                )
            })?;
            break api;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "等待串流引擎在端口 {base} 就绪超时。\r\n{}",
                log_note(&profile.log)
            ));
        }
    };
    let nearby = Nearby::start(base, &name, &cert, &key).map_err(|e| {
        format!("无法开启附近发现或安全配对。请关闭另一个 FlashLink 后重试。\r\n{e}")
    })?;
    let mut audio =
        crate::audio::Playback::new(&nearby, &api, ui, child.id(), base, dir, capture_event);
    let _ = ui.send(Event::Online {
        base,
        exe: engine.path.clone(),
        address: lan_address().unwrap_or_else(|| "等待局域网连接".into()),
    });
    let start_wan = || {
        let ui = (*ui).clone();
        super::wan::Host::start(
            dir,
            &engine.path,
            base,
            nearby.session_controls.clone(),
            None,
            move |status| {
                let _ = ui.send(Event::Wan(status));
            },
        )
    };
    let mut wan = start_wan();
    setup.show(ui);
    let mut active: Option<(String, super::lan::Approval, Instant)> = None;
    let mut next_poll = Instant::now();
    let mut next_audio_poll = next_poll;
    let mut next_deferred = Instant::now();
    let mut failures = 0;
    let mut privacy = PrivacySession::new(dir, &nearby, &api, ui, child.id());
    let mut guard_outcome = None;
    let mut last_media = None;
    loop {
        if let Some(owner) = setup.poll(&mut privacy.requested_owner, ui) {
            privacy.setup_finished(owner, active.is_some());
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
                || (pending && (exited || child.try_wait().map_err(|e| e.to_string())?.is_some()))
            {
                let _ = ui.send(Event::Paused(Desktop::Recovering));
                return pause_engine(&mut child);
            }
            if exited {
                privacy.guard = None;
                let _ = ui.send(Event::Privacy(
                    PrivacyControl::Enable,
                    guard_outcome
                        .take()
                        .unwrap_or_else(|| "防窥会话已结束。".into()),
                ));
            }
        }
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            // The guard marks its own process exit. This also covers the race where the child
            // exits after try_wait above but before RECOVERING arrives on the guard's stdout pipe.
            if exit.code() == Some(super::privacy::ENGINE_EXIT as i32)
                || (privacy.guard.is_some() && dir.join(super::privacy::MARKER).exists())
            {
                let _ = ui.send(Event::Paused(Desktop::Recovering));
                return Ok(Exit::DesktopChanged);
            }
            return Err(format!(
                "串流引擎已退出（{exit}）。\r\n{}",
                log_note(&profile.log)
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
            Ok(Action::SetPrivacy(enable)) => privacy.local(enable, setup, active.is_some()),
            Ok(Action::ListDevices) => {
                let _ = ui.send(Event::Devices(api.devices()));
            }
            Ok(Action::Revoke(uuid)) => {
                let status = match api.revoke(&uuid) {
                    Ok(()) => "已移除设备，下次连接需要重新授权。".into(),
                    Err(error) => format!("移除设备时出错：{error}"),
                };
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
                let result = api.respond(
                    &id,
                    (allow && valid).then_some((approval.pin.as_str(), approval.name.as_str())),
                );
                let status = match result {
                    Ok(true) if allow && valid => "设备已配对，可以开始串流。".into(),
                    Ok(_) if !allow || !valid => "连接请求已拒绝或过期。".into(),
                    Ok(false) => "配对未完成，请在手机或平板上重新连接。".into(),
                    Err(e) => format!("本机配对接口失败：{e}"),
                    _ => unreachable!(),
                };
                let _ = ui.send(Event::Status(status));
            }
            _ => {}
        }
        privacy.remote(setup, active.is_some());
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
            return pause_engine(&mut child);
        }
        privacy.heartbeat();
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
                let _ = ui.send(Event::Status("请求已结束，等待手机或平板连接。".into()));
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

fn log_note(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let mut details = String::new();
    if let Ok(mut file) = fs::File::open(path) {
        let len = file.metadata().map(|s| s.len()).unwrap_or(0);
        let _ = file.seek(SeekFrom::Start(len.saturating_sub(8192)));
        let mut bytes = Vec::new();
        let _ = file.take(8192).read_to_end(&mut bytes);
        if let Some(line) = String::from_utf8_lossy(&bytes)
            .lines()
            .rev()
            .find(|line| line.contains("Fatal:") || line.contains("Error:"))
        {
            details = line.chars().take(230).collect();
        }
    }
    format!("{details}\r\n日志：{}", path.display())
}

fn lan_address() -> Option<String> {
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
            assert_eq!(control == PrivacyControl::Enable, can_retry);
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
