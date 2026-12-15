#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod bundle;
#[cfg(windows)]
mod client;
#[cfg(windows)]
mod desktop_icons;
#[cfg(windows)]
mod gamepad;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod host_update;
#[cfg(windows)]
mod lan_diagnostics;
#[cfg(windows)]
mod privacy;
#[cfg(windows)]
mod privacy_display;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod privacy_display_plan;
#[cfg(windows)]
mod privacy_driver;
#[cfg(windows)]
mod privacy_shutdown;
#[cfg(any(windows, test))]
mod privacy_time;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod privacy_vdd_protocol;
#[cfg(windows)]
mod privacy_vdd_service;
#[cfg(windows)]
mod service;
#[cfg(windows)]
mod setup;
#[cfg(windows)]
mod setup_components;
#[cfg(any(windows, test))]
mod shortcut_capture;
#[cfg(windows)]
mod shortcut_window;
#[cfg(windows)]
mod stream_runtime;
#[cfg(windows)]
mod ui_bridge;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod wallpaper;
#[cfg(windows)]
mod wan;
#[cfg(windows)]
mod windows_job;

use flashlink_host_core::profile::parse_args;
#[cfg(windows)]
pub(crate) use flashlink_host_core::profile::{
    check_legacy_recovery, check_ports, ready, select_port, Options, AUTOMATIC_PORTS,
};
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use flashlink_host_core::{lan, management, profile, wan_http};
use std::process::ExitCode;
#[cfg(windows)]
use std::{
    env,
    io::{self, Write},
    path::Path,
};

const HELP: &str = "FlashLink.exe [--sunshine PATH] [--state-dir DIR] [--port PORT]

打开 FlashLink 控制面板，连接远程电脑或允许其他设备连接本机。
--sunshine PATH  手动指定兼容的串流引擎（开发调试）
--state-dir DIR  指定 FlashLink 配对和日志目录
--port PORT      首选串流端口（默认 47989）";

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        let mut args = env::args_os().skip(1);
        let op = args.next();
        if op.as_deref() == Some(std::ffi::OsStr::new(lan_diagnostics::PRIVATE_ARGUMENT)) {
            return lan_diagnostics::set_private_elevated(args);
        }
        if let Some(result) = setup::dispatch(op.as_deref(), env::args_os().skip(2)) {
            return match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    gui::notice(&format!("FlashLink 安装维护失败：{e}"));
                    ExitCode::FAILURE
                }
            };
        }
        if op.as_deref() == Some(std::ffi::OsStr::new("--vdd-service")) {
            return match privacy_vdd_service::run_service() {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            };
        }
        if op.as_deref() == Some(std::ffi::OsStr::new(gamepad::INSTALL_ARGUMENT)) {
            // The elevated copy only accepts the downloaded installer and the name of the
            // directory it has to create; both arrive as plain arguments.
            let (Some(source), Some(dir), None) = (args.next(), args.next(), args.next()) else {
                return ExitCode::FAILURE;
            };
            // ExitCode::from(u8) cannot carry the installer's own exit code.
            std::process::exit(gamepad::install_elevated(&source, &dir) as i32);
        }
        if op.as_deref() == Some(std::ffi::OsStr::new(privacy_driver::SETUP_ARGUMENT)) {
            if args.next().is_some() {
                return ExitCode::FAILURE;
            }
            // ExitCode::from(u8) cannot carry full Windows setup errors or restart-required (3010).
            std::process::exit(privacy_driver::setup_exit_code());
        }
        if op.as_deref() == Some(std::ffi::OsStr::new(stream_runtime::SETUP_ARGUMENT)) {
            let Some(pid) = args.next().and_then(|arg| arg.to_str()?.parse().ok()) else {
                return ExitCode::FAILURE;
            };
            return if args.next().is_none() && stream_runtime::install(pid).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        if op.as_deref() == Some(std::ffi::OsStr::new(stream_runtime::PAIR_ARGUMENT)) {
            return if stream_runtime::enrollment(args.collect()).is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        if op.as_deref() == Some(std::ffi::OsStr::new("--privacy-guard"))
            || op.as_deref() == Some(std::ffi::OsStr::new("--privacy-recover"))
        {
            let Some(dir) = args.next() else {
                return ExitCode::FAILURE;
            };
            let pid = if op.as_deref() == Some(std::ffi::OsStr::new("--privacy-guard")) {
                match args.next().and_then(|p| p.to_str()?.parse().ok()) {
                    Some(pid) => Some(pid),
                    None => return ExitCode::FAILURE,
                }
            } else {
                None
            };
            return match privacy::run(Path::new(&dir), pid) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    let _ = writeln!(io::stdout(), "ERROR {e}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    let args = std::env::args_os().skip(1);
    #[cfg(windows)]
    let args = args.skip(usize::from(setup::tray_start()));
    let options = match parse_args(args) {
        Ok(Some(options)) => options,
        Ok(None) => {
            #[cfg(windows)]
            gui::notice(HELP);
            #[cfg(not(windows))]
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            #[cfg(windows)]
            gui::notice(&error);
            #[cfg(not(windows))]
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(windows)]
    match host_update::recover_if_interrupted().and_then(|recovering| {
        if recovering {
            Ok(true)
        } else {
            setup::on_launch(options.sunshine.is_some())
        }
    }) {
        Ok(true) => return ExitCode::SUCCESS,
        Ok(false) => {}
        Err(error) => {
            gui::notice(&format!("准备 FlashLink 失败：{error}"));
            return ExitCode::FAILURE;
        }
    }
    #[cfg(windows)]
    if let Err(error) = gui::window(options) {
        gui::notice(&error);
        return ExitCode::FAILURE;
    }
    #[cfg(not(windows))]
    {
        let _ = options;
        eprintln!("请在 Windows 10/11 x64 电脑上启动被控端。");
        ExitCode::FAILURE
    }
    #[cfg(windows)]
    ExitCode::SUCCESS
}
