#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(any(windows, test))]
mod audio;
#[cfg(any(windows, target_os = "macos", test))]
mod profile;
#[cfg(windows)]
mod windows_job;

#[cfg(windows)]
mod bundle;
#[cfg(windows)]
mod desktop_icons;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod host_update;
#[cfg(any(windows, target_os = "macos", test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod lan;
#[cfg(any(windows, target_os = "macos", test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod lease;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_ui;
#[cfg(any(windows, target_os = "macos", test))]
mod management;
#[cfg(windows)]
mod privacy;
#[cfg(windows)]
mod privacy_display;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod privacy_display_plan;
#[cfg(windows)]
mod privacy_driver;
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
mod ui_bridge;
#[cfg(any(windows, target_os = "macos", test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod wallpaper;
#[cfg(any(windows, target_os = "macos"))]
mod wan;
#[cfg(any(windows, target_os = "macos"))]
mod wan_http;
#[cfg(windows)]
use std::env;
use std::ffi::OsString;
#[cfg(any(test, windows))]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(any(windows, target_os = "macos"))]
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    time::Duration,
};
const HELP: &str = "FlashLink [--sunshine PATH] [--state-dir DIR] [--port PORT]
           [--wan-bridge PATH] [--no-dialog]

允许同一局域网内的手机或平板连接这台电脑。
--sunshine PATH   手动指定兼容的串流引擎（开发调试）
--state-dir DIR   指定 FlashLink 配对和日志目录
--port PORT       首选串流端口（默认 47989）
--wan-bridge PATH 手动指定跨网直连组件
--no-dialog       配对时只使用终端确认，不弹出系统对话框";
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, Default)]
struct Options {
    sunshine: Option<PathBuf>,
    state_dir: Option<PathBuf>,
    port: Option<u16>,
    wan_bridge: Option<PathBuf>,
    no_dialog: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ui_bridge: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ui_port: Option<u16>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ui_token: Option<String>,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut options = Options::default();
    while let Some(key) = args.next() {
        let key = key.to_str().ok_or("invalid argument")?;
        match key {
            "-h" | "--help" => return Ok(None),
            "--no-dialog" => options.no_dialog = true,
            "--ui-bridge" => options.ui_bridge = true,
            "--sunshine" | "--state-dir" | "--port" | "--wan-bridge" | "--ui-port"
            | "--ui-token" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {key}"))?;
                if value.is_empty() {
                    return Err(format!("empty value for {key}"));
                }
                match key {
                    "--sunshine" => options.sunshine = Some(value.into()),
                    "--state-dir" => options.state_dir = Some(value.into()),
                    "--wan-bridge" => options.wan_bridge = Some(value.into()),
                    "--ui-token" => {
                        let token = value
                            .into_string()
                            .map_err(|_| "--ui-token must be valid UTF-8")?;
                        options.ui_token = Some(token);
                    }
                    "--ui-port" => {
                        let port = value
                            .to_str()
                            .and_then(|s| s.parse::<u16>().ok())
                            .filter(|port| *port >= 1024)
                            .ok_or("--ui-port must be between 1024 and 65535")?;
                        options.ui_port = Some(port);
                    }
                    _ => {
                        let port = value
                            .to_str()
                            .and_then(|s| s.parse::<u16>().ok())
                            .filter(|port| (1032..=65514).contains(port))
                            .ok_or("--port must be between 1032 and 65514")?;
                        options.port = Some(port);
                    }
                }
            }
            _ => return Err(format!("unknown argument {key}; try --help")),
        }
    }
    Ok(Some(options))
}

#[cfg(any(windows, target_os = "macos"))]
const AUTOMATIC_PORTS: &[u16] = &[47989, 49000, 49100, 49200];

#[cfg(any(windows, target_os = "macos"))]
fn select_port(
    requested: Option<u16>,
    check: impl Fn(u16) -> Result<(), String>,
) -> Result<u16, String> {
    if let Some(port) = requested {
        check(port)?;
        return Ok(port);
    }
    let mut conflicts = Vec::new();
    for &base in AUTOMATIC_PORTS {
        match check(base) {
            Ok(()) => return Ok(base),
            Err(error) => conflicts.push(error),
        }
    }
    Err(format!(
        "找不到可用的串流端口组。\r\n{}",
        conflicts.join("\r\n")
    ))
}

#[cfg(any(windows, target_os = "macos"))]
fn check_ports(base: u16) -> Result<(), String> {
    let message = |protocol: &str, port, e: io::Error| format!("无法绑定 {protocol} {port}：{e}");
    for port in [base - 8, base - 5, base, base + 1, base + 21] {
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|e| message("TCP", port, e))?;
    }
    for port in [base + 9, base + 10, base + 11] {
        if port == lan::DISCOVERY_PORT {
            return Err(format!("UDP {port} 已预留给 FlashLink 设备发现。"));
        }
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|e| message("UDP", port, e))?;
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn local_connection(port: u16) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(250),
    )
}

#[cfg(any(windows, target_os = "macos"))]
fn ready(base: u16) -> io::Result<bool> {
    let mut stream = local_connection(base)?;
    stream.set_read_timeout(Some(Duration::from_millis(300)))?;
    stream.set_write_timeout(Some(Duration::from_millis(300)))?;
    stream
        .write_all(b"GET /serverinfo HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut body = String::new();
    stream.take(32 * 1024).read_to_string(&mut body)?;
    Ok(
        body.contains(&format!("<hostname>{}</hostname>", profile::ENGINE_NAME))
            && local_connection(base + 1).is_ok(),
    )
}

#[cfg(any(windows, test))]
fn check_legacy_recovery(engine_dir: &Path, program_data: Option<&Path>) -> Result<(), String> {
    // An unpatched developer-supplied engine may restore another instance's display/NVIDIA state.
    let display = engine_dir.join("config").join("display_device.state");
    let gpu = program_data.map(|dir| dir.join("Sunshine").join("nvprefs_undo.json"));
    for path in std::iter::once(display).chain(gpu) {
        if path
            .try_exists()
            .map_err(|e| format!("cannot check {}: {e}", path.display()))?
        {
            return Err(format!(
                "手动指定的串流引擎可能会使用已有的 Sunshine 恢复文件 {}。请使用 FlashLink 随包提供的引擎。",
                path.display()
            ));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    #[cfg(windows)]
    {
        let mut args = env::args_os().skip(1);
        let op = args.next();
        if op.as_deref() == Some(std::ffi::OsStr::new("--vdd-service")) {
            return match privacy_vdd_service::run_service() {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => ExitCode::FAILURE,
            };
        }
        if op.as_deref() == Some(std::ffi::OsStr::new(privacy_driver::SETUP_ARGUMENT)) {
            if args.next().is_some() {
                return ExitCode::FAILURE;
            }
            // ExitCode::from(u8) cannot carry full Windows setup errors or restart-required (3010).
            std::process::exit(privacy_driver::setup_exit_code());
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
    let options = match parse_args(std::env::args_os().skip(1)) {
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
            bundle::relaunch_installed()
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
    #[cfg(target_os = "macos")]
    {
        if options.ui_bridge || options.ui_port.is_some() || options.ui_token.is_some() {
            return macos_ui::run(options);
        }
        return macos::run(options);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = options;
        eprintln!("请在 Windows 10/11 x64 或 macOS 电脑上启动被控端。");
        ExitCode::FAILURE
    }
    #[cfg(windows)]
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_upstream_recovery_files_to_the_instance_that_created_them() {
        let root = std::env::temp_dir().join(format!("flashlink-recovery-{}", std::process::id()));
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(root.join("Sunshine")).unwrap();
        assert!(check_legacy_recovery(&root, Some(&root)).is_ok());
        for file in ["config/display_device.state", "Sunshine/nvprefs_undo.json"] {
            let path = root.join(file);
            std::fs::write(&path, b"original settings").unwrap();
            assert!(check_legacy_recovery(&root, Some(&root)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"original settings");
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn occupied_ports_fall_back_only_when_the_port_was_automatic() {
        let occupied = |base| Err(format!("TCP {base}"));
        let free_at_49000 = |base| {
            if base == 49000 {
                Ok(())
            } else {
                occupied(base)
            }
        };
        assert_eq!(select_port(None, free_at_49000), Ok(49000));
        assert_eq!(
            select_port(Some(47989), free_at_49000),
            Err("TCP 47989".into())
        );
        let message = select_port(None, occupied).unwrap_err();
        for port in AUTOMATIC_PORTS {
            assert!(message.contains(&format!("TCP {port}")));
        }
    }

    #[test]
    fn validates_every_port_offset_and_preserves_paths_with_spaces() {
        let args = [
            "--sunshine",
            "C:/Program Files/Sunshine/sunshine.exe",
            "--port",
            "65514",
        ];
        let opts = parse_args(args.map(OsString::from)).unwrap().unwrap();
        assert_eq!(opts.port, Some(65514));
        assert_eq!(opts.sunshine, Some(PathBuf::from(args[1])));
        for invalid in ["0", "1028", "65515", "x"] {
            assert!(parse_args(["--port", invalid].map(OsString::from)).is_err());
        }
    }

    #[test]
    fn parses_macos_wan_and_dialog_options() {
        let opts = parse_args(
            [
                "--wan-bridge",
                "build/wan/wan_bridge",
                "--no-dialog",
                "--ui-bridge",
                "--ui-port",
                "48123",
                "--ui-token",
                "secret-token",
            ]
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            opts.wan_bridge,
            Some(PathBuf::from("build/wan/wan_bridge"))
        );
        assert!(opts.no_dialog);
        assert!(opts.ui_bridge);
        assert_eq!(opts.ui_port, Some(48123));
        assert_eq!(opts.ui_token.as_deref(), Some("secret-token"));
        assert!(parse_args(["--wan-bridge"].map(OsString::from)).is_err());
        assert!(parse_args(["--ui-port", "80"].map(OsString::from)).is_err());
        assert!(parse_args(["--no-dialog", "--port", "0"].map(OsString::from)).is_err());
    }
}
