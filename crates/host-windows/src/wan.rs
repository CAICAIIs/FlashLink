//! Windows WAN bridge launcher backed by `flashlink_host_core::wan`.
use crate::lan::SessionControls;
use crate::service::Event;
use crate::windows_job::KillOnClose;
use flashlink_host_core::wan::{BridgeSpawner, Host as CoreHost, Registration};
pub use flashlink_host_core::wan::{Status, WanPairInfo};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::mpsc;

struct WindowsBridgeSpawner;

impl BridgeSpawner for WindowsBridgeSpawner {
    fn spawn(&self, command: &mut Command) -> io::Result<(Child, Box<dyn Send>)> {
        let job = KillOnClose::new()?;
        let mut child = crate::bundle::spawn_bridge(command.creation_flags(0x08000000))?;
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, Box::new(job)))
    }
}

pub struct Host(CoreHost);

impl Host {
    pub fn start(
        dir: &Path,
        engine: &Path,
        base: u16,
        host_name: String,
        controls: SessionControls,
        ui: &mpsc::Sender<Event>,
    ) -> Option<Self> {
        let bridge = crate::bundle::wan_bridge(engine);
        let status_events = ui.clone();
        let pair_events = ui.clone();
        let host = CoreHost::start_with_pairing(
            dir,
            bridge,
            base,
            host_name,
            controls,
            WindowsBridgeSpawner,
            move |status| {
                let _ = status_events.send(Event::Wan(status));
            },
            move |pair| {
                let _ = pair_events.send(Event::WanPair(pair));
            },
        );
        if host.is_none() {
            let _ = ui.send(Event::Wan(Status::new(Registration::ComponentUnavailable)));
        }
        host.map(Self)
    }

    pub fn open_pair_code(&self) -> bool {
        self.0.open_pair_code()
    }

    pub fn close_pair_code(&self) {
        self.0.close_pair_code();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Keeps the production service alive for an emulator/phone test with a separate host profile.
    /// The operator confirms the exact pairing code in allow.txt and writes stop to finish.
    #[test]
    #[ignore = "requires an interactive Windows desktop, a bundled engine and an Android client"]
    fn paired_stream_host() {
        use crate::service::{self, Action, Event};
        let work = PathBuf::from(std::env::var_os("FLASHLINK_WAN_TEST_DIR").unwrap());
        let engine = PathBuf::from(std::env::var_os("FLASHLINK_WAN_TEST_ENGINE").unwrap());
        let base: u16 = std::env::var("FLASHLINK_WAN_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let options = crate::Options {
            sunshine: Some(engine),
            state_dir: Some(work.join("profile")),
            port: Some(base),
        };
        let (events, inbox) = mpsc::channel();
        let (commands, actions) = mpsc::channel();
        let service = thread::spawn(move || service::serve(&options, &events, &actions));
        let mut pending = None;
        let started = Instant::now();
        while !service.is_finished() && started.elapsed() < Duration::from_secs(3600) {
            if work.join("stop").exists() {
                break;
            }
            if let Ok(event) = inbox.recv_timeout(Duration::from_millis(150)) {
                match event {
                    Event::Online { base, .. } => eprintln!("Test host ready at base {base}"),
                    Event::Status(text) => eprintln!("{text}"),
                    Event::Paused(state) => eprintln!("Desktop {state:?}"),
                    Event::Ask {
                        id,
                        name,
                        address,
                        code,
                    } => {
                        eprintln!("Pairing {name} at {address} with code {code}");
                        pending = Some((id, code));
                    }
                    Event::Dismiss => pending = None,
                    _ => (),
                }
            }
            if let (Some((id, code)), Ok(input)) =
                (&pending, fs::read_to_string(work.join("allow.txt")))
            {
                if input.trim() == code {
                    fs::remove_file(work.join("allow.txt")).unwrap();
                    commands.send(Action::Answer(id.clone(), true)).unwrap();
                    pending = None;
                }
            }
        }
        let _ = commands.send(Action::Stop);
        service.join().unwrap().unwrap();
    }
}
