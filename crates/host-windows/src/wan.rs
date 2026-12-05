//! Keep rendezvous off the engine thread. Only current LAN pairings can start a direct bridge.
use crate::lan::{SessionControls, SessionListener};
use crate::lease::PairedClients;
use crate::wan_http::Coordinator;
use crate::windows_job::KillOnClose;
use flashlink_wan_signaling::{
    fingerprint, unix_time, Envelope, Identity, CLOCK_SKEW_SECS, MAX_DATA,
};
use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use std::{fs, thread};

const MAX_SESSIONS: usize = 4;
const POLL: Duration = Duration::from_secs(9);
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Host {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Host {
    pub fn start(dir: &Path, engine: &Path, base: u16, controls: SessionControls) -> Option<Self> {
        let dir = dir.to_owned();
        let engine = engine.to_owned();
        let (stop, recv) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("FlashLink WAN".into())
            .spawn(move || {
                if let Err(e) = supervise(&dir, &engine, base, controls, recv) {
                    note(&dir, &format!("无法开始跨网直连：{e}"));
                }
            })
            .ok()?;
        Some(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn note(dir: &Path, text: &str) {
    if let Ok(mut file) = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join("flashlink-sunshine.log"))
    {
        let _ = writeln!(file, "[FlashLink WAN] {text}");
    }
}

struct SignalDir(PathBuf);
impl Drop for SignalDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Session {
    client: String,
    signal: SignalDir,
    listener: SessionListener,
    child: Child,
    _job: KillOnClose,
    started: Instant,
    answered: bool,
    posting: bool,
    next_post: Instant,
    answer: Option<Envelope>,
}

impl Session {
    fn start(
        dir: &Path,
        exe: &Path,
        base: u16,
        stun: &str,
        controls: &SessionControls,
        offer: &Envelope,
    ) -> io::Result<Self> {
        let mut owner = [0; 32];
        for (index, byte) in owner.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&offer.client[index * 2..index * 2 + 2], 16)
                .map_err(io::Error::other)?;
        }
        let listener = controls.listen(owner)?;
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let path = dir.join(format!("wan-{:032x}", u128::from_ne_bytes(nonce)));
        fs::create_dir(&path)?;
        let signal = SignalDir(path);
        fs::write(signal.0.join("remote.sdp"), &offer.data)?;
        let job = KillOnClose::new()?;
        let mut child = Command::new(exe)
            .args([
                "--role",
                "host",
                "--base",
                &base.to_string(),
                "--sidecar-port",
                &listener.port()?.to_string(),
                "--stun",
                stun,
                "--signal-dir",
            ])
            .arg(&signal.0)
            .current_dir(&signal.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()?;
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let started = Instant::now();
        Ok(Self {
            client: offer.client.clone(),
            signal,
            listener,
            child,
            _job: job,
            started,
            answered: false,
            posting: false,
            next_post: started,
            answer: None,
        })
    }

    fn live(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|s| s.is_none())
            && (self.started.elapsed() < SETUP_TIMEOUT
                || (self.answered && self.signal.0.join("ready").is_file()))
    }

    fn read_answer(&self) -> io::Result<String> {
        let mut sdp = String::new();
        fs::File::open(self.signal.0.join("local.sdp"))?
            .take((MAX_DATA + 1) as u64)
            .read_to_string(&mut sdp)?;
        if sdp.len() > MAX_DATA {
            return Err(io::Error::other("oversized local SDP"));
        }
        Ok(sdp)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Reply {
    session: String, // Empty for presence polls.
    result: io::Result<Option<Envelope>>,
}

fn exchange(
    server: &Arc<Coordinator>,
    output: &mpsc::Sender<Reply>,
    request: Envelope,
) -> io::Result<()> {
    let (server, output) = (server.clone(), output.clone());
    thread::Builder::new()
        .name("FlashLink rendezvous".into())
        .spawn(move || {
            let result = server.exchange(&request);
            let _ = output.send(Reply {
                session: request.session,
                result,
            });
        })?;
    Ok(())
}

fn supervise(
    dir: &Path,
    engine: &Path,
    base: u16,
    controls: SessionControls,
    stop: mpsc::Receiver<()>,
) -> io::Result<()> {
    let bridge = crate::bundle::wan_bridge(engine)?;
    let server = Arc::new(Coordinator::load()?);
    let id = Identity::from_pem(
        &fs::read(dir.join("flashlink-cert.pem"))?,
        &fs::read(dir.join("flashlink-key.pem"))?,
    )
    .map_err(io::Error::other)?;
    let clients = PairedClients(dir.join("flashlink-state.json"), None);
    let (send, replies) = mpsc::channel::<Reply>();
    let mut sessions: HashMap<String, Session> = HashMap::new();
    let mut seen = HashMap::new();
    let mut allowed = BTreeSet::new();
    let mut advertised = false;
    let mut poll_had_clients = false;
    let mut polling = false;
    let mut next_poll = Instant::now();
    let mut refresh = next_poll;
    let mut failed = false;
    loop {
        let now = Instant::now();
        if now >= refresh {
            let current: BTreeSet<_> = clients
                .enabled()
                .unwrap_or_default()
                .iter()
                .map(|cert| fingerprint(cert.as_ref()))
                .collect();
            if current != allowed {
                next_poll = now;
            }
            allowed = current;
            refresh = now + Duration::from_secs(1);
        }
        sessions.retain(|_, session| allowed.contains(&session.client) && session.live());
        seen.retain(|_, until| *until > now);
        for event in replies.try_iter() {
            if !event.session.is_empty() {
                if let Some(session) = sessions.get_mut(&event.session) {
                    session.posting = false;
                    session.answered = matches!(event.result, Ok(None));
                    session.next_post = now + Duration::from_secs(2);
                }
                continue;
            }
            polling = false;
            let offer = match event.result {
                Ok(value) => {
                    advertised = poll_had_clients;
                    failed = false;
                    value
                }
                Err(e) => {
                    if !failed {
                        note(dir, &format!("协调服务暂时不可用：{e}"));
                    }
                    failed = true;
                    continue;
                }
            };
            let Some(offer) = offer else { continue };
            if sessions.len() == MAX_SESSIONS
                || seen.len() >= 256
                || seen.contains_key(&offer.session)
                || offer.op != "offer"
                || offer.host != id.id()
                || !allowed.contains(&offer.client)
                || offer.verify(unix_time()).is_err()
            {
                continue;
            }
            seen.insert(
                offer.session.clone(),
                now + Duration::from_secs(2 * CLOCK_SKEW_SECS + 1),
            );
            match Session::start(dir, &bridge, base, &server.stun, &controls, &offer) {
                Ok(session) => {
                    sessions.insert(offer.session, session);
                }
                Err(e) => note(dir, &format!("创建直连会话失败：{e}")),
            }
        }
        if !polling && now >= next_poll && (!allowed.is_empty() || advertised) {
            let mut data = base.to_string();
            for peer in &allowed {
                data.push('\n');
                data.push_str(peer);
            }
            let poll = id
                .sign("poll", id.id(), "", "", &data)
                .map_err(io::Error::other)?;
            exchange(&server, &send, poll)?;
            poll_had_clients = !allowed.is_empty();
            polling = true;
            next_poll = now + POLL;
        }
        for (token, session) in &mut sessions {
            session.listener.accept();
            if session.answered || session.posting || now < session.next_post {
                continue;
            }
            if session.answer.is_none() {
                let Ok(sdp) = session.read_answer() else {
                    continue;
                };
                session.answer = Some(
                    id.sign("answer", id.id(), &session.client, token, &sdp)
                        .map_err(io::Error::other)?,
                );
            }
            if let Some(answer) = &session.answer {
                exchange(&server, &send, answer.clone())?;
                session.posting = true;
            }
        }
        if !matches!(
            stop.recv_timeout(Duration::from_millis(if sessions.is_empty() {
                250
            } else {
                50
            })),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
