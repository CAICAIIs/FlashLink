//! macOS 14.2+ host service orchestration: supervises Sunshine, LAN discovery/mTLS,
//! optional experimental WAN P2P bridge, screen-lock pause/resume, and idle-sleep prevention.
#[cfg(target_os = "macos")]
use crate::{
    engine::{profile_dir, resolve_engine, resolve_wan_bridge, Engine},
    native::{
        ensure_supported_os, host_display_name, permissions, screen_locked, Permissions, SleepGuard,
    },
    process_guard::{MacBridgeSpawner, ProcessGuard},
};
use flashlink_host_core::management::PairedDevice;
use flashlink_host_core::wan;
#[cfg(target_os = "macos")]
use flashlink_host_core::{
    lan::{Approval, Nearby, StreamOp},
    management::{Api, Credentials},
    profile::{
        check_legacy_recovery, check_ports, lan_address, log_note, ready, select_port, Options,
        Profile,
    },
    wallpaper::NoopWallpaperProvider,
};
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::{
    process::{Command, Stdio},
    sync::{
        mpsc::{Receiver, RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopState {
    Locked,
}

#[allow(dead_code)]
pub enum Event {
    Wan(wan::Status),
    Paused(DesktopState),
    Devices(Result<Vec<PairedDevice>, String>),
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

#[allow(dead_code)]
pub enum Action {
    ReloadSignaling,
    ListDevices,
    Revoke(String),
    Answer(String, bool),
    Stop,
}

#[cfg(target_os = "macos")]
fn permission_summary(perms: Permissions) -> Option<String> {
    let mut missing = Vec::new();
    if !perms.screen_recording {
        missing.push("屏幕录制（Screen Recording）");
    }
    if !perms.accessibility {
        missing.push("辅助功能（Accessibility）");
    }
    if missing.is_empty() {
        None
    } else {
        Some(format!(
            "缺少 macOS 权限：{}。请前往「系统设置 → 隐私与安全性」授权，或运行 `--request-permissions`。",
            missing.join("、")
        ))
    }
}

#[cfg(target_os = "macos")]
enum Exit {
    Stop,
    DesktopChanged,
}

#[cfg(target_os = "macos")]
pub fn serve(
    options: &Options,
    experimental_wan: bool,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<(), String> {
    let version = ensure_supported_os()?;
    let _ = ui.send(Event::Status(format!(
        "macOS {version} 环境检查通过，正在准备 FlashLink 串流引擎…"
    )));
    if let Some(warning) = permission_summary(permissions()) {
        let _ = ui.send(Event::Status(warning));
    }
    let engine = resolve_engine(options.sunshine.as_deref())?;
    let dir = std::path::absolute(profile_dir(options)?).map_err(|e| e.to_string())?;
    let _sleep_guard = SleepGuard::acquire();
    loop {
        if !wait_for_unlocked_desktop(ui, commands) {
            return Ok(());
        }
        let _ = ui.send(Event::Status("正在启动并验证 macOS 串流引擎…".into()));
        match run_engine(options, experimental_wan, &engine, &dir, ui, commands)? {
            Exit::Stop => return Ok(()),
            Exit::DesktopChanged => {}
        }
    }
}

#[cfg(target_os = "macos")]
fn wait_for_unlocked_desktop(ui: &Sender<Event>, commands: &Receiver<Action>) -> bool {
    let mut notified = false;
    loop {
        if screen_locked() != Some(true) {
            return true;
        }
        if !notified {
            let _ = ui.send(Event::Paused(DesktopState::Locked));
            notified = true;
        }
        if matches!(
            commands.recv_timeout(Duration::from_millis(600)),
            Ok(Action::Stop) | Err(RecvTimeoutError::Disconnected)
        ) {
            return false;
        }
    }
}

#[cfg(target_os = "macos")]
fn handle_stream_requests(nearby: &Nearby, api: &Api, active_sessions_supported: &mut bool) {
    for req in nearby.control_requests() {
        let reply = match req.op {
            StreamOp::Privacy(_) => {
                "PRIVACY/1 UNAVAILABLE macOS 端暂不启用防窥模式\n".to_owned()
            }
            StreamOp::Gamepad => {
                "GAMEPAD/1 UNAVAILABLE macOS 主机暂不支持虚拟手柄。\n".to_owned()
            }
            StreamOp::Shortcut(..) => "SHORTCUT/1 UNAVAILABLE\n".into(),
            StreamOp::Desktop | StreamOp::VirtualDesktop(_) => "DESKTOP/1 UNAVAILABLE\n".into(),
            StreamOp::Displays(selection) => {
                if !*active_sessions_supported {
                    "DISPLAYS/1 UNAVAILABLE\n".into()
                } else {
                    match api.media_sessions() {
                        Ok(sessions) => {
                            let matching: Vec<_> =
                                sessions.iter().filter(|s| s.owner == req.owner).collect();
                            if matching.len() == 1 && req.received_at >= matching[0].started_by {
                                api.displays(matching[0].id, selection.as_deref(), req.deadline)
                                    .unwrap_or_else(|_| "DISPLAYS/1 UNAVAILABLE\n".into())
                            } else {
                                "DISPLAYS/1 UNAVAILABLE\n".into()
                            }
                        }
                        Err(err) => {
                            // Upstream Sunshine does not expose `active_sessions`; stop retrying
                            // management TLS requests for this engine instance once detected.
                            if err.contains("活跃会话") {
                                *active_sessions_supported = false;
                            }
                            "DISPLAYS/1 UNAVAILABLE\n".into()
                        }
                    }
                }
            }
        };
        let _ = req.reply.send(reply);
    }
}

#[cfg(target_os = "macos")]
fn run_engine(
    options: &Options,
    experimental_wan: bool,
    engine: &Engine,
    dir: &std::path::Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<Exit, String> {
    let base = select_port(options.port, check_ports)?;
    let engine_dir = engine.path.parent().ok_or("引擎目录无效")?;
    if !engine.isolated {
        check_legacy_recovery(engine_dir, None)?;
    }
    let profile = Profile::prepare_with_overrides(dir, base, &["controller=disabled"])
        .map_err(|e| format!("无法打开主机配置。请确认 FlashLink 只运行了一次。\n{e}"))?;
    let cert = dir.join("flashlink-cert.pem");
    let key = dir.join("flashlink-key.pem");
    let creds = Credentials::create(&profile.auth)?;
    let name = host_display_name();
    let name = if name.is_empty() {
        "FlashLink Mac".into()
    } else {
        name
    };
    profile.remember_stream_log();
    let mut cmd = Command::new(&engine.path);
    cmd.current_dir(engine_dir)
        .env("FLASHLINK_ENGINE_STATE_DIR", dir)
        .arg(&profile.config)
        .args(&profile.overrides)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let (mut child, guard) = ProcessGuard::spawn(&mut cmd)
        .map_err(|e| format!("启动串流引擎 {} 失败：{e}", engine.path.display()))?;
    let result = supervise_engine(
        engine,
        experimental_wan,
        dir,
        base,
        &profile,
        &cert,
        &key,
        creds,
        &name,
        &mut child,
        ui,
        commands,
    );
    guard.terminate_child(&mut child, Duration::from_secs(2));
    result
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn supervise_engine(
    engine: &Engine,
    experimental_wan: bool,
    dir: &std::path::Path,
    base: u16,
    profile: &Profile,
    cert: &std::path::Path,
    key: &std::path::Path,
    creds: Credentials,
    name: &str,
    child: &mut std::process::Child,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<Exit, String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let api = loop {
        if screen_locked() == Some(true) {
            return Ok(Exit::DesktopChanged);
        }
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!(
                "串流引擎在端口 {base} 就绪前退出（{exit}）。\n{}",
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
            let api = Api::new(base, cert, creds)?;
            api.pending().map_err(|e| {
                format!(
                    "引擎已监听，但本机管理验证失败：{e}\n{}",
                    log_note(&profile.log)
                )
            })?;
            break api;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "等待串流引擎在端口 {base} 就绪超时。\n{}",
                log_note(&profile.log)
            ));
        }
    };

    // Phase 1 keeps basic system audio streaming via Sunshine/Moonlight and leaves automatic
    // CoreAudio host muting/recovery disabled until per-channel mute and UID recovery land.
    let nearby = Nearby::start_with_audio_control(
        base,
        name,
        "Mac 电脑",
        cert,
        key,
        &profile.paired_devices,
        Arc::new(NoopWallpaperProvider),
        Arc::new(|| false),
        false,
    )
    .map_err(|e| {
        format!("无法开启附近发现或安全配对。请关闭另一个 FlashLink 后重试。\n{e}")
    })?;
    let _ = ui.send(Event::Online {
        base,
        exe: engine.path.clone(),
        address: lan_address().unwrap_or_else(|| "等待局域网连接".into()),
    });

    let start_wan = || {
        if !experimental_wan {
            return None;
        }
        let events = ui.clone();
        let host = wan::Host::start(
            dir,
            resolve_wan_bridge(&engine.path),
            base,
            nearby.session_controls.clone(),
            MacBridgeSpawner,
            move |status| {
                let _ = events.send(Event::Wan(status));
            },
        );
        if host.is_none() {
            let _ = ui.send(Event::Wan(wan::Status::new(
                wan::Registration::ComponentUnavailable,
            )));
        }
        host
    };
    let mut wan = start_wan();
    let mut active: Option<(String, Approval, Instant)> = None;
    let mut active_sessions_supported = true;
    let mut next_poll = Instant::now();
    let mut failures = 0;

    loop {
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!(
                "串流引擎已退出（{exit}）。\n{}",
                log_note(&profile.log)
            ));
        }
        match commands.recv_timeout(Duration::from_millis(150)) {
            Ok(Action::ReloadSignaling) => {
                if experimental_wan {
                    drop(wan.take());
                    wan = start_wan();
                }
            }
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

        handle_stream_requests(&nearby, &api, &mut active_sessions_supported);

        if Instant::now() < next_poll {
            continue;
        }
        next_poll = Instant::now() + Duration::from_millis(650);

        if screen_locked() == Some(true) {
            return Ok(Exit::DesktopChanged);
        }

        let pending = match api.pending() {
            Ok(p) => {
                failures = 0;
                p
            }
            Err(e) => {
                failures += 1;
                if failures >= 3 {
                    return Err(format!("无法与本机引擎通信：{e}。请重新启动。"));
                }
                continue;
            }
        };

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
