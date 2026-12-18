//! macOS 14.2+ host service orchestration: supervises FlashLinkStream, LAN discovery/mTLS,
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
#[cfg(any(target_os = "macos", test))]
use flashlink_host_core::{
    lan::StreamOp,
    profile::{Profile, AUTOMATIC_PORTS},
};
#[cfg(target_os = "macos")]
use flashlink_host_core::{
    lan::{Approval, Nearby},
    management::{Api, Credentials},
    profile::{check_ports, lan_address, log_note, ready, select_port, Options},
    wallpaper::NoopWallpaperProvider,
};
use std::path::PathBuf;
#[cfg(any(target_os = "macos", test))]
use std::{
    path::Path,
    process::{Command, Stdio},
};
#[cfg(target_os = "macos")]
use std::{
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

#[cfg(any(target_os = "macos", test))]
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
    // Reject missing or stale installs before creating any user state.
    let mut initial = Some(resolve_engine(options.sunshine.as_deref())?);
    let dir = std::path::absolute(profile_dir(options)?).map_err(|e| e.to_string())?;
    let _sleep_guard = SleepGuard::acquire();
    with_profile(&dir, |profile| {
        if screen_locked() == Some(true) {
            initial = None;
            if !wait_for_unlocked_desktop(ui, commands) {
                return Ok(Exit::Stop);
            }
        }
        // The bundle might have changed while the previous process was stopped.
        let engine = match initial.take() {
            Some(engine) => engine,
            None => resolve_engine(options.sunshine.as_deref())?,
        };
        let base = select_port(options.port, check_ports)?;
        let _ = ui.send(Event::Status(format!(
            "已验证 FlashLinkStream {}（构建 {}），正在启动…",
            engine.version, engine.build_id
        )));
        run_engine(base, profile, experimental_wan, &engine, &dir, ui, commands)
    })
}

// One service owns the profile even while the screen is locked and its child is stopped.
#[cfg(any(target_os = "macos", test))]
fn with_profile(
    dir: &Path,
    mut run: impl FnMut(&Profile) -> Result<Exit, String>,
) -> Result<(), String> {
    let mut profile =
        Profile::prepare_with_overrides(dir, AUTOMATIC_PORTS[0], &["controller=disabled"])
            .map_err(|e| format!("无法打开主机配置。请确认 FlashLink 只运行了一次。\n{e}"))?;
    // A port may be taken during sleep. Supply it once per launch instead.
    profile
        .overrides
        .retain(|setting| !setting.starts_with("port="));
    loop {
        match run(&profile)? {
            Exit::Stop => return Ok(()),
            Exit::DesktopChanged => continue,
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

#[cfg(any(target_os = "macos", test))]
fn stream_reply(op: StreamOp) -> &'static str {
    match op {
        StreamOp::Privacy(_) => "PRIVACY/1 UNAVAILABLE macOS 端暂不启用防窥模式\n",
        StreamOp::Gamepad => "GAMEPAD/1 UNAVAILABLE macOS 主机暂不支持虚拟手柄。\n",
        StreamOp::Shortcut(..) => "SHORTCUT/1 UNAVAILABLE\n",
        StreamOp::Desktop | StreamOp::VirtualDesktop(_) => "DESKTOP/1 UNAVAILABLE\n",
        // confighttp's display route is Windows-only. Neither a session lookup
        // nor the subsequent display request can make it available on macOS.
        StreamOp::Displays(_) => "DISPLAYS/1 UNAVAILABLE\n",
    }
}

#[cfg(any(target_os = "macos", test))]
fn engine_command(
    engine: &Path,
    dir: &Path,
    profile: &Profile,
    base: u16,
) -> Result<Command, String> {
    let engine_dir = engine.parent().ok_or("引擎目录无效")?;
    let mut cmd = Command::new(engine);
    cmd.current_dir(engine_dir)
        .env("FLASHLINK_ENGINE_STATE_DIR", dir)
        .arg(&profile.config)
        .arg(format!("port={base}"))
        .args(&profile.overrides)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

#[cfg(target_os = "macos")]
fn run_engine(
    base: u16,
    profile: &Profile,
    experimental_wan: bool,
    engine: &Engine,
    dir: &Path,
    ui: &Sender<Event>,
    commands: &Receiver<Action>,
) -> Result<Exit, String> {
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
    let mut cmd = engine_command(&engine.path, dir, profile, base)?;
    let (mut child, guard) = ProcessGuard::spawn(&mut cmd)
        .map_err(|e| format!("启动串流引擎 {} 失败：{e}", engine.path.display()))?;
    let result = supervise_engine(
        engine,
        experimental_wan,
        dir,
        base,
        profile,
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

    // Keep basic system audio streaming enabled and leave automatic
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
    .map_err(|e| format!("无法开启附近发现或安全配对。请关闭另一个 FlashLink 后重试。\n{e}"))?;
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

        for request in nearby.control_requests() {
            let _ = request.reply.send(stream_reply(request.op).into());
        }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_queries_and_switches_are_unavailable_on_macos() {
        for id in [None, Some("display-1".to_owned())] {
            assert_eq!(
                stream_reply(StreamOp::Displays(id)),
                "DISPLAYS/1 UNAVAILABLE\n"
            );
        }
    }

    #[test]
    fn child_restarts_reuse_one_locked_profile_outside_the_engine_bundle() {
        use std::fs;
        let root =
            std::env::temp_dir().join(format!("flashlink-mac-service-{}", std::process::id()));
        let dir = root.join("Application Support/FlashLink/Host");
        let engine = root.join("Helpers/FlashLinkStream");
        let mut launches = 0;
        with_profile(&dir, |profile| {
            launches += 1;
            assert!(
                Profile::prepare_with_overrides(&dir, 49100, &[]).is_err(),
                "a second host acquired the suspended profile"
            );
            let base = if launches == 1 { 49000 } else { 49100 };
            let cmd = engine_command(&engine, &dir, profile, base)?;
            assert_eq!(cmd.get_current_dir(), engine.parent());
            assert_eq!(
                cmd.get_envs()
                    .find(|(key, _)| *key == "FLASHLINK_ENGINE_STATE_DIR")
                    .and_then(|(_, value)| value),
                Some(dir.as_os_str())
            );
            let mut args = cmd.get_args();
            assert_eq!(args.next(), Some(profile.config.as_os_str()));
            let settings: Vec<_> = args.map(|arg| arg.to_str().unwrap()).collect();
            assert!(settings.contains(&"controller=disabled"));
            let ports: Vec<_> = settings
                .iter()
                .filter_map(|arg| arg.strip_prefix("port="))
                .collect();
            assert_eq!(ports, [base.to_string()]);
            if launches == 1 {
                fs::write(&profile.paired_devices, b"existing pairing").unwrap();
                Ok(Exit::DesktopChanged)
            } else {
                assert_eq!(
                    fs::read(&profile.paired_devices).unwrap(),
                    b"existing pairing"
                );
                Ok(Exit::Stop)
            }
        })
        .unwrap();
        assert_eq!(launches, 2);
        let reopened = Profile::prepare_with_overrides(&dir, 49000, &[]).unwrap();
        assert_eq!(
            fs::read(&reopened.paired_devices).unwrap(),
            b"existing pairing"
        );
        drop(reopened);
        fs::remove_dir_all(root).unwrap();
    }
}
