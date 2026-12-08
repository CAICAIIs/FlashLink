//! Native macOS host runtime: locate Sunshine, start it, and expose FlashLink pairing.
use crate::lan::{Approval, Nearby, StreamOp};
use crate::management::{Api, Credentials};
use crate::profile::Profile;
use crate::wan;
use crate::{check_ports, ready, select_port, Options};
use if_addrs::IfAddr;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const SIGNAL_INTERRUPT: i32 = 2;
const SIGNAL_TERMINATE: i32 = 15;
pub(crate) const PAIRING_TIMEOUT: Duration = Duration::from_secs(45);
const READY_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) static STOP: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
    fn kill(pid: i32, sig: i32) -> i32;
    pub(crate) fn getppid() -> i32;
}

extern "C" fn stop_on_signal(_: i32) {
    STOP.store(true, Ordering::Release);
}

pub fn run(options: Options) -> ExitCode {
    STOP.store(false, Ordering::Release);
    install_signal_handlers();
    match run_host(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if STOP.load(Ordering::Acquire) => {
            eprintln!("已停止 FlashLink 主机。");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("FlashLink 主机启动失败：{error}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn install_signal_handlers() {
    // The handler only sets an atomic flag, so it is safe to run inside a POSIX signal.
    unsafe {
        signal(SIGNAL_INTERRUPT, stop_on_signal as *const () as usize);
        signal(SIGNAL_TERMINATE, stop_on_signal as *const () as usize);
    }
}

fn run_host(options: Options) -> Result<(), String> {
    let engine = resolve_engine(options.sunshine.as_deref())?;
    let directory = std::path::absolute(state_dir(options.state_dir.as_deref())?)
        .map_err(|e| format!("无法确定状态目录：{e}"))?;
    fs::create_dir_all(&directory)
        .map_err(|e| format!("无法创建状态目录 {}：{e}", directory.display()))?;
    let name = host_name();
    let base = select_port(options.port, check_ports)?;
    let profile =
        Profile::prepare(&directory, base).map_err(|e| format!("无法打开主机配置：{e}"))?;
    let credentials = Credentials::create(&profile.auth)?;
    let cert = directory.join("flashlink-cert.pem");
    let key = directory.join("flashlink-key.pem");
    profile.remember_stream_log();

    let mut command = Command::new(&engine);
    command
        .arg(&profile.config)
        .args(&profile.overrides)
        .env("FLASHLINK_ENGINE_STATE_DIR", &directory);
    if let Some(resources) = resources_dir(&engine) {
        command.current_dir(&resources);
        command.arg(format!("assets_dir={}", resources.join("assets").display()));
    } else if let Some(parent) = engine.parent() {
        command.current_dir(parent);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = command
        .spawn()
        .map_err(|e| format!("启动 Sunshine 引擎 {} 失败：{e}", engine.display()))?;
    let mut sunshine = ChildGuard::new(child);
    let api = wait_ready(&mut sunshine, base, &cert, credentials)?;

    let nearby = Nearby::start(base, &name, &cert, &key)
        .map_err(|e| format!("无法开启附近发现或安全配对：{e}"))?;
    let (wan_tx, wan_rx) = mpsc::channel();
    let wan_host = wan::Host::start(
        &directory,
        &engine,
        base,
        nearby.session_controls.clone(),
        options.wan_bridge.as_deref(),
        move |status| {
            let _ = wan_tx.send(status);
        },
    );
    if wan_host.is_none() {
        eprintln!("WAN：后台线程启动失败，局域网串流仍可使用。");
    }

    let fingerprint = certificate_prefix(&cert)?;
    let address = lan_address().unwrap_or_else(|| "未检测到局域网 IPv4 地址".into());
    let info = HostInfo {
        name,
        address,
        base,
        fingerprint,
    };
    let screen_permission_missing = fs::read_to_string(&profile.log)
        .is_ok_and(|log| log.contains("No screen capture permission"));
    print_startup(&info, screen_permission_missing);

    let stdin = start_stdin();
    let mut latest_wan = None;
    let mut pairing: Option<Pairing> = None;
    let mut next_pending = Instant::now();
    let mut next_child_check = Instant::now() + Duration::from_secs(1);
    let mut api_failures = 0;
    let mut outcome = Ok(());

    loop {
        if STOP.load(Ordering::Acquire) {
            println!("\n收到退出信号，正在停止...");
            break;
        }
        for status in wan_rx.try_iter() {
            if latest_wan != Some(status) {
                println!("WAN：{}", wan_text(Some(&status)));
                let _ = io::stdout().flush();
            }
            latest_wan = Some(status);
        }
        for request in nearby.control_requests() {
            let reply = match request.op {
                StreamOp::Privacy(_) => "PRIVACY/1 UNAVAILABLE macOS 暂不支持防窥模式\n",
                StreamOp::Displays(_) => "DISPLAYS/1 UNAVAILABLE\n",
            };
            let _ = request.reply.send(reply.into());
        }

        let mut quitting = false;
        while let Ok(line) = stdin.try_recv() {
            match handle_command(&line, &api, &info, latest_wan.as_ref()) {
                CommandAction::Approve => answer_pairing(&api, pairing.take(), true),
                CommandAction::Reject => answer_pairing(&api, pairing.take(), false),
                CommandAction::Quit => {
                    quitting = true;
                    break;
                }
                CommandAction::Continue => {}
            }
        }
        if quitting {
            println!("正在停止...");
            break;
        }

        if Instant::now() >= next_pending {
            match api.pending() {
                Ok(pending) => {
                    api_failures = 0;
                    let still_pending = pairing.as_ref().is_none_or(|current| {
                        pending.iter().any(|request| request.id == current.id)
                    });
                    if !still_pending {
                        pairing = None;
                        println!("配对请求已结束。");
                    }
                    if pairing.is_none() {
                        for request in pending {
                            if let Some(approval) =
                                nearby.take_request(request.address, &request.name)
                            {
                                pairing = Some(start_pairing(
                                    request.id,
                                    approval,
                                    request.address,
                                    options.no_dialog,
                                ));
                                break;
                            }
                        }
                    }
                }
                Err(e) => {
                    api_failures += 1;
                    if api_failures >= 3 {
                        outcome = Err(format!("无法与本机 Sunshine 管理接口通信：{e}"));
                        break;
                    }
                }
            }
            next_pending = Instant::now() + Duration::from_millis(650);
        }

        if let Some(current) = pairing.as_mut() {
            let mut choice = None;
            let mut clear_dialog = false;
            if let Some(dialog) = current.dialog.as_ref() {
                match dialog.result.try_recv() {
                    Ok(Some(allow)) => choice = Some(allow),
                    Ok(None) | Err(TryRecvError::Disconnected) => {
                        clear_dialog = true;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if clear_dialog {
                current.dialog = None;
            }
            if choice.is_none() && Instant::now() >= current.deadline {
                println!("配对确认超过 45 秒，已拒绝。");
                let _ = io::stdout().flush();
                choice = Some(false);
            }
            if let Some(allow) = choice {
                answer_pairing(&api, pairing.take(), allow);
            }
        }

        if Instant::now() >= next_child_check {
            if let Some(status) = sunshine
                .try_wait()
                .map_err(|e| format!("无法查询 Sunshine 进程状态：{e}"))?
            {
                outcome = Err(format!("Sunshine 已退出（{status}）。"));
                break;
            }
            next_child_check = Instant::now() + Duration::from_secs(1);
        }
        thread::sleep(Duration::from_millis(50));
    }

    drop(wan_host);
    drop(nearby);
    drop(sunshine);
    outcome
}

struct HostInfo {
    name: String,
    address: String,
    base: u16,
    fingerprint: String,
}

struct Pairing {
    id: String,
    approval: Approval,
    deadline: Instant,
    dialog: Option<NativeDialog>,
}

struct NativeDialog {
    result: Receiver<Option<bool>>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for NativeDialog {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

fn start_pairing(id: String, approval: Approval, address: IpAddr, no_dialog: bool) -> Pairing {
    println!();
    println!("================ 配对请求 ================");
    println!("设备：{}", approval.name);
    println!("来源：{address}");
    println!("确认码：{}", approval.code);
    println!("请核对手机屏幕上的确认码是否一致。");
    println!("输入 y 允许 / n 拒绝（45 秒内）");
    println!("==========================================");
    let _ = io::stdout().flush();
    let dialog = (!no_dialog).then(|| native_dialog(&approval, address));
    Pairing {
        id,
        approval,
        deadline: Instant::now() + PAIRING_TIMEOUT,
        dialog,
    }
}

fn native_dialog(approval: &Approval, address: IpAddr) -> NativeDialog {
    let (send, receive) = mpsc::channel();
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let child_ref = child_slot.clone();
    let name = approval.name.clone();
    let code = approval.code.clone();
    let address = address.to_string();
    thread::Builder::new()
        .name("FlashLink pairing dialog".into())
        .spawn(move || {
            // Device names reach AppleScript only through argv and are never interpolated
            // into the script source. Default button is "拒绝" to prevent accidental approval.
            const SCRIPT: &str = r#"on run argv
  set deviceName to item 1 of argv
  set pairingCode to item 2 of argv
  set sourceAddress to item 3 of argv
  try
    tell application "System Events"
      activate
      set answer to display dialog "设备：" & deviceName & return & "来源：" & sourceAddress & return & "确认码：" & pairingCode & return & return & "请核对手机屏幕上的同一个确认码。" buttons {"拒绝", "允许连接"} default button "拒绝" cancel button "拒绝" with title "FlashLink 配对确认" with icon caution giving up after 45
    end tell
  on error number -128
    return "deny"
  on error
    return "unavailable"
  end try
  if gave up of answer then return "deny"
  if button returned of answer is "允许连接" then return "allow"
  return "deny"
end run
"#;
            let Ok(child) = Command::new("osascript")
                .arg("-e")
                .arg(SCRIPT)
                .arg("--")
                .arg(&name)
                .arg(&code)
                .arg(&address)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                let _ = send.send(None);
                return;
            };
            let mut stdout = {
                let mut child = child;
                let stdout = child.stdout.take();
                if let Ok(mut guard) = child_ref.lock() {
                    *guard = Some(child);
                }
                stdout
            };
            let mut buf = String::new();
            if let Some(out) = stdout.as_mut() {
                use std::io::Read;
                let _ = out.take(128).read_to_string(&mut buf);
            }
            let status = child_ref
                .lock()
                .ok()
                .and_then(|mut guard| guard.take())
                .and_then(|mut child| child.wait().ok());
            let decision = status
                .filter(|s| s.success())
                .and_then(|_| match buf.trim() {
                    "allow" => Some(true),
                    "deny" => Some(false),
                    _ => None,
                });
            let _ = send.send(decision);
        })
        .ok();
    NativeDialog {
        result: receive,
        child: child_slot,
    }
}

fn answer_pairing(api: &Api, pairing: Option<Pairing>, allow: bool) {
    let Some(pairing) = pairing else {
        println!("当前没有等待确认的配对请求。");
        return;
    };
    let result = if allow {
        api.respond(
            &pairing.id,
            Some((
                pairing.approval.pin.as_str(),
                pairing.approval.name.as_str(),
            )),
        )
    } else {
        api.respond(&pairing.id, None)
    };
    match result {
        Ok(true) if allow => println!("已允许「{}」配对。", pairing.approval.name),
        Ok(_) if !allow => println!("已拒绝「{}」的配对请求。", pairing.approval.name),
        Ok(_) => println!("配对未完成，请在手机上重新连接。"),
        Err(e) => println!("回答配对请求失败：{e}"),
    }
}

enum CommandAction {
    Continue,
    Approve,
    Reject,
    Quit,
}

fn handle_command(
    line: &str,
    api: &Api,
    host: &HostInfo,
    wan: Option<&wan::Status>,
) -> CommandAction {
    let mut words = line.split_whitespace();
    let command = words.next().unwrap_or("");
    match command.to_ascii_lowercase().as_str() {
        "y" | "yes" => CommandAction::Approve,
        "n" | "no" => CommandAction::Reject,
        "list" => {
            list_devices(api);
            CommandAction::Continue
        }
        "revoke" => {
            if let Some(target) = words.next() {
                revoke_device(api, target);
            } else {
                println!("用法：revoke <序号或 UUID>");
            }
            CommandAction::Continue
        }
        "status" => {
            print_status(host, wan);
            CommandAction::Continue
        }
        "help" | "?" => {
            print_help();
            CommandAction::Continue
        }
        "quit" | "exit" => CommandAction::Quit,
        "" => CommandAction::Continue,
        _ => {
            println!("未知命令；输入 help 查看可用命令。");
            CommandAction::Continue
        }
    }
}

fn list_devices(api: &Api) {
    match api.devices() {
        Ok(devices) if devices.is_empty() => println!("尚未配对任何设备。"),
        Ok(devices) => {
            for (index, device) in devices.iter().enumerate() {
                let state = if device.enabled {
                    "已启用"
                } else {
                    "已停用"
                };
                println!("{}. {} [{}] {}", index + 1, device.name, state, device.uuid);
            }
        }
        Err(e) => println!("读取设备列表失败：{e}"),
    }
}

fn revoke_device(api: &Api, target: &str) {
    let devices = match api.devices() {
        Ok(devices) => devices,
        Err(e) => {
            println!("读取设备列表失败：{e}");
            return;
        }
    };
    let selected = if let Ok(index) = target.parse::<usize>() {
        if index == 0 || index > devices.len() {
            None
        } else {
            devices.get(index - 1)
        }
    } else {
        devices.iter().find(|device| device.uuid == target)
    };
    let Some(device) = selected else {
        println!("找不到设备「{target}」。先输入 list 查看序号和 UUID。");
        return;
    };
    match api.revoke(&device.uuid) {
        Ok(()) => println!("已撤销「{}」的授权。", device.name),
        Err(e) => println!("撤销授权失败：{e}"),
    }
}

fn print_startup(info: &HostInfo, screen_permission_missing: bool) {
    println!();
    println!("FlashLink macOS 主机已就绪");
    println!("主机名：{}", info.name);
    println!("局域网地址：{}", info.address);
    println!("串流端口：{}（管理端口 {}）", info.base, info.base + 1);
    println!("主机指纹：{}", info.fingerprint);
    println!("WAN：正在启动；输入 status 查看最新状态。");
    if screen_permission_missing {
        println!("⚠️ 检测到 Sunshine 尚未获得「屏幕录制」权限，当前无法采集画面。");
        println!("   请前往「系统设置 → 隐私与安全性 → 屏幕录制」勾选 Sunshine 后重启本程序。");
    } else {
        println!("提示：首次串流请在「系统设置 → 隐私与安全性」中为 Sunshine 授予");
        println!("      「屏幕录制」与「辅助功能」权限。");
    }
    println!("      系统音频可配合 BlackHole 虚拟声卡使用。");
    print_help();
    let _ = io::stdout().flush();
}

fn print_status(host: &HostInfo, wan: Option<&wan::Status>) {
    println!("局域网：{} @ {}:{}", host.name, host.address, host.base);
    println!("主机指纹：{}", host.fingerprint);
    println!("WAN：{}", wan_text(wan));
}

fn print_help() {
    println!("可用命令：");
    println!("  y / yes        允许当前配对");
    println!("  n / no         拒绝当前配对");
    println!("  list           列出已配对设备");
    println!("  revoke <序号或 UUID>  撤销设备授权");
    println!("  status         查看局域网与 WAN 状态");
    println!("  help           显示本帮助");
    println!("  quit / exit    退出");
}

fn wan_text(status: Option<&wan::Status>) -> String {
    let Some(status) = status else {
        return "正在启动".into();
    };
    let registration = match status.registration {
        wan::Registration::NeedsPairing => "等待已配对设备",
        wan::Registration::Registering => "正在注册",
        wan::Registration::Registered => "已注册",
        wan::Registration::CoordinatorUnavailable => "协调服务不可用",
        wan::Registration::PairingDataUnavailable => "配对数据不可读",
        wan::Registration::ComponentUnavailable => "跨网组件不可用",
    };
    let mapping = match status.mapping {
        wan::Mapping::Idle => "未开始",
        wan::Mapping::Unavailable => "不可用",
        wan::Mapping::Checking => "检查中",
        wan::Mapping::Unneeded => "无需映射",
        wan::Mapping::Mapped => "已映射",
    };
    format!(
        "{registration}；已连接 {}，连接中 {}，中继 {}，端口映射 {mapping}",
        status.connected, status.connecting, status.relayed
    )
}

fn start_stdin() -> Receiver<String> {
    let (send, receive) = mpsc::channel();
    thread::Builder::new()
        .name("FlashLink terminal".into())
        .spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        })
        .ok();
    receive
}

pub(crate) fn wait_ready(
    sunshine: &mut ChildGuard,
    base: u16,
    cert: &Path,
    credentials: Credentials,
) -> Result<Api, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut api = None;
    let mut last_error: Option<String> = None;
    loop {
        if STOP.load(Ordering::Acquire) {
            return Err("已停止。".into());
        }
        if let Some(status) = sunshine
            .try_wait()
            .map_err(|e| format!("无法查询 Sunshine 进程状态：{e}"))?
        {
            return Err(format!("Sunshine 在端口 {base} 就绪前退出（{status}）。"));
        }
        if ready(base).unwrap_or(false) {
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
        thread::sleep(Duration::from_millis(120));
    }
}

fn certificate_prefix(path: &Path) -> Result<String, String> {
    let cert = CertificateDer::from_pem_file(path)
        .map_err(|e| format!("读取本机证书 {} 失败：{e}", path.display()))?;
    let fingerprint = format!("{:x}", Sha256::digest(cert.as_ref())).to_ascii_uppercase();
    let prefix = &fingerprint[..12];
    Ok(format!(
        "{} {} {}",
        &prefix[..4],
        &prefix[4..8],
        &prefix[8..12]
    ))
}

pub(crate) fn lan_address() -> Option<String> {
    let mut fallback = None;
    for interface in if_addrs::get_if_addrs().ok()? {
        let IfAddr::V4(address) = interface.addr else {
            continue;
        };
        if address.ip.is_loopback() || address.ip.is_link_local() {
            continue;
        }
        let text = address.ip.to_string();
        if interface.name == "en0" {
            return Some(text);
        }
        fallback.get_or_insert(text);
    }
    fallback
}

pub(crate) fn host_name() -> String {
    command_text("scutil", &["--get", "ComputerName"])
        .or_else(|| command_text("hostname", &["-s"]))
        .unwrap_or_else(|| "FlashLink Mac".into())
}

fn command_text(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

pub(crate) fn state_dir(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(directory) = explicit {
        return Ok(directory.to_owned());
    }
    env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Library/Application Support/FlashLink/Host"))
        .ok_or_else(|| "无法确定当前用户主目录（HOME 未设置）。".into())
}

pub(crate) fn resolve_engine(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return engine_binary(path)
            .ok_or_else(|| format!("--sunshine 指定的 Sunshine 引擎不可用：{}", path.display()));
    }
    if let Some(path) = env::var_os("FLASHLINK_SUNSHINE") {
        let path = PathBuf::from(path);
        return engine_binary(&path).ok_or_else(|| {
            format!(
                "FLASHLINK_SUNSHINE 指定的 Sunshine 引擎不可用：{}",
                path.display()
            )
        });
    }
    if let Some(binary) = engine_binary(Path::new("/Applications/Sunshine.app")) {
        return Ok(binary);
    }
    if let Ok(directory) = env::current_dir() {
        for ancestor in directory.ancestors().take(4) {
            let bundle = ancestor.join("target/sunshine-macos/Sunshine.app");
            if let Some(binary) = engine_binary(&bundle) {
                return Ok(binary);
            }
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for directory in env::split_paths(&path) {
            for name in ["sunshine", "Sunshine"] {
                let candidate = directory.join(name);
                if is_executable(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(
        "未找到 Sunshine 引擎。请安装 Sunshine.app，或用 --sunshine 指定 .app 或可执行文件。"
            .into(),
    )
}

fn engine_binary(path: &Path) -> Option<PathBuf> {
    let is_app = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        && path.is_dir();
    let binary = if is_app {
        path.join("Contents/MacOS/Sunshine")
    } else {
        path.to_owned()
    };
    if !is_executable(&binary) {
        return None;
    }
    std::path::absolute(&binary).ok()
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

pub(crate) fn resources_dir(engine: &Path) -> Option<PathBuf> {
    if engine.file_name()?.to_str()? != "Sunshine" {
        return None;
    }
    let macos = engine.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app
        .extension()
        .and_then(|extension| extension.to_str())
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("app"))
    {
        return None;
    }
    let resources = contents.join("Resources");
    resources.join("assets").is_dir().then_some(resources)
}

pub(crate) struct ChildGuard(Child);

impl ChildGuard {
    pub(crate) fn new(child: Child) -> Self {
        Self(child)
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        self.0.try_wait()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_some() {
            return;
        }
        if let Ok(pid) = i32::try_from(self.0.id()) {
            if pid > 0 {
                unsafe {
                    kill(pid, SIGNAL_TERMINATE);
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
