//! Loopback NDJSON bridge between `flashlink-host-macos` and the Flutter desktop UI
//! (`apps/flashlink_host`), speaking `flashlink_host_core::ui_protocol` v1.
#[cfg(target_os = "macos")]
use crate::{
    engine::profile_dir,
    native::host_display_name,
    process_guard::ProcessGuard,
    service::{self, Action, DesktopState, Event},
    shutdown,
};
#[cfg(target_os = "macos")]
use flashlink_host_core::{
    profile::Options,
    ui_protocol::{
        ClientMsg, ConsentRequest, ControlKind, DeviceInfo, EngineInfo, EngineState, GamepadInfo,
        GamepadKind, PrivacyInfo, ServerMsg, Snapshot, UpdateInfo, UpdateState, ENV_FRONTEND,
        ENV_PORT, ENV_TOKEN, MAX_LINE, PROTOCOL,
    },
    wan, wan_http,
};
#[cfg(target_os = "macos")]
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
const LOG_TAIL: u64 = 256 * 1024;
#[cfg(target_os = "macos")]
const HANDSHAKE: Duration = Duration::from_secs(10);

#[cfg(target_os = "macos")]
fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| format!("生成界面鉴权令牌失败：{e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(target_os = "macos")]
struct ServiceGuard {
    action_tx: mpsc::Sender<Action>,
    worker: Option<thread::JoinHandle<()>>,
}

#[cfg(target_os = "macos")]
impl ServiceGuard {
    fn spawn<F>(events: mpsc::Sender<Event>, run_service: F) -> Result<Self, String>
    where
        F: FnOnce(&mpsc::Sender<Event>, &mpsc::Receiver<Action>) -> Result<(), String>
            + Send
            + 'static,
    {
        let (action_tx, action_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("FlashLink macOS service".into())
            .spawn(move || {
                if let Err(err) = run_service(&events, &action_rx) {
                    let _ = events.send(Event::Failed(err));
                }
            })
            .map_err(|e| format!("无法启动 macOS 服务线程：{e}"))?;
        Ok(Self {
            action_tx,
            worker: Some(worker),
        })
    }

    fn send(&self, action: Action) {
        let _ = self.action_tx.send(action);
    }

    fn stop(&mut self) {
        let _ = self.action_tx.send(Action::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for ServiceGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "macos")]
struct UiChildGuard(Option<(Child, ProcessGuard)>);

#[cfg(target_os = "macos")]
impl UiChildGuard {
    fn is_some(&self) -> bool {
        self.0.is_some()
    }
}

#[cfg(target_os = "macos")]
impl Drop for UiChildGuard {
    fn drop(&mut self) {
        if let Some((mut child, guard)) = self.0.take() {
            guard.terminate_child(&mut child, Duration::from_secs(1));
        }
    }
}

#[cfg(target_os = "macos")]
struct HostState {
    signaling: Option<wan_http::SignalSettings>,
    wan: Option<wan::Status>,
    host_name: String,
    engine: EngineInfo,
    address: Option<String>,
    port: Option<u16>,
    consent: Option<ConsentRequest>,
    devices: Option<Vec<DeviceInfo>>,
    dirty: bool,
}

#[cfg(target_os = "macos")]
impl HostState {
    fn new(signaling: Option<wan_http::SignalSettings>) -> Self {
        let name = host_display_name();
        Self {
            signaling,
            wan: None,
            host_name: if name.is_empty() {
                "Mac 电脑".into()
            } else {
                name
            },
            engine: EngineInfo {
                state: EngineState::Starting,
                title: "正在启动 macOS 串流引擎…".into(),
                details: "阶段一局域网预览：支持配对、桌面画面、系统声音与输入。".into(),
            },
            address: None,
            port: None,
            consent: None,
            devices: None,
            dirty: true,
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            signaling: self.signaling.clone(),
            wan: self.wan,
            wan_pair: None,
            host_enabled: true,
            client: None,
            host_name: self.host_name.clone(),
            host_version: format!("macOS {}", flashlink_update::WINDOWS_VERSION),
            engine: self.engine.clone(),
            address: self.address.clone(),
            port: self.port,
            consent: self.consent.clone(),
            privacy: PrivacyInfo {
                control: ControlKind::Busy,
                active: false,
                message: "macOS 端暂不启用防窥模式。".into(),
                can_enable: false,
                condition: None,
            },
            gamepad: GamepadInfo {
                control: GamepadKind::Busy,
                message: "macOS 阶段一暂不支持虚拟手柄转发。".into(),
            },
            devices: self.devices.clone(),
            update: UpdateInfo {
                state: UpdateState::Idle,
                text: "macOS 在线更新将在后续阶段接入。".into(),
                progress: None,
                offer: None,
            },
            firewall_available: false,
            firewall_busy: false,
            report_busy: false,
        }
    }

    fn apply(&mut self, event: Event) -> Option<ServerMsg> {
        match event {
            Event::Wan(status) => {
                self.wan = Some(status);
                self.dirty = true;
                None
            }
            Event::Paused(DesktopState::Locked) => {
                self.engine = EngineInfo {
                    state: EngineState::Paused,
                    title: "屏幕已锁定".into(),
                    details: "解锁 Mac 后会自动恢复局域网发现与串流。".into(),
                };
                self.consent = None;
                self.dirty = true;
                None
            }
            Event::Status(text) => {
                self.engine.details = text;
                self.dirty = true;
                None
            }
            Event::Online { base, address, .. } => {
                self.address = Some(address.clone());
                self.port = Some(base);
                self.engine = EngineInfo {
                    state: EngineState::Online,
                    title: "已就绪，等待手机或平板连接".into(),
                    details: format!("局域网地址：{address} · 基准端口：{base}"),
                };
                self.dirty = true;
                None
            }
            Event::Ask {
                id,
                name,
                address,
                code,
            } => {
                self.consent = Some(ConsentRequest {
                    id,
                    name,
                    address,
                    code,
                });
                self.dirty = true;
                None
            }
            Event::Dismiss => {
                self.consent = None;
                self.dirty = true;
                None
            }
            Event::Failed(message) => {
                self.engine = EngineInfo {
                    state: EngineState::Failed,
                    title: "主机未就绪".into(),
                    details: message,
                };
                self.consent = None;
                self.dirty = true;
                None
            }
            Event::Devices(Ok(list)) => {
                let devices: Vec<_> = list
                    .into_iter()
                    .map(|d| DeviceInfo {
                        id: d.uuid,
                        name: d.name,
                        enabled: d.enabled,
                    })
                    .collect();
                self.devices = Some(devices.clone());
                self.dirty = true;
                Some(ServerMsg::Devices { devices })
            }
            Event::Devices(Err(message)) => Some(ServerMsg::Error {
                code: "devices_failed".into(),
                message,
            }),
        }
    }
}

#[cfg(target_os = "macos")]
fn send_frame(stream: &mut TcpStream, msg: &ServerMsg) -> Result<(), String> {
    let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn read_logs(dir: &std::path::Path) -> (String, bool) {
    let path = dir.join("flashlink-sunshine.log");
    let Ok(mut file) = fs::File::open(&path) else {
        return ("暂无日志。".into(), false);
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = len > LOG_TAIL;
    if truncated {
        let _ = file.seek(SeekFrom::Start(len - LOG_TAIL));
    }
    let mut buf = Vec::new();
    let _ = file.take(LOG_TAIL).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    (wan_http::redact_builtin_endpoints(text), truncated)
}

#[cfg(target_os = "macos")]
fn read_hello_from<R: Read>(
    reader: &mut R,
    deadline: Instant,
    mut set_timeout: impl FnMut(Duration) -> io::Result<()>,
    should_stop: impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if should_stop() {
            return Ok(None);
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err("读取界面握手超时。".into());
        };
        set_timeout(remaining.min(Duration::from_millis(100))).map_err(|e| e.to_string())?;
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' || buf.len() as u64 >= MAX_LINE {
                    break;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("读取界面握手失败：{e}")),
        }
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| format!("界面握手编码无效：{e}"))
}

#[cfg(target_os = "macos")]
fn read_hello_line(
    reader: &mut BufReader<TcpStream>,
    deadline: Instant,
    should_stop: impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let socket = reader.get_ref().try_clone().map_err(|e| e.to_string())?;
    read_hello_from(
        reader,
        deadline,
        |timeout| socket.set_read_timeout(Some(timeout)),
        should_stop,
    )
}

#[cfg(target_os = "macos")]
fn verify_hello(hello_line: &str, expected_token: &str) -> Result<(), String> {
    match serde_json::from_str::<ClientMsg>(hello_line) {
        Ok(ClientMsg::Hello {
            token: peer_token,
            protocol,
        }) if peer_token == expected_token && protocol == PROTOCOL => Ok(()),
        _ => Err("界面桥接鉴权或协议版本校验失败。".into()),
    }
}

/// Run the loopback NDJSON UI bridge. If `FLASHLINK_HOST_UI_EXE` is set, launches the Flutter UI
/// automatically; otherwise prints `FLASHLINK_UI_PORT` and `FLASHLINK_UI_TOKEN` for a UI client.
#[cfg(target_os = "macos")]
pub fn run(options: Options, experimental_wan: bool) -> Result<(), String> {
    shutdown::install().map_err(|e| format!("无法注册退出信号：{e}"))?;

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|e| format!("无法绑定本机界面桥接端口：{e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    let token = random_token()?;

    let mut ui_child = UiChildGuard(None);
    if let Some(frontend) = env::var_os(ENV_FRONTEND) {
        let mut cmd = Command::new(frontend);
        cmd.env(ENV_PORT, port.to_string())
            .env(ENV_TOKEN, &token)
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let (child, guard) = ProcessGuard::spawn(&mut cmd)
            .map_err(|e| format!("启动 Flutter 主机界面失败：{e}"))?;
        ui_child = UiChildGuard(Some((child, guard)));
    } else {
        println!("{ENV_PORT}={port}");
        println!("{ENV_TOKEN}={token}");
        let _ = io::stdout().flush();
    }

    let (event_tx, event_rx) = mpsc::channel();
    let signaling = profile_dir(&options)
        .ok()
        .map(|dir| wan_http::SignalSettings::load(&dir));
    let mut state = HostState::new(signaling);
    let spawn_host = |events: mpsc::Sender<Event>| {
        let opts = options.clone();
        ServiceGuard::spawn(events, move |ev, act| {
            service::serve(&opts, experimental_wan, ev, act)
        })
    };
    let mut service = spawn_host(event_tx.clone())?;

    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let accept_deadline = Instant::now() + HANDSHAKE;
    let mut stream = loop {
        if shutdown::requested() {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {
                if ui_child.is_some() && Instant::now() >= accept_deadline {
                    return Err("等待 Flutter 控制面板连接超时。".into());
                }
                while let Ok(ev) = event_rx.try_recv() {
                    let _ = state.apply(ev);
                }
                thread::sleep(Duration::from_millis(30));
            }
            Err(e) => return Err(format!("界面桥接监听失败：{e}")),
        }
    };
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let Some(hello_line) =
        read_hello_line(&mut reader, Instant::now() + HANDSHAKE, shutdown::requested)?
    else {
        return Ok(());
    };
    verify_hello(&hello_line, &token)?;
    send_frame(
        &mut stream,
        &ServerMsg::Welcome {
            protocol: PROTOCOL,
            snapshot: Box::new(state.snapshot()),
        },
    )?;
    state.dirty = false;

    let (client_tx, client_rx) = mpsc::channel::<Result<ClientMsg, String>>();
    let _ = reader.get_ref().set_read_timeout(None);
    thread::Builder::new()
        .name("FlashLink UI reader".into())
        .spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                match (&mut reader).take(MAX_LINE).read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if line.trim().is_empty() {
                            continue;
                        }
                        let parsed = serde_json::from_str::<ClientMsg>(&line)
                            .map_err(|e| format!("无效指令：{e}"));
                        if client_tx.send(parsed).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = client_tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;

    let mut running = true;
    while running {
        if shutdown::requested() {
            let _ = send_frame(&mut stream, &ServerMsg::Quit);
            break;
        }
        while let Ok(ev) = event_rx.try_recv() {
            if let Some(msg) = state.apply(ev) {
                let _ = send_frame(&mut stream, &msg);
            }
        }
        if state.dirty {
            let _ = send_frame(
                &mut stream,
                &ServerMsg::Snapshot {
                    snapshot: Box::new(state.snapshot()),
                },
            );
            state.dirty = false;
        }
        match client_rx.recv_timeout(Duration::from_millis(80)) {
            Ok(Ok(msg)) => match msg {
                ClientMsg::RequestSnapshot => state.dirty = true,
                ClientMsg::ListDevices => service.send(Action::ListDevices),
                ClientMsg::RevokeDevice { id } => service.send(Action::Revoke(id)),
                ClientMsg::RespondConsent { id, allow } => {
                    service.send(Action::Answer(id, allow));
                }
                ClientMsg::ImportSignaling { profile, activate } => {
                    match profile_dir(&options).and_then(|dir| {
                        wan_http::SignalSettings::save(&dir, Some(&profile), activate)
                            .map_err(|e| e.to_string())?;
                        Ok(wan_http::SignalSettings::load(&dir))
                    }) {
                        Ok(settings) => {
                            state.signaling = Some(settings);
                            state.dirty = true;
                            if activate {
                                service.send(Action::ReloadSignaling);
                            }
                        }
                        Err(message) => {
                            let _ = send_frame(
                                &mut stream,
                                &ServerMsg::Error {
                                    code: "signaling_failed".into(),
                                    message,
                                },
                            );
                        }
                    }
                }
                ClientMsg::RestoreSignaling => {
                    if let Ok(dir) = profile_dir(&options) {
                        if wan_http::SignalSettings::save(&dir, None, false).is_ok() {
                            state.signaling = Some(wan_http::SignalSettings::load(&dir));
                            state.dirty = true;
                            service.send(Action::ReloadSignaling);
                        }
                    }
                }
                ClientMsg::RequestLogs => {
                    let dir = profile_dir(&options).unwrap_or_else(|_| PathBuf::from("."));
                    let (text, truncated) = read_logs(&dir);
                    let _ = send_frame(&mut stream, &ServerMsg::Logs { text, truncated });
                }
                ClientMsg::RestartEngine => {
                    service.stop();
                    service = spawn_host(event_tx.clone())?;
                    state.engine.state = EngineState::Starting;
                    state.dirty = true;
                }
                ClientMsg::StopEngine => {
                    service.send(Action::Stop);
                    state.engine.state = EngineState::Stopped;
                    state.engine.title = "串流引擎已停止".into();
                    state.dirty = true;
                }
                ClientMsg::QuitHost => {
                    let _ = send_frame(&mut stream, &ServerMsg::Quit);
                    running = false;
                }
                ClientMsg::TogglePrivacy
                | ClientMsg::InstallGamepadDriver
                | ClientMsg::RestoreDisplay
                | ClientMsg::ConfigureFirewall
                | ClientMsg::ExportReport
                | ClientMsg::RequestLicenses
                | ClientMsg::CheckUpdate
                | ClientMsg::RespondUpdate { .. }
                | ClientMsg::WindowVisibility { .. }
                | ClientMsg::SetHostEnabled { .. }
                | ClientMsg::GenerateWanPairCode
                | ClientMsg::CancelWanPairCode
                | ClientMsg::ClientScanLan
                | ClientMsg::ClientConnectLan { .. }
                | ClientMsg::ClientConnectManual { .. }
                | ClientMsg::ClientConnectPaired { .. }
                | ClientMsg::ClientPairWanCode { .. }
                | ClientMsg::ClientRetrySession { .. }
                | ClientMsg::ClientCancelSession
                | ClientMsg::ClientRemovePaired { .. }
                | ClientMsg::ClientRenamePaired { .. }
                | ClientMsg::ClientFocusPlayer
                | ClientMsg::ClientSetAppearance { .. }
                | ClientMsg::ClientSavePersonalTurn { .. }
                | ClientMsg::ClientClearPersonalTurn
                | ClientMsg::ClientSaveStreamSettings { .. }
                | ClientMsg::Hello { .. } => {}
            },
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => running = false,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    // Both `service` and `ui_child` are also cleaned up by RAII Drop on every exit path.
    drop(service);
    drop(ui_child);
    Ok(())
}

#[cfg(all(target_os = "macos", test))]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn service_guard_stops_worker_on_early_return_during_handshake() {
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_flag = stopped.clone();
        let outcome: Result<(), String> = (|| {
            let (event_tx, _event_rx) = mpsc::channel();
            let _service = ServiceGuard::spawn(event_tx, move |_, actions| {
                if matches!(actions.recv_timeout(Duration::from_secs(5)), Ok(Action::Stop)) {
                    stopped_flag.store(true, Ordering::Release);
                }
                Ok(())
            })?;
            verify_hello(r#"{"type":"hello","token":"wrong","protocol":1}"#, "expected")?;
            Ok(())
        })();
        assert!(outcome.is_err());
        assert!(
            stopped.load(Ordering::Acquire),
            "ServiceGuard must send Action::Stop and join worker on early ? error"
        );
    }

    #[test]
    fn ui_child_guard_terminates_process_group_on_drop() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("30");
        let (child, guard) = ProcessGuard::spawn(&mut cmd).unwrap();
        let pid = child.id() as libc::pid_t;
        {
            let _ui = UiChildGuard(Some((child, guard)));
        }
        // SAFETY: signal 0 only checks whether the previously spawned process group still exists.
        let rc = unsafe { libc::kill(-pid, 0) };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    #[test]
    fn read_hello_exits_cleanly_when_interrupted_by_shutdown_signal() {
        struct InterruptingReader {
            stopped: Arc<AtomicBool>,
        }

        impl Read for InterruptingReader {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                self.stopped.store(true, Ordering::Release);
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "interrupted by signal",
                ))
            }
        }

        let stopped = Arc::new(AtomicBool::new(false));
        let mut reader = InterruptingReader {
            stopped: stopped.clone(),
        };
        let result = read_hello_from(
            &mut reader,
            Instant::now() + Duration::from_secs(2),
            |_| Ok(()),
            || stopped.load(Ordering::Acquire),
        );
        assert_eq!(result, Ok(None));
    }
}
