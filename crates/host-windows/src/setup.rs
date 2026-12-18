//! Single-file Windows setup. The Flutter wizard and file operations run as
//! the interactive user. Only the fixed machine component plan runs elevated.
mod files;
mod machine;

use crate::{
    bundle, host_update,
    lan_diagnostics::{Monitor, Target},
    setup_components, ui_bridge,
};
use files::HOST;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    time::Duration,
};

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Choices {
    desktop: bool,
    menu: bool,
    tray: bool,
    #[serde(default, skip_serializing)]
    purge: bool,
    #[serde(default, skip_serializing)]
    purge_client: bool,
    #[serde(default, skip_serializing)]
    remove_vigem: bool,
}
impl Default for Choices {
    fn default() -> Self {
        Self {
            desktop: true,
            menu: true,
            tray: false,
            purge: false,
            purge_client: false,
            remove_vigem: false,
        }
    }
}

// A second setup window must not race an upgrade or recreate files while
// the first one is removing the user's installation.
fn exclusive_setup() -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
        System::Threading::CreateMutexW,
    };
    let name = "Local\\FlashLink-Setup\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    unsafe {
        let raw = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        let guard = OwnedHandle::from_raw_handle(raw);
        if existing {
            return Err(io::Error::other(
                "安装维护窗口已打开，请先完成或关闭该窗口。",
            ));
        }
        Ok(guard)
    }
}

pub fn tray_start() -> bool {
    env::args_os().nth(1).as_deref() == Some(OsStr::new("--tray"))
}

fn existing() -> io::Result<Option<PathBuf>> {
    if let Some(root) = files::registered() {
        return Ok(Some(root));
    }
    let root = bundle::default_root()?;
    // A retained profile (or a portable host) is not an installed application.
    // Only an existing host executable or the registered install locks the path.
    Ok(root.join(HOST).is_file().then_some(root))
}

pub fn installed_root() -> Option<PathBuf> {
    // Resolve from the running executable even during an update trial. A
    // standalone ZIP must never accidentally become a managed installation.
    let exe = env::current_exe().ok()?;
    let base = exe.parent()?.parent()?;
    (exe == base.join(HOST) && files::saved(base).is_some()).then(|| base.to_owned())
}

pub fn on_launch(development: bool) -> io::Result<bool> {
    if !bundle::single_file()? {
        return Ok(false);
    }
    if development {
        return Ok(false);
    }
    if let Some(root) = installed_root() {
        if env::var_os("FLASHLINK_UPDATE_BOOT").is_none() {
            let _guard = exclusive_setup()?;
            let _ = files::refresh_version(&root);
            if !tray_start() && files::notify_host(&root.join(HOST), false)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    if let Some(root) = existing()? {
        let exe = root.join(HOST);
        let package = env::current_exe()?;
        if files::same_file(&exe, &package) {
            // Let a pre-wizard updater complete its trial before offering the
            // in-place migration on the next interactive launch.
            if env::var_os("FLASHLINK_UPDATE_BOOT").is_some() {
                return Ok(false);
            }
            spawn_maintenance(false)?;
            return Ok(true);
        }
        if bundle::product_version(&exe)
            .zip(bundle::product_version(&package))
            .is_some_and(|(old, new)| old > new)
        {
            Command::new(exe).args(env::args_os().skip(1)).spawn()?;
            return Ok(true);
        }
    }
    wizard(false)?;
    Ok(true)
}

pub fn dispatch(
    op: Option<&OsStr>,
    mut args: impl Iterator<Item = OsString>,
) -> Option<io::Result<()>> {
    match op?.to_str()? {
        "--setup-components" => {
            let result = args
                .next()
                .and_then(|arg| arg.into_string().ok())
                .ok_or_else(|| io::Error::other("系统组件请求不完整"))
                .and_then(|encoded| machine::serve(&encoded));
            std::process::exit(if result.is_ok() { 0 } else { 1 });
        }
        "--uninstall" | "--repair" if args.next().is_none() => {
            Some(maintenance(op? == "--uninstall"))
        }
        "--maintenance" => Some(match args.next().as_deref().and_then(OsStr::to_str) {
            Some("remove") => wizard(true),
            Some("repair") => wizard(false),
            _ => Err(io::Error::other("维护参数无效")),
        }),
        _ => None,
    }
}

// Move out of the installation before deleting/replacing it. The launcher
// exits immediately and a user-mode janitor waits for just this random copy.
pub(crate) fn maintenance(uninstall: bool) -> io::Result<()> {
    let root =
        installed_root().ok_or_else(|| io::Error::other("请从已安装的 FlashLink 启动维护。"))?;
    if uninstall && files::registered().as_deref() != Some(&root) {
        return Err(io::Error::other("安装记录不完整，请重新运行安装包。"));
    }
    spawn_maintenance(uninstall)
}

fn spawn_maintenance(uninstall: bool) -> io::Result<()> {
    let temp = env::temp_dir();
    let copy = temp.join(format!("FlashLink-maintenance-{}.exe", bundle::nonce()?));
    let mut out = fs::File::create_new(&copy)?;
    io::copy(&mut fs::File::open(env::current_exe()?)?, &mut out)?;
    drop(out);
    let child = Command::new(&copy)
        .current_dir(&temp)
        .args(["--maintenance", if uninstall { "remove" } else { "repair" }])
        .spawn()?;
    host_update::powershell(
        r#"
        $p=Get-Process -Id ([int]$env:FLASHLINK_MAINTENANCE_PID) -ErrorAction SilentlyContinue
        if ($p) { $p.WaitForExit() }
        [IO.File]::Delete($env:FLASHLINK_MAINTENANCE_COPY)
    "#,
    )?
    .env("FLASHLINK_MAINTENANCE_PID", child.id().to_string())
    .env("FLASHLINK_MAINTENANCE_COPY", copy)
    .current_dir(temp)
    .spawn()?;
    Ok(())
}

fn send(socket: &mut TcpStream, data: Value) -> io::Result<()> {
    writeln!(socket, "{data}")
}

fn wizard(uninstall: bool) -> io::Result<()> {
    let temp = env::temp_dir().join(format!("FlashLink-setup-{}", bundle::nonce()?));
    fs::create_dir(&temp)?;
    let result = (|| {
        let exe = bundle::prepare_ui_at(&temp)?
            .ok_or_else(|| io::Error::other("安装包未包含安装界面。"))?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let token = ui_bridge::new_token().map_err(io::Error::other)?;
        let mut frontend =
            ui_bridge::Frontend::spawn(&exe, listener.local_addr()?.port(), &token, true)
                .map_err(io::Error::other)?;
        let socket = ui_bridge::accept_ui(&listener, &mut frontend).map_err(io::Error::other)?;
        drop(listener);
        // Winsock inherits the nonblocking listener mode on accepted sockets.
        // The wizard waits for deliberate user input after the handshake.
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(10)))?;
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        ui_bridge::next_line(&mut reader, &mut line)
            .ok_or_else(|| io::Error::other("安装界面连接中断"))?;
        ui_bridge::check_hello(&token, &line).map_err(io::Error::other)?;
        reader.get_ref().set_read_timeout(None)?;
        let result = session(&mut reader, uninstall);
        let _ = send(reader.get_mut(), json!({"type":"quit"}));
        frontend.finish(Duration::from_secs(3));
        result
    })();
    let _ = fs::remove_dir_all(temp);
    result
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Action {
    Start { root: PathBuf, choices: Choices },
    Retry,
    Launch,
    LanCheck,
    LanMakePrivate { token: String },
}

struct Plan {
    root: PathBuf,
    choices: Choices,
    uninstall: bool,
    worker: Option<machine::Worker>,
    done: BTreeSet<&'static str>,
    reboot: bool,
}

// While a check runs the window must still accept Launch, retry or close.
// Peek with a timeout only before starting a frame so a fragmented JSON
// message can never be mistaken for a disconnect.
fn wait_for_action(reader: &mut BufReader<TcpStream>, lan: &mut Monitor) -> io::Result<()> {
    while lan.busy() {
        if let Some(msg) = lan.poll() {
            return send(reader.get_mut(), serde_json::to_value(msg)?);
        }
        if !reader.buffer().is_empty() {
            break;
        }
        let socket = reader.get_ref();
        socket.set_read_timeout(Some(Duration::from_millis(120)))?;
        let result = socket.peek(&mut [0]);
        socket.set_read_timeout(None)?;
        match result {
            Ok(_) => break,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn session(reader: &mut BufReader<TcpStream>, uninstall: bool) -> io::Result<()> {
    let guard = exclusive_setup()?;
    let previous = existing()?;
    if uninstall && (previous.is_none() || files::registered() != previous) {
        return Err(io::Error::other("未找到已安装的 FlashLink"));
    }
    let root = previous.clone().unwrap_or(bundle::default_root()?);
    let choices = files::saved(&root).unwrap_or_default();
    let retained = previous.is_none() && files::retained_profile(&root);
    let has_vigem = uninstall && setup_components::has_vigem();
    send(
        reader.get_mut(),
        json!({"type":"configuration","root":root,"choices":choices,"upgrade":previous.is_some(),
        "retained":retained,"uninstall":uninstall,"vigem":has_vigem,"version":flashlink_update::WINDOWS_VERSION}),
    )?;
    let mut plan: Option<Plan> = None;
    let mut lan = Monitor::default();
    let mut line = String::new();
    loop {
        wait_for_action(reader, &mut lan)?;
        if ui_bridge::next_line(reader, &mut line).is_none() {
            break;
        }
        let socket = reader.get_mut();
        match serde_json::from_str(&line)? {
            Action::Start { root, mut choices } if plan.is_none() => {
                let root = previous
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(root.to_string_lossy().replace('/', "\\")));
                if let Err(e) = files::check_target(&root, previous.is_some()) {
                    send(socket, json!({"type":"invalid","message":e.to_string()}))?;
                    continue;
                }
                choices.remove_vigem &= has_vigem;
                plan = Some(Plan {
                    root,
                    choices,
                    uninstall,
                    worker: None,
                    done: BTreeSet::new(),
                    reboot: false,
                });
            }
            Action::Retry if plan.is_some() => {
                // Discard any in-flight read of pre-repair rules.
                lan = Monitor::default();
            }
            action @ (Action::LanCheck | Action::LanMakePrivate { .. }) if !uninstall => {
                if let Some(plan) = plan.as_ref().filter(|p| p.done.contains("app")) {
                    let status = match action {
                        Action::LanMakePrivate { token } => {
                            lan.make_setup_network_private(plan.root.clone(), token)
                        }
                        _ => lan.inspect(Target::Setup(plan.root.clone())),
                    };
                    send(socket, serde_json::to_value(status)?)?;
                }
                continue;
            }
            Action::Launch if !uninstall => {
                if let Some(plan) = &plan {
                    if plan.done.contains("app") {
                        drop(guard);
                        Command::new(plan.root.join(HOST))
                            .current_dir(&plan.root)
                            .spawn()?;
                        break;
                    }
                }
                continue;
            }
            _ => continue,
        }
        let current = plan.as_mut().unwrap();
        let outcome = current.execute(socket);
        if let Err(e) = &outcome {
            if current.done.is_empty()
                && e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_CANCELLED as i32)
            {
                plan = None;
                send(
                    socket,
                    json!({"type":"invalid","message":"已取消管理员授权，未进行更改。"}),
                )?;
                continue;
            }
        }
        let error = outcome.err().map(|e| e.to_string());
        let hint = if !uninstall && std::net::TcpListener::bind(("0.0.0.0", 47989)).is_err() {
            "端口 47989 已被占用，启动时会尝试其他端口。"
        } else {
            ""
        };
        send(
            socket,
            json!({"type":"complete","error":error,"reboot":current.reboot,"hint":hint,
            "installed":!uninstall && current.done.contains("app")}),
        )?;
        if !uninstall && current.done.contains("app") {
            let status = lan.inspect(Target::Setup(current.root.clone()));
            send(socket, serde_json::to_value(status)?)?;
        }
    }
    Ok(())
}

impl Plan {
    fn execute(&mut self, socket: &mut TcpStream) -> io::Result<()> {
        let first = if self.uninstall { "stop" } else { "app" };
        if self.worker.is_none() {
            self.worker = Some(machine::Worker::start(
                &self.root,
                self.uninstall,
                self.choices.remove_vigem,
            )?);
        }
        if !self.done.contains(first) {
            send(socket, json!({"type":"working","id":first}))?;
            let result = files::stop(&self.root, &self.choices).and_then(|_| {
                if self.uninstall {
                    Ok(())
                } else {
                    files::deploy(&self.root, &self.choices)
                }
            });
            if !self.report(
                socket,
                first,
                result
                    .map(|_| (false, String::new()))
                    .map_err(|e| e.to_string()),
            )? {
                return Ok(());
            }
        }
        let mut success = true;
        let steps = if self.uninstall {
            ["stream", "vdd", "firewall", "vigem"]
        } else {
            ["vdd", "stream", "vigem", "firewall"]
        };
        for id in steps {
            if self.done.contains(id)
                || (self.uninstall && id == "vigem" && !self.choices.remove_vigem)
            {
                continue;
            }
            send(socket, json!({"type":"working","id":id}))?;
            if !self.uninstall && id == "stream" {
                if let Err(e) = bundle::prepare_stream_installer(&self.root)
                    .and_then(|()| files::identity(&self.root))
                {
                    self.report(socket, id, Err(e.to_string()))?;
                    success = false;
                    continue;
                }
            }
            let outcome = match self.worker.as_mut().unwrap().run(id) {
                Ok(result) => result,
                Err(e) => {
                    self.worker = None;
                    return Err(e);
                }
            };
            success &= self.report(socket, id, outcome)?;
        }
        if self.uninstall && success && !self.done.contains("cleanup") {
            send(socket, json!({"type":"working","id":"cleanup"}))?;
            let result = files::cleanup(&self.root, &self.choices);
            success = self.report(
                socket,
                "cleanup",
                result
                    .map(|_| (false, String::new()))
                    .map_err(|e| e.to_string()),
            )?;
        }
        if success {
            self.worker = None;
        }
        Ok(())
    }

    fn report(
        &mut self,
        socket: &mut TcpStream,
        id: &'static str,
        outcome: Result<(bool, String), String>,
    ) -> io::Result<bool> {
        let ok = outcome.is_ok();
        let (reboot, message) = outcome.unwrap_or_else(|error| (false, error));
        self.reboot |= reboot;
        if ok {
            self.done.insert(id);
        }
        send(
            socket,
            json!({"type":"result","id":id,"ok":ok,"message":message,"reboot":reboot}),
        )?;
        Ok(ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashlink_host_core::ui_protocol::LanStatus;
    use std::{io::BufRead, sync::mpsc, thread};

    #[test]
    fn a_slow_network_check_never_holds_up_launch_or_consumes_a_partial_command() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut reader = BufReader::new(listener.accept().unwrap().0);
        let (tx, rx) = mpsc::channel();
        let mut lan = Monitor::simulated(thread::spawn(move || {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            thread::sleep(Duration::from_millis(220));
            LanStatus::default()
        }));
        client.write_all(br#"{"type":"la"#).unwrap();
        wait_for_action(&mut reader, &mut lan).unwrap();
        assert!(lan.busy());
        assert_eq!(reader.get_ref().read_timeout().unwrap(), None);
        client.write_all(b"unch\"}\n").unwrap();
        let mut line = String::new();
        ui_bridge::next_line(&mut reader, &mut line).unwrap();
        assert!(matches!(serde_json::from_str(&line), Ok(Action::Launch)));

        tx.send(()).unwrap();
        wait_for_action(&mut reader, &mut lan).unwrap();
        assert!(!lan.busy());
        line.clear();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        BufReader::new(client).read_line(&mut line).unwrap();
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["type"], "lan_status");
        assert_eq!(frame["status"]["busy"], false);
    }
}
