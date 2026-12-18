//! FlashLink macOS 14.2+ host executable.
mod engine;
mod native;
mod process_guard;
mod service;
#[cfg(any(target_os = "macos", all(unix, test)))]
mod shutdown;
mod ui_bridge;

use flashlink_host_core::profile::{parse_args, Options};
use std::ffi::OsString;
use std::process::ExitCode;

const HELP: &str = "flashlink-host-macos [OPTIONS]

启动 FlashLink macOS 14.2+ 被控端（阶段一局域网预览），允许同一局域网内的手机/平板连接这台 Mac。

OPTIONS:
  --engine PATH          指定带构建清单的 FlashLinkStream（旧参数 --sunshine 仍可用）
  --check-engine         只校验并显示引擎路径、版本和构建 ID
  --state-dir DIR        指定 FlashLink 配对和日志目录（默认 ~/Library/Application Support/FlashLink/Host）
  --port PORT            首选串流基准端口（默认 47989）
  --check-permissions    仅检查 macOS 系统版本和 TCC 权限状态并退出
  --request-permissions  触发 macOS 屏幕录制与辅助功能权限提示并退出
  --ui-bridge            以本机 NDJSON 桥接模式运行（供 Flutter 控制面板连接）
  --experimental-wan     启用实验性跨网 P2P 桥接（默认关闭，阶段一仅推荐局域网使用）
  -h, --help             显示此帮助信息";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Cli {
    options: Options,
    check_engine: bool,
    check_permissions: bool,
    request_permissions: bool,
    ui_bridge: bool,
    experimental_wan: bool,
}

fn parse_cli(args: impl IntoIterator<Item = OsString>) -> Result<Option<Cli>, String> {
    let mut cli = Cli::default();
    let mut core_args = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--check-engine") => cli.check_engine = true,
            Some("--engine" | "--sunshine" | "--state-dir" | "--port") => {
                // A path can itself be named after a flag such as --experimental-wan.
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {}", arg.to_string_lossy()))?;
                core_args.push(if arg == "--engine" {
                    "--sunshine".into()
                } else {
                    arg
                });
                core_args.push(value);
            }
            Some("--check-permissions") => cli.check_permissions = true,
            Some("--request-permissions") => cli.request_permissions = true,
            Some("--ui-bridge") => cli.ui_bridge = true,
            Some("--experimental-wan") => cli.experimental_wan = true,
            _ => core_args.push(arg),
        }
    }
    cli.options = match parse_args(core_args)? {
        Some(opts) => opts,
        None => return Ok(None),
    };
    Ok(Some(cli))
}

#[cfg(any(target_os = "macos", test))]
fn parse_pairing_reply(input: &str) -> Option<bool> {
    if input.eq_ignore_ascii_case("y") || input.eq_ignore_ascii_case("yes") {
        Some(true)
    } else if input.eq_ignore_ascii_case("n") || input.eq_ignore_ascii_case("no") {
        Some(false)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn run_interactive(options: Options, experimental_wan: bool) -> Result<(), String> {
    run_cli(move |events, actions| service::serve(&options, experimental_wan, events, actions))
}

#[cfg(any(target_os = "macos", all(unix, test)))]
fn run_cli(
    serve: impl FnOnce(
            &std::sync::mpsc::Sender<service::Event>,
            &std::sync::mpsc::Receiver<service::Action>,
        ) -> Result<(), String>
        + Send
        + 'static,
) -> Result<(), String> {
    use service::{Action, DesktopState, Event};
    use std::io::{self, BufRead, Write};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    shutdown::install().map_err(|e| format!("无法注册退出信号：{e}"))?;

    let (event_tx, event_rx) = mpsc::channel();
    let (action_tx, action_rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("FlashLink macOS service".into())
        .spawn(move || serve(&event_tx, &action_rx))
        .map_err(|e| e.to_string())?;

    let (stdin_tx, stdin_rx) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("FlashLink CLI input".into())
        .spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                if stdin_tx.send(line).is_err() {
                    break;
                }
            }
        })
        .ok();

    println!("FlashLink macOS Host (Phase 1) 已启动。输入 `d` 查看已配对设备，`q` 退出。");
    let mut pending_id: Option<String> = None;

    let event_result = 'cli: loop {
        if shutdown::requested() {
            break Ok(());
        }
        match event_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Status(msg)) => println!("[状态] {msg}"),
            Ok(Event::Online { base, address, exe }) => {
                println!(
                    "[就绪] 局域网地址: {address} | 基准端口: {base} | 引擎: {}",
                    exe.display()
                );
                println!("       使用 FlashLink Android 端即可自动发现此 Mac 并配对连接。");
            }
            Ok(Event::Wan(status)) => {
                println!(
                    "[跨网] 注册={:?} 已连接={} 连接中={} 中继={} 映射={:?}",
                    status.registration,
                    status.connected,
                    status.connecting,
                    status.relayed,
                    status.mapping
                );
            }
            Ok(Event::Paused(DesktopState::Locked)) => {
                println!("[暂停] Mac 屏幕已锁定，解锁后自动恢复串流与发现。");
            }
            Ok(Event::Ask {
                id,
                name,
                address,
                code,
            }) => {
                pending_id = Some(id);
                println!("\n================ 配对请求 ================");
                println!("设备名称: {name}");
                println!("来源地址: {address}");
                println!("确认码  : {code}");
                print!("核对两端确认码一致后输入 `y` 允许，`n` 拒绝 > ");
                let _ = io::stdout().flush();
            }
            Ok(Event::Dismiss) => {
                pending_id = None;
            }
            Ok(Event::Devices(Ok(devices))) => {
                if devices.is_empty() {
                    println!("[设备] 暂无已配对设备。");
                } else {
                    println!("[设备] 已配对设备列表:");
                    for d in devices {
                        println!(
                            "  - {} [{}] ({})",
                            d.name,
                            d.uuid,
                            if d.enabled { "已启用" } else { "已禁用" }
                        );
                    }
                }
            }
            Ok(Event::Devices(Err(err))) => eprintln!("[设备] 读取失败: {err}"),
            Ok(Event::Failed(err)) => break Err(err),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }

        for line in stdin_rx.try_iter().take(32) {
            if shutdown::requested() {
                break 'cli Ok(());
            }
            let trimmed = line.trim();
            if trimmed.eq_ignore_ascii_case("q") || trimmed.eq_ignore_ascii_case("quit") {
                break 'cli Ok(());
            }
            if trimmed.eq_ignore_ascii_case("d") || trimmed.eq_ignore_ascii_case("devices") {
                let _ = action_tx.send(Action::ListDevices);
                continue;
            }
            if let Some(uuid) = trimmed
                .strip_prefix("revoke ")
                .or_else(|| trimmed.strip_prefix("r "))
            {
                let _ = action_tx.send(Action::Revoke(uuid.trim().to_owned()));
                continue;
            }
            if pending_id.is_some() {
                match parse_pairing_reply(trimmed) {
                    Some(allow) => {
                        let id = pending_id.take().unwrap();
                        let _ = action_tx.send(Action::Answer(id, allow));
                    }
                    None => {
                        print!("请输入 `y` 允许或 `n` 拒绝 > ");
                        let _ = io::stdout().flush();
                    }
                }
            }
        }
    };

    let _ = action_tx.send(Action::Stop);
    let worker_result = worker
        .join()
        .map_err(|_| "macOS 被控端服务线程异常退出".to_owned());
    event_result.and(worker_result?)
}

fn main() -> ExitCode {
    let cli = match parse_cli(std::env::args_os().skip(1)) {
        Ok(Some(cli)) => cli,
        Ok(None) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };

    #[cfg(target_os = "macos")]
    {
        if cli.check_engine {
            return match engine::resolve_engine(cli.options.sunshine.as_deref()) {
                Ok(engine) => {
                    println!(
                        "{}",
                        serde_json::json!({
                            "path":engine.path, "version":engine.version, "build_id":engine.build_id
                        })
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
            };
        }
        if cli.check_permissions || cli.request_permissions {
            match native::ensure_supported_os() {
                Ok(version) => println!("macOS 版本: {version} (符合 >= 14.2 要求)"),
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            }
            let perms = if cli.request_permissions {
                native::request_permissions()
            } else {
                native::permissions()
            };
            println!(
                "屏幕录制 (Screen Recording): {}",
                if perms.screen_recording {
                    "已授权"
                } else {
                    "未授权"
                }
            );
            println!(
                "辅助功能 (Accessibility)   : {}",
                if perms.accessibility {
                    "已授权"
                } else {
                    "未授权"
                }
            );
            return if perms.all_granted() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
        let experimental_wan = cli.experimental_wan
            || std::env::var("FLASHLINK_EXPERIMENTAL_WAN").as_deref() == Ok("1");
        let use_bridge = cli.ui_bridge
            || std::env::var_os(flashlink_host_core::ui_protocol::ENV_FRONTEND).is_some();
        let result = if use_bridge {
            ui_bridge::run(cli.options, experimental_wan)
        } else {
            run_interactive(cli.options, experimental_wan)
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("FlashLink macOS 被控端错误：{error}");
                ExitCode::FAILURE
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = cli;
        eprintln!("请在 macOS 14.2 或更高版本的 Mac 上运行 flashlink-host-macos。");
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macos_flags_alongside_core_options() {
        let cli = parse_cli(
            [
                "--sunshine",
                "/opt/homebrew/bin/sunshine",
                "--port",
                "49000",
                "--ui-bridge",
            ]
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        assert_eq!(cli.options.port, Some(49000));
        assert!(cli.ui_bridge);
        assert!(!cli.check_permissions);
        assert!(!cli.experimental_wan);
        let wan_cli = parse_cli(["--experimental-wan"].map(OsString::from))
            .unwrap()
            .unwrap();
        assert!(wan_cli.experimental_wan);
    }

    #[test]
    fn managed_engine_option_preserves_flag_like_path_values() {
        let cli = parse_cli(
            [
                "--check-engine",
                "--engine",
                "目录/FlashLinkStream",
                "--state-dir",
                "--experimental-wan",
            ]
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        assert!(cli.check_engine);
        assert_eq!(
            cli.options.sunshine.unwrap(),
            std::path::Path::new("目录/FlashLinkStream")
        );
        assert_eq!(
            cli.options.state_dir.unwrap(),
            std::path::Path::new("--experimental-wan")
        );
        assert!(!cli.experimental_wan);
        assert!(parse_cli([OsString::from("--engine")]).is_err());
    }

    #[test]
    fn pairing_reply_requires_explicit_yes_or_no() {
        for yes in ["y", "Y", "yes", "YES", "Yes"] {
            assert_eq!(parse_pairing_reply(yes), Some(true));
        }
        for no in ["n", "N", "no", "NO", "No"] {
            assert_eq!(parse_pairing_reply(no), Some(false));
        }
        for other in ["", " ", "yy", "nn", "maybe", "1"] {
            assert_eq!(parse_pairing_reply(other), None);
        }
    }

    // Run in a fresh process so signal handlers never affect the test harness.
    #[cfg(unix)]
    #[test]
    #[ignore = "subprocess fixture for cli_exit_paths"]
    fn cli_probe() {
        let mode = std::env::var("FLASHLINK_CLI_TEST_MODE").unwrap();
        let result = run_cli(move |_, actions| {
            if mode == "error" {
                return Err("simulated engine failure".into());
            }
            println!("CLI_TEST_READY");
            match actions.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(service::Action::Stop) => Ok(()),
                _ => Err("expected Stop to reach the worker".into()),
            }
        });
        if std::env::var("FLASHLINK_CLI_TEST_MODE").as_deref() == Ok("error") {
            assert_eq!(result, Err("simulated engine failure".into()));
        } else {
            assert_eq!(result, Ok(()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn cli_exit_paths() {
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
            sync::mpsc,
            thread,
            time::Duration,
        };

        for (mode, signal) in [
            ("error", None),
            ("quit", None),
            ("interrupt", Some(libc::SIGINT)),
            ("terminate", Some(libc::SIGTERM)),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "tests::cli_probe", "--nocapture"])
                .env("FLASHLINK_CLI_TEST_MODE", mode)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let (ready_tx, ready_rx) = mpsc::channel();
            let stdout = child.stdout.take().unwrap();
            let reader = thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if line.contains("CLI_TEST_READY") {
                        let _ = ready_tx.send(());
                    }
                }
            });
            if mode != "error" {
                if ready_rx.recv_timeout(Duration::from_secs(5)).is_err() {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("CLI fixture did not become ready: {mode}");
                }
                if let Some(signal) = signal {
                    // SAFETY: this PID belongs to the live subprocess spawned above.
                    assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, signal) }, 0);
                } else {
                    child.stdin.take().unwrap().write_all(b"q\n").unwrap();
                }
            }
            let status = child.wait().unwrap();
            reader.join().unwrap();
            assert!(status.success(), "CLI fixture failed: {mode}: {status}");
        }
    }
}
