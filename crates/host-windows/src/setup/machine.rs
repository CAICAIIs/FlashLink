//! One administrator approval for the whole component list, including retries.
//! The elevated process gets an immutable plan on its command line. The desktop
//! can only request individual, allowlisted steps and never sends code or paths.
use super::files;
use crate::{privacy_driver, setup_components, stream_runtime, ui_bridge};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    ptr, thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Plan {
    pid: u32,
    port: u16,
    token: String,
    root: PathBuf,
    uninstall: bool,
    remove_vigem: bool,
}

type Outcome = Result<(bool, String), String>;
pub(super) struct Worker(BufReader<TcpStream>);

fn line(stream: &mut BufReader<TcpStream>) -> io::Result<String> {
    let mut data = String::new();
    ui_bridge::next_line(stream, &mut data)
        .ok_or_else(|| io::Error::other("与系统组件安装进程的连接已中断"))?;
    Ok(data.trim_end().to_owned())
}

impl Worker {
    pub(super) fn start(root: &Path, uninstall: bool, remove_vigem: bool) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let plan = Plan {
            pid: std::process::id(),
            port: listener.local_addr()?.port(),
            token: ui_bridge::new_token().map_err(io::Error::other)?,
            root: root.to_owned(),
            uninstall,
            remove_vigem,
        };
        let param = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&plan)?);
        let launch = thread::spawn(move || {
            privacy_driver::launch_elevated(ptr::null_mut(), &format!("--setup-components {param}"))
        });
        let until = Instant::now() + Duration::from_secs(180);
        loop {
            match listener.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false)?;
                    socket.set_nodelay(true)?;
                    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
                    let mut reader = BufReader::new(socket);
                    if !line(&mut reader)
                        .is_ok_and(|token| ui_bridge::token_matches(&plan.token, &token))
                    {
                        continue;
                    }
                    reader
                        .get_ref()
                        .set_read_timeout(Some(Duration::from_secs(1200)))?;
                    let mut worker = Self(reader);
                    worker.result()?.map_err(io::Error::other)?;
                    return Ok(worker);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if launch.is_finished() {
                let code = launch
                    .join()
                    .map_err(|_| io::Error::other("授权进程异常退出"))??;
                return Err(io::Error::other(format!(
                    "无法启动系统组件安装进程（{code}）"
                )));
            }
            if Instant::now() > until {
                return Err(io::Error::other("等待 Windows 管理员授权超时。"));
            }
            thread::sleep(Duration::from_millis(60));
        }
    }
    fn result(&mut self) -> io::Result<Outcome> {
        Ok(serde_json::from_str(&line(&mut self.0)?)?)
    }
    pub(super) fn run(&mut self, name: &str) -> io::Result<Outcome> {
        writeln!(self.0.get_mut(), "{name}")?;
        self.result()
    }
}

fn initialize(plan: &Plan) -> io::Result<()> {
    let (_process, owner) = stream_runtime::caller(plan.pid)?;
    files::validate(&plan.root)?;
    stream_runtime::check_owner()?;
    if !plan.uninstall {
        // Never grant access to an existing directory. Only create the app's
        // own dedicated child in Program Files. Services have separate ACLs.
        let protected = privacy_driver::program_files()?.join("FlashLink");
        if plan
            .root
            .to_string_lossy()
            .eq_ignore_ascii_case(&protected.to_string_lossy())
            && !protected.try_exists()?
        {
            stream_runtime::protected_dir(
                &protected,
                &format!("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{owner})"),
            )?;
        }
    }
    Ok(())
}

pub(super) fn serve(encoded: &str) -> io::Result<()> {
    let plan: Plan =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).map_err(io::Error::other)?)?;
    let mut stream = BufReader::new(TcpStream::connect(("127.0.0.1", plan.port))?);
    stream
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(600)))?;
    writeln!(stream.get_mut(), "{}", plan.token)?;
    let status: Outcome = initialize(&plan)
        .map(|_| (false, String::new()))
        .map_err(|e| e.to_string());
    writeln!(stream.get_mut(), "{}", serde_json::to_string(&status)?)?;
    if status.is_err() {
        return Ok(());
    }
    let mut done = Vec::new();
    while let Ok(name) = line(&mut stream) {
        if !matches!(name.as_str(), "vdd" | "stream" | "vigem" | "firewall")
            || (plan.uninstall && name == "vigem" && !plan.remove_vigem)
            || done.contains(&name)
        {
            break;
        }
        let outcome = if plan.uninstall {
            setup_components::uninstall(&name)
        } else {
            setup_components::install(&name, &plan.root, plan.pid)
        };
        if outcome.is_ok() {
            done.push(name);
        }
        writeln!(stream.get_mut(), "{}", serde_json::to_string(&outcome)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let server = listener.accept().unwrap().0;
        for stream in [&client, &server] {
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
        }
        (client, server)
    }

    #[test]
    fn retry_reuses_the_worker_and_preserves_successes_and_reboot() {
        // Only exercise the protocol. No elevation, driver or registry operations.
        let (worker, peer) = pair();
        let (mut ui, events) = pair();
        let responder = thread::spawn(move || {
            let mut peer = BufReader::new(peer);
            for (name, outcome) in [
                ("vdd", Ok((true, String::new()))),
                ("vigem", Err("下载失败".to_owned())),
                ("firewall", Ok((false, String::new()))),
                ("vigem", Ok((false, String::new()))),
            ] {
                assert_eq!(line(&mut peer).unwrap(), name);
                writeln!(
                    peer.get_mut(),
                    "{}",
                    serde_json::to_string(&outcome).unwrap()
                )
                .unwrap();
            }
        });
        let mut plan = super::super::Plan {
            root: PathBuf::new(),
            choices: Default::default(),
            uninstall: false,
            worker: Some(Worker(BufReader::new(worker))),
            done: ["app", "stream"].into_iter().collect(),
            reboot: false,
        };
        plan.execute(&mut ui).unwrap();
        assert!(plan.reboot && plan.worker.is_some());
        assert!(!plan.done.contains("vigem") && plan.done.contains("firewall"));
        plan.execute(&mut ui).unwrap();
        assert!(plan.reboot && plan.worker.is_none());
        assert_eq!(plan.done.len(), 5);
        responder.join().unwrap();
        drop(ui);
        let results: Vec<serde_json::Value> = BufReader::new(events)
            .lines()
            .map(|s| serde_json::from_str::<serde_json::Value>(&s.unwrap()).unwrap())
            .filter(|event| event["type"] == "result")
            .collect();
        assert_eq!(results.len(), 4);
        assert_eq!(results[1]["message"], "下载失败");
        assert_eq!(results[3]["id"], "vigem");
        assert_eq!(results[3]["ok"], true);
    }
}
