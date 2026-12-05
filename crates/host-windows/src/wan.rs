//! Keep rendezvous off the engine thread. Only current LAN pairings can start a WAN bridge.
mod diagnostics;

use crate::lan::{SessionControls, SessionListener};
use crate::lease::{ClientAuth, PairedClients};
use crate::service::Event;
use crate::wan_http::{Coordinator, OfferResponse};
use crate::windows_job::KillOnClose;
use diagnostics::Trace;
use flashlink_wan_signaling::{
    fingerprint, unix_time, Envelope, Identity, CLOCK_SKEW_SECS, MAX_DATA,
};
use serde::{Deserialize, Serialize};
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
// The bridge has a 120s ICE/secure-channel budget once it applies the remote description.
// Keep a separate guard for a child that never responds.
const SETUP_TIMEOUT: Duration = Duration::from_secs(135);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Registration {
    NeedsPairing,
    Registering,
    Registered,
    CoordinatorUnavailable,
    PairingDataUnavailable,
    ComponentUnavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mapping {
    #[default]
    Idle,
    Unavailable,
    Checking,
    Unneeded,
    Mapped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub registration: Registration,
    pub connected: usize,
    #[serde(default)]
    pub relayed: usize,
    pub connecting: usize,
    pub mapping: Mapping,
}

impl Status {
    fn new(registration: Registration) -> Self {
        Self {
            registration,
            connected: 0,
            relayed: 0,
            connecting: 0,
            mapping: Mapping::Idle,
        }
    }

    fn add_session(&mut self, ready: bool, relayed: bool, mapping: Option<&str>) {
        if ready {
            self.connected += 1;
            self.relayed += usize::from(relayed);
        } else {
            self.connecting += 1;
        }
        self.mapping = self.mapping.max(match mapping.map(str::trim) {
            Some("mapped") => Mapping::Mapped,
            Some("unneeded") => Mapping::Unneeded,
            Some("unavailable") => Mapping::Unavailable,
            _ => Mapping::Checking,
        });
    }
}

pub struct Host {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Host {
    pub fn start(
        dir: &Path,
        engine: &Path,
        base: u16,
        controls: SessionControls,
        ui: &mpsc::Sender<Event>,
    ) -> Option<Self> {
        let dir = dir.to_owned();
        let engine = engine.to_owned();
        let (stop, recv) = mpsc::channel();
        let events = ui.clone();
        let worker = thread::Builder::new()
            .name("FlashLink WAN".into())
            .spawn(move || {
                if let Err(e) = supervise(&dir, &engine, base, controls, recv, &events) {
                    note(&dir, &format!("无法开始跨网连接：{e}"));
                    let _ =
                        events.send(Event::Wan(Status::new(Registration::ComponentUnavailable)));
                }
            })
            .inspect_err(|_| {
                let _ = ui.send(Event::Wan(Status::new(Registration::ComponentUnavailable)));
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
    trace: Trace,
    output: Option<thread::JoinHandle<()>>,
    client: String,
    signal: SignalDir,
    listener: SessionListener,
    child: Child,
    _job: KillOnClose,
    started: Instant,
    answered: bool,
    posting: bool,
    next_post: Instant,
    answer: Option<String>,
}

impl Session {
    fn start(
        dir: &Path,
        exe: &Path,
        base: u16,
        server: &Coordinator,
        controls: &SessionControls,
        response: &OfferResponse,
        trace: Trace,
    ) -> io::Result<Self> {
        let (offer, turn) = response.parts();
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
        if let Some(turn) = turn {
            fs::write(signal.0.join("turn.json"), serde_json::to_vec(turn)?)?;
        }
        fs::write(signal.0.join("remote.sdp"), &offer.data)?;
        let job = KillOnClose::new()?;
        let mut command = Command::new(exe);
        command
            .args([
                "--role",
                "host",
                "--base",
                &base.to_string(),
                "--sidecar-port",
                &listener.port()?.to_string(),
                "--stun",
                &server.stun,
                "--signal-dir",
            ])
            .arg(&signal.0);
        if let Some(alt) = &server.stun_alternate {
            command.arg("--stun-alternate").arg(alt);
        }
        let mut child = command
            .current_dir(&signal.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()?;
        if let Err(e) = job.attach(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let stdout = child.stdout.take().expect("piped bridge stdout");
        let diagnostics = trace.clone();
        let output = thread::Builder::new()
            .name("FlashLink WAN diagnostics".into())
            .spawn(move || diagnostics.read_native(stdout))?;
        let started = Instant::now();
        Ok(Self {
            trace,
            output: Some(output),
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

    fn end_reason(&mut self) -> Option<&'static str> {
        match self.child.try_wait() {
            Ok(Some(status)) if status.success() => Some("bridge_ended"),
            Ok(Some(_)) | Err(_) => Some("bridge_exited"),
            Ok(None)
                if self.started.elapsed() >= SETUP_TIMEOUT
                    && !self.signal.0.join("ready").is_file() =>
            {
                Some("host_setup_timeout")
            }
            Ok(None) => None,
        }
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
        // Let the bridge release its TURN allocation and router lease before
        // the job terminates an unresponsive child.
        if fs::write(self.signal.0.join("stop"), []).is_ok() {
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until {
                if self.child.try_wait().is_ok_and(|code| code.is_some()) {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(output) = self.output.take() {
            let _ = output.join();
        }
        self.trace.record("session_ended");
    }
}

struct Reply {
    session: String, // Empty for presence polls.
    result: io::Result<Option<OfferResponse>>,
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
    ui: &mpsc::Sender<Event>,
) -> io::Result<()> {
    let bridge = crate::bundle::wan_bridge(engine)?;
    let server = Arc::new(Coordinator::load()?);
    let id = Identity::from_pem(
        &fs::read(dir.join("flashlink-cert.pem"))?,
        &fs::read(dir.join("flashlink-key.pem"))?,
    )
    .map_err(io::Error::other)?;
    let clients = PairedClients(dir.join("flashlink-state.json"), ClientAuth::Paired);
    let (send, replies) = mpsc::channel::<Reply>();
    let mut sessions: HashMap<String, Session> = HashMap::new();
    let mut seen = HashMap::new();
    let mut allowed = BTreeSet::new();
    let mut advertised = false;
    let mut poll_had_clients = false;
    let mut polling = false;
    let mut polled_with_turn = false;
    let mut try_turn_after = Instant::now();
    let mut next_poll = Instant::now();
    let mut refresh = next_poll;
    let mut retry_delay = POLL;
    let mut failed = false;
    let mut last_status = None;
    let mut roster_readable = true;
    loop {
        let now = Instant::now();
        let refresh_status = now >= refresh;
        if refresh_status {
            let result = clients.enabled();
            roster_readable = result
                .as_ref()
                .err()
                .is_none_or(|e| e.kind() == io::ErrorKind::NotFound);
            let current: BTreeSet<_> = result
                .unwrap_or_default()
                .iter()
                .map(|cert| fingerprint(cert.as_ref()))
                .collect();
            if current != allowed {
                next_poll = now;
                retry_delay = POLL;
            }
            allowed = current;
            refresh = now + Duration::from_secs(1);
        }
        sessions.retain(|_, session| {
            let reason = if allowed.contains(&session.client) {
                session.end_reason()
            } else {
                Some("pairing_revoked")
            };
            if let Some(reason) = reason {
                session.trace.record(reason);
            }
            reason.is_none()
        });
        seen.retain(|_, until| *until > now);
        for event in replies.try_iter() {
            if !event.session.is_empty() {
                if let Some(session) = sessions.get_mut(&event.session) {
                    session.posting = false;
                    match event.result {
                        Ok(None) => {
                            session.answered = true;
                            session.trace.record("answer_post_acked");
                        }
                        Ok(Some(_)) => session
                            .trace
                            .record("answer_post_failed reason=unexpected_body"),
                        Err(e) => session.trace.record(&format!(
                            "answer_post_failed reason={}",
                            crate::wan_http::failure_category(&e)
                        )),
                    }
                    session.next_post = now + Duration::from_secs(2);
                }
                continue;
            }
            polling = false;
            let response = match event.result {
                Ok(value) => {
                    advertised = poll_had_clients;
                    failed = false;
                    retry_delay = POLL;
                    value
                }
                Err(e) => {
                    if polled_with_turn && crate::wan_http::legacy_poll_required(&e) {
                        // Older coordinators reject the new signed operation. Keep
                        // direct service online and notice a server upgrade later.
                        try_turn_after = now + Duration::from_secs(300);
                        next_poll = now;
                        continue;
                    }
                    if !failed {
                        note(dir, &format!("协调服务暂时不可用：{e}"));
                    }
                    failed = true;
                    next_poll = now + retry_delay;
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(45));
                    continue;
                }
            };
            let Some(response) = response else { continue };
            let (offer, _) = response.parts();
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
            let Some(trace) = Trace::new(dir, &offer.session) else {
                continue;
            };
            trace.record("offer_verified");
            match Session::start(
                dir,
                &bridge,
                base,
                &server,
                &controls,
                &response,
                trace.clone(),
            ) {
                Ok(session) => {
                    sessions.insert(offer.session.clone(), session);
                }
                Err(e) => {
                    trace.record("bridge_start_failed");
                    note(dir, &format!("创建跨网会话失败：{e}"));
                }
            }
        }
        if !polling && now >= next_poll && (!allowed.is_empty() || advertised) {
            let mut data = base.to_string();
            for peer in &allowed {
                data.push('\n');
                data.push_str(peer);
            }
            polled_with_turn = now >= try_turn_after;
            let op = if polled_with_turn {
                "poll-turn"
            } else {
                "poll"
            };
            let poll = id
                .sign(op, id.id(), "", "", &data)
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
                session.answer = Some(sdp);
                session.trace.record("answer_generated");
            } else if session.signal.0.join("ready").is_file() {
                // The peer can only open both channels after it has applied this answer.
                // Its proof also stops duplicate POSTs when the HTTP acknowledgement was lost.
                session.trace.record("answer_confirmed_by_peer");
                session.answered = true;
                continue;
            }
            if let Some(sdp) = &session.answer {
                // The room deduplicates by SDP. Re-sign retries so a lost response does
                // not make us submit a stale timestamp for the rest of the setup budget.
                let answer = id
                    .sign("answer", id.id(), &session.client, token, sdp)
                    .map_err(io::Error::other)?;
                session.trace.record("answer_post_started");
                exchange(&server, &send, answer)?;
                session.posting = true;
            }
        }
        if refresh_status {
            let registration = if !roster_readable {
                Registration::PairingDataUnavailable
            } else if allowed.is_empty() {
                Registration::NeedsPairing
            } else if failed {
                Registration::CoordinatorUnavailable
            } else if advertised {
                Registration::Registered
            } else {
                Registration::Registering
            };
            let mut status = Status::new(registration);
            for session in sessions.values() {
                let mapping = fs::read_to_string(session.signal.0.join("mapping-status")).ok();
                let ready = session.signal.0.join("ready").is_file();
                let relayed = ready
                    && fs::read_to_string(session.signal.0.join("route"))
                        .is_ok_and(|route| route.trim() == "relay");
                status.add_session(ready, relayed, mapping.as_deref());
            }
            if last_status != Some(status) {
                let _ = ui.send(Event::Wan(status));
                last_status = Some(status);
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

    #[test]
    fn mapping_and_session_readiness_are_independent() {
        let mut status = Status::new(Registration::CoordinatorUnavailable);
        status.add_session(true, true, Some("unavailable\n"));
        assert_eq!(status.connected, 1);
        assert_eq!(status.mapping, Mapping::Unavailable);
        status.add_session(false, false, None);
        assert_eq!(status.mapping, Mapping::Checking);
        status.add_session(false, false, Some("unneeded"));
        assert_eq!(status.mapping, Mapping::Unneeded);
        status.add_session(false, true, Some("mapped"));
        assert_eq!((status.connected, status.connecting), (1, 3));
        assert_eq!(status.relayed, 1);
        assert_eq!(status.mapping, Mapping::Mapped);
        assert_eq!(status.registration, Registration::CoordinatorUnavailable);
    }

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
