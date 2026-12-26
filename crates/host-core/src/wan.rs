//! Keep rendezvous off the engine thread. Only current LAN pairings (or an explicit temporary WAN
//! pairing code) can start a WAN bridge.
mod diagnostics;
mod direct;
#[cfg(feature = "native-ice")]
mod ice;
pub use diagnostics::native_event;

use crate::lan::{SessionControls, SessionListener};
use crate::wan_http::{Coordinator, OfferResponse, PairedCapabilities, WaitSocket};
use diagnostics::Trace;
use flashlink_wan_signaling::transport::{is_plain, Negotiation};
use flashlink_wan_signaling::{
    fingerprint, format_pair_code, unix_time, uses_personal_turn, valid_sdp, Envelope, Identity,
    Operation, CLOCK_SKEW_SECS, MAX_DATA, PAIR_CODE_ALPHABET, PAIR_CODE_LEN,
};
use flashlink_wan_tunnel::{parse_fingerprint, PairedSession};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use std::{fs, thread};

const MAX_SESSIONS: usize = 4;
const POLL: Duration = Duration::from_secs(9);
// One extra poll for a still-pending direct answer can catch a fresh
// signed ICE offer if UDP was blackholed. Keep the usual heartbeat.
const DIRECT_RECHECK: Duration = Duration::from_secs(4);
// The bridge has a 120s ICE/secure-channel budget once it applies the remote description.
// Keep a separate guard for a child that never responds.
const SETUP_TIMEOUT: Duration = Duration::from_secs(135);
// Matches the coordinator's grace for answering an already delivered offer.
const PAIR_FINISH_GRACE: Duration = Duration::from_secs(90);

/// Platform hook for spawning `wan_bridge` with OS-specific process lifecycle supervision
/// (e.g., Windows Job Object with CREATE_NO_WINDOW, or POSIX process-group cleanup).
pub trait BridgeSpawner: Send + 'static {
    fn spawn(&self, command: &mut Command) -> io::Result<(Child, Box<dyn Send>)>;
}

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
    pub fn new(registration: Registration) -> Self {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WanPairInfo {
    /// Empty while registering, on errors and once claimed. Only a confirmed
    /// unused code may be displayed or copied by the UI.
    pub code: String,
    pub expires_in_secs: u64,
    pub status: String,
}

impl WanPairInfo {
    fn status_only(status: impl Into<String>) -> Self {
        Self {
            code: String::new(),
            expires_in_secs: 0,
            status: status.into(),
        }
    }
}

enum WanCommand {
    OpenPairCode,
    ClosePairCode,
    Wake,
    Stop,
}

pub struct Host {
    commands: mpsc::Sender<WanCommand>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Host {
    pub fn start<S, F>(
        dir: &Path,
        bridge: io::Result<PathBuf>,
        base: u16,
        controls: SessionControls,
        spawner: S,
        on_status: F,
    ) -> Option<Self>
    where
        S: BridgeSpawner,
        F: Fn(Status) + Send + 'static,
    {
        Self::start_with_pairing(
            dir,
            bridge,
            base,
            String::new(),
            controls,
            spawner,
            on_status,
            |_| {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_pairing<S, F, P>(
        dir: &Path,
        bridge: io::Result<PathBuf>,
        base: u16,
        host_name: String,
        controls: SessionControls,
        spawner: S,
        on_status: F,
        on_pair: P,
    ) -> Option<Self>
    where
        S: BridgeSpawner,
        F: Fn(Status) + Send + 'static,
        P: Fn(Option<WanPairInfo>) + Send + 'static,
    {
        let dir = dir.to_owned();
        let (commands, recv) = mpsc::channel();
        let wake = commands.clone();
        let worker = thread::Builder::new()
            .name("FlashLink WAN".into())
            .spawn(move || {
                if let Err(e) = supervise(
                    &dir, bridge, base, &host_name, controls, spawner, recv, wake, &on_status,
                    &on_pair,
                ) {
                    note(
                        &dir,
                        &format!(
                            "无法开始跨网连接 ({})",
                            crate::wan_http::failure_category(&e)
                        ),
                    );
                    on_status(Status::new(Registration::ComponentUnavailable));
                }
            })
            .ok()?;
        Some(Self {
            commands,
            worker: Some(worker),
        })
    }

    pub fn open_pair_code(&self) -> bool {
        self.commands.send(WanCommand::OpenPairCode).is_ok()
    }

    pub fn close_pair_code(&self) {
        let _ = self.commands.send(WanCommand::ClosePairCode);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.commands.send(WanCommand::Stop);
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum BridgePurpose {
    Paired,
    Pair(u64),
    Restore(u64),
}

impl BridgePurpose {
    fn for_code(seq: u64, already_paired: bool) -> Self {
        if already_paired {
            Self::Restore(seq)
        } else {
            Self::Pair(seq)
        }
    }

    fn completes_code(self, seq: u64, ready: bool) -> bool {
        self == Self::Pair(seq) || (self == Self::Restore(seq) && ready)
    }

    // Both code flows use pair-offer/pair-answer, even when restoring a known client.
    fn negotiate(self, sdp: &str) -> Result<Option<Negotiation>, &'static str> {
        match self {
            Self::Paired => Negotiation::from_offer(sdp).map(Some),
            Self::Pair(_) | Self::Restore(_) if is_plain(sdp) => Ok(None),
            _ => Err("unexpected pairing transport"),
        }
    }
}

struct Session {
    trace: Trace,
    client: String,
    purpose: BridgePurpose,
    drain_until: Option<Instant>,
    listener: SessionListener,
    backend: Backend,
    answered: bool,
    posting: bool,
    next_post: Instant,
    answer: Option<String>,
}

enum Backend {
    Native(NativeBridge),
    Quic(Box<direct::Bridge>),
}

struct NativeBridge {
    output: Option<thread::JoinHandle<()>>,
    negotiation: Option<Negotiation>,
    path_reported: bool,
    signal: SignalDir,
    child: Child,
    _guard: Box<dyn Send>,
    started: Instant,
}

fn keep_session(
    purpose: BridgePurpose,
    authorized: bool,
    active_seq: Option<u64>,
    drain_until: Option<Instant>,
    now: Instant,
) -> bool {
    match purpose {
        BridgePurpose::Paired => authorized,
        BridgePurpose::Restore(seq) => authorized && active_seq == Some(seq),
        BridgePurpose::Pair(seq) => match drain_until {
            Some(until) => authorized && now < until,
            None => active_seq == Some(seq),
        },
    }
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    fn start(
        dir: &Path,
        exe: &Path,
        base: u16,
        server: &Coordinator,
        controls: &SessionControls,
        spawner: &dyn BridgeSpawner,
        client_id: &str,
        remote_sdp: &str,
        purpose: BridgePurpose,
        trace: Trace,
    ) -> io::Result<Self> {
        // Both call sites have verified the signed offer and checked the ICE candidates.
        // Reject invalid or incompatible capabilities before opening any listener.
        let negotiation = purpose.negotiate(remote_sdp).map_err(|e| {
            trace.record("offer_transport_rejected");
            io::Error::other(e)
        })?;
        let listener = if matches!(purpose, BridgePurpose::Pair(_)) {
            controls.listen_for_pairing()?
        } else {
            controls.listen(parse_fingerprint(client_id)?)?
        };
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
        let path = dir.join(format!("wan-{:032x}", u128::from_ne_bytes(nonce)));
        fs::create_dir(&path)?;
        let signal = SignalDir(path);
        fs::write(signal.0.join("remote.sdp"), remote_sdp)?;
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
        if matches!(purpose, BridgePurpose::Pair(_)) {
            command.args(["--allow-pair", "1"]);
        }
        if let Some(alt) = &server.stun_alternate {
            command.arg("--stun-alternate").arg(alt);
        }
        command
            .current_dir(&signal.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (mut child, guard) = spawner.spawn(&mut command)?;
        let stdout = child.stdout.take().expect("piped bridge stdout");
        let diagnostics = trace.clone();
        let output = thread::Builder::new()
            .name("FlashLink WAN diagnostics".into())
            .spawn(move || diagnostics.read_native(stdout))?;
        let started = Instant::now();
        Ok(Self {
            trace,
            client: client_id.to_owned(),
            purpose,
            drain_until: None,
            listener,
            backend: Backend::Native(NativeBridge {
                output: Some(output),
                negotiation,
                path_reported: false,
                signal,
                child,
                _guard: guard,
                started,
            }),
            answered: false,
            posting: false,
            next_post: started,
            answer: None,
        })
    }

    fn ready(&self) -> bool {
        match &self.backend {
            Backend::Native(bridge) => bridge.signal.0.join("ready").is_file(),
            Backend::Quic(bridge) => bridge.ready(),
        }
    }

    fn update(&mut self) -> Option<&'static str> {
        match &mut self.backend {
            Backend::Native(bridge) => {
                bridge.report_path(&self.trace);
                bridge.end_reason()
            }
            Backend::Quic(bridge) => bridge.update(&self.trace),
        }
    }

    fn add_status(&self, status: &mut Status) {
        let ready = self.ready();
        match &self.backend {
            Backend::Native(bridge) => {
                let mapping = fs::read_to_string(bridge.signal.0.join("mapping-status")).ok();
                let relayed = ready
                    && fs::read_to_string(bridge.signal.0.join("route"))
                        .is_ok_and(|route| route.trim() == "relay");
                status.add_session(ready, relayed, mapping.as_deref());
            }
            Backend::Quic(bridge) => bridge.add_status(status, ready),
        }
    }
}

impl NativeBridge {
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
        match &self.negotiation {
            Some(selection) => selection.answer(&sdp).map_err(io::Error::other),
            None => Ok(sdp),
        }
    }

    fn report_path(&mut self, trace: &Trace) {
        let Some(selection) = &self.negotiation else {
            return;
        };
        if self.path_reported || !self.signal.0.join("ready").is_file() {
            return;
        }
        // Native publishes the nominated route before ready. TURN configuration
        // or relay candidates alone do not tell us which path won.
        if let Ok(route) = fs::read_to_string(self.signal.0.join("route")) {
            if let Some(event) = diagnostics::transport_event(&route, selection) {
                trace.record(&event);
                self.path_reported = true;
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        match &mut self.backend {
            Backend::Native(bridge) => bridge.stop(),
            Backend::Quic(bridge) => bridge.stop(&self.trace),
        }
        self.trace.record("session_ended");
    }
}

impl NativeBridge {
    fn stop(&mut self) {
        // Let the bridge release its TURN allocation and router lease before
        // the guard terminates an unresponsive child.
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
    }
}

enum Event {
    Discovered(PairedCapabilities),
    Reply(Reply),
}

// A network completion must wake the same receiver as UI commands. Keep the
// existing reply drain after roster refresh so a wake never grants permission.
#[derive(Clone)]
struct SignalOutput {
    replies: mpsc::Sender<Event>,
    wake: mpsc::Sender<WanCommand>,
}

impl SignalOutput {
    fn send(&self, event: Event) {
        if self.replies.send(event).is_ok() {
            let _ = self.wake.send(WanCommand::Wake);
        }
    }
}

/// None requests one asynchronous capability check before signing anything.
/// Reevaluate readiness after discovery, as the socket or roster can change.
fn presence(
    turn: bool,
    direct_ready: bool,
    ice: bool,
    discovered: Option<PairedCapabilities>,
    bridge: bool,
) -> Option<Operation> {
    if ice && discovered?.ice {
        // The relay registration also advertises direct ICE and client TURN.
        // It needs all three capabilities and the local ICE endpoint.
        if turn && discovered?.relay {
            if !bridge && discovered?.quic_only {
                return Some(Operation::PollQuicOnly);
            }
            // Pre-extension coordinators can still serve authenticated ICE.
            // The host independently rejects SDP when no bridge is installed.
            return Some(Operation::PollTurnQuicRelay);
        }
        return Some(Operation::ice_presence(turn && bridge));
    }
    let supported = direct_ready && discovered?.direct;
    Some(Operation::presence(turn, supported))
}

// Keep v2 advertised while the first client retrieves its signed answer, but
// don't consume a second direct nonce until its own socket is reserved.
// The coordinator redelivers unanswered offers. Nothing is queued locally:
// every delivery still needs a fresh roster, signature and expiration check.
fn can_take_offer(
    seen: &HashMap<String, Instant>,
    session: &str,
    data: &str,
    reserved: bool,
) -> bool {
    seen.len() < 256 && !seen.contains_key(session) && (data != PairedSession::OFFER || reserved)
}

struct Reply {
    source: Source,
    op: Option<Operation>, // None if capability discovery failed before the POST.
    session: String,       // Empty for presence/pair polls.
    pair_seq: Option<u64>, // Identifies which ActivePair instance a pair-open poll belonged to.
    result: io::Result<Option<Box<OfferResponse>>>,
}

enum Source {
    Exchange,
    /// A successful presence on a server supporting a follow-up wait.
    Registered(u64),
    /// The original registration operation determines which offers may run.
    Waited(Arc<WaitSocket>),
}

/// One optional reader per supervisor. Its lifetime is independent of the
/// registration heartbeat, direct UDP reservation and temporary pairing code.
struct OfferWait(Arc<WaitSocket>);

impl Drop for OfferWait {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl OfferWait {
    fn take_current(active: &mut Option<Self>, reader: &Arc<WaitSocket>) -> bool {
        active.take_if(|w| Arc::ptr_eq(&w.0, reader)).is_some()
    }

    fn start(
        server: &Arc<Coordinator>,
        output: &SignalOutput,
        id: &Identity,
        registration: Operation,
        signed_at: u64,
    ) -> io::Result<Self> {
        let request = id
            .sign(
                Operation::WaitOffer.as_str(),
                id.id(),
                "",
                "",
                &signed_at.to_string(),
            )
            .map_err(io::Error::other)?;
        let socket = Arc::new(WaitSocket::default());
        let (server, output, reader) = (server.clone(), output.clone(), socket.clone());
        thread::Builder::new()
            .name("FlashLink offer wait".into())
            .spawn(move || {
                let result = server
                    .host_exchange(&request, Some(&reader))
                    .map(|(response, _)| response.map(Box::new));
                reader.cancel();
                output.send(Event::Reply(Reply {
                    source: Source::Waited(reader),
                    op: Some(registration),
                    session: String::new(),
                    pair_seq: None,
                    result,
                }));
            })?;
        Ok(Self(socket))
    }
}

struct ActivePair {
    seq: u64,
    code: String,
    expires: Instant,
    next_poll: Instant,
    polling: bool,
    state: PairState,
    last_reported: Option<WanPairInfo>,
}

enum PairState {
    Registering,
    Available,
    Retry(String),
    Claimed { client: String },
    Failed(String),
}

impl ActivePair {
    fn new(seq: u64, code: String, now: Instant) -> Self {
        Self {
            seq,
            code,
            expires: now + Duration::from_secs(120),
            next_poll: now,
            polling: false,
            state: PairState::Registering,
            last_reported: None,
        }
    }

    fn should_poll(&self, now: Instant) -> bool {
        !self.polling
            && now >= self.next_poll
            && now < self.expires
            && !matches!(self.state, PairState::Claimed { .. } | PairState::Failed(_))
    }

    fn claim(&mut self, client: String) {
        // The verified offer has consumed this code. Stop polling and hide it,
        // but retain the cancellable slot until the original handshake finishes.
        self.state = PairState::Claimed { client };
        self.expires += PAIR_FINISH_GRACE;
    }

    fn info(&self, now: Instant) -> WanPairInfo {
        match &self.state {
            PairState::Registering => WanPairInfo::status_only("正在生成跨网配对码…"),
            PairState::Available if now < self.expires => WanPairInfo {
                code: format_pair_code(&self.code),
                expires_in_secs: self.expires.duration_since(now).as_secs().max(1),
                status: "等待控制端输入配对码…".into(),
            },
            PairState::Available => WanPairInfo::status_only("配对码已过期。"),
            PairState::Claimed { .. } => {
                WanPairInfo::status_only("正在建立连接，请准备核对两端的确认码…")
            }
            PairState::Retry(message) | PairState::Failed(message) => {
                WanPairInfo::status_only(message)
            }
        }
    }
}

enum PairOpenErrorOutcome {
    Ignored,
    ClearActive,
    RetryWithStatus(String),
}

fn classify_pair_open_error(
    active: Option<&ActivePair>,
    reply_seq: Option<u64>,
    status: Option<u16>,
) -> PairOpenErrorOutcome {
    if active.is_none_or(|pair| Some(pair.seq) != reply_seq) {
        return PairOpenErrorOutcome::Ignored;
    }
    match status {
        Some(400 | 401) => PairOpenErrorOutcome::RetryWithStatus(
            "配对码注册被拒绝，请检查本机时间，并确认信令服务器支持跨网配对码。".into(),
        ),
        Some(429) => PairOpenErrorOutcome::RetryWithStatus("信令请求过于频繁，正在重试…".into()),
        Some(410) => PairOpenErrorOutcome::ClearActive,
        _ => PairOpenErrorOutcome::RetryWithStatus("暂时无法联系信令服务器，正在重试…".into()),
    }
}

fn generate_pair_code() -> io::Result<String> {
    let mut random = [0u8; PAIR_CODE_LEN];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(random
        .iter()
        .map(|b| PAIR_CODE_ALPHABET[(*b as usize) % PAIR_CODE_ALPHABET.len()] as char)
        .collect())
}

fn exchange(
    server: &Arc<Coordinator>,
    output: &SignalOutput,
    request: Envelope,
    pair_seq: Option<u64>,
) -> io::Result<()> {
    let (server, output) = (server.clone(), output.clone());
    thread::Builder::new()
        .name("FlashLink rendezvous".into())
        .spawn(move || {
            let mut source = Source::Exchange;
            let result = server
                .host_exchange(&request, None)
                .map(|(response, can_wait)| {
                    if can_wait {
                        source = Source::Registered(request.time);
                    }
                    response.map(Box::new)
                });
            output.send(Event::Reply(Reply {
                source,
                op: request.operation(),
                session: request.session,
                pair_seq,
                result,
            }));
        })?;
    Ok(())
}

// The GET cannot stall revocation or sign a stale roster after host shutdown.
// Only the supervisor holds the identity and decides which poll to submit.
fn discover(server: &Arc<Coordinator>, output: &SignalOutput) -> io::Result<()> {
    let (server, output) = (server.clone(), output.clone());
    thread::Builder::new()
        .name("FlashLink WAN capabilities".into())
        .spawn(move || {
            let event = match server.paired_capabilities() {
                Ok(supported) => Event::Discovered(supported),
                Err(error) => Event::Reply(Reply {
                    source: Source::Exchange,
                    op: None,
                    session: String::new(),
                    pair_seq: None,
                    result: Err(error),
                }),
            };
            output.send(event);
        })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn supervise<S: BridgeSpawner, F: Fn(Status), P: Fn(Option<WanPairInfo>)>(
    dir: &Path,
    bridge: io::Result<PathBuf>,
    base: u16,
    host_name: &str,
    controls: SessionControls,
    spawner: S,
    commands: mpsc::Receiver<WanCommand>,
    wake: mpsc::Sender<WanCommand>,
    on_status: &F,
    on_pair: &P,
) -> io::Result<()> {
    let server = Arc::new(Coordinator::load(dir)?);
    #[cfg(feature = "native-ice")]
    let ice;
    let (id, direct) = {
        let cert = fs::read(dir.join("flashlink-cert.pem"))?;
        let key = fs::read(dir.join("flashlink-key.pem"))?;
        let id = Identity::from_pem(&cert, &key).map_err(io::Error::other)?;
        let direct = direct::Endpoint::configured(dir, base, &cert, &key);
        #[cfg(feature = "native-ice")]
        {
            ice = ice::Endpoint::configured(
                dir,
                base,
                &cert,
                &key,
                &server.stun,
                server.stun_alternate.as_deref(),
            );
        }
        (id, direct)
    };
    let mut reserved = None;
    #[cfg(feature = "native-ice")]
    let ice_enabled = ice.is_some() && direct.is_none();
    #[cfg(not(feature = "native-ice"))]
    let ice_enabled = false;
    let bridge = match bridge {
        Ok(exe) => Some(exe),
        Err(_) if ice_enabled || direct.is_some() => {
            note(dir, "兼容桥不可用，仅接受已配对的 QUIC 连接。");
            None
        }
        Err(e) => return Err(e),
    };
    let clients = controls.paired_clients();
    let (send, replies) = mpsc::channel::<Event>();
    let send = SignalOutput {
        replies: send,
        wake,
    };
    let mut sessions: HashMap<String, Session> = HashMap::new();
    let mut seen = HashMap::new();
    let mut allowed = BTreeSet::new();
    let mut advertised = false;
    let mut poll_had_clients = false;
    let mut transport_available = true;
    let mut polling = false;
    let mut waiting: Option<OfferWait> = None;
    let mut try_turn_after = Instant::now();
    let mut next_poll = Instant::now();
    let mut direct_recheck = None;
    let mut refresh = next_poll;
    let mut retry_delay = POLL;
    let mut failed = false;
    let mut last_status = None;
    let mut roster_readable = true;
    let mut active_pair: Option<ActivePair> = None;
    let mut next_pair_seq: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| u64::from(d.subsec_nanos()) + 1);
    let clean_host_name = crate::lan::display_name(host_name);
    let clean_host_name = if clean_host_name.is_empty() {
        "FlashLink PC".to_owned()
    } else {
        clean_host_name
    };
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
                waiting = None;
                // Revoke before waiting for unrelated native children to exit.
                for session in sessions.values() {
                    if !current.contains(&session.client) {
                        if let Backend::Quic(bridge) = &session.backend {
                            bridge.revoke();
                        }
                    }
                }
                next_poll = now;
                retry_delay = POLL;
            }
            allowed = current;
            if allowed.is_empty() {
                reserved = None;
            }
            refresh = now + Duration::from_secs(1);
        }
        // Close active pairing slot once its claimed client becomes formally paired.
        if let Some(pair) = active_pair.as_ref() {
            if matches!(&pair.state, PairState::Claimed { client } if allowed.contains(client))
                && sessions
                    .values()
                    .any(|s| s.purpose.completes_code(pair.seq, s.ready()))
            {
                if let Ok(close) = id.sign("pair-close", id.id(), "", "", &pair.code) {
                    let _ = exchange(&server, &send, close, None);
                }
                // Allow the in-flight Step 4 HTTP response to reach the client before
                // disposing of this bridge. Streaming uses a new authenticated session.
                for session in sessions.values_mut() {
                    match session.purpose {
                        BridgePurpose::Pair(seq) if seq == pair.seq => {
                            session.drain_until = Some(now + Duration::from_secs(3));
                        }
                        BridgePurpose::Restore(seq) if seq == pair.seq => {
                            session.purpose = BridgePurpose::Paired;
                        }
                        _ => {}
                    }
                }
                active_pair = None;
                on_pair(None);
            }
        }
        if let Some(pair) = active_pair.as_ref() {
            if now >= pair.expires {
                if let Ok(close) = id.sign("pair-close", id.id(), "", "", &pair.code) {
                    let _ = exchange(&server, &send, close, None);
                }
                active_pair = None;
                on_pair(None);
            }
        }
        sessions.retain(|_, session| {
            let active_seq = active_pair.as_ref().map(|p| p.seq);
            let authorized = allowed.contains(&session.client);
            let keep = keep_session(
                session.purpose,
                authorized,
                active_seq,
                session.drain_until,
                now,
            );
            let reason = if keep {
                session.update()
            } else {
                Some("pairing_revoked")
            };
            if let Some(reason) = reason {
                if direct.is_some() && matches!(session.backend, Backend::Quic(_)) {
                    // This room occupied the only configured UDP endpoint.
                    // Re-register as soon as its socket has been released.
                    next_poll = now;
                }
                session.trace.record(reason);
                if let Some(pair) = active_pair.as_mut().filter(|pair| {
                    matches!(
                        session.purpose,
                        BridgePurpose::Pair(seq) | BridgePurpose::Restore(seq) if seq == pair.seq
                    )
                }) {
                    if session.ready() {
                        // The client normally closes this bridge after committing
                        // pairing, possibly before the next roster refresh.
                        pair.expires = now;
                    } else {
                        pair.state = PairState::Failed(
                            "本次配对未完成，配对码已使用。请取消后重新生成。".into(),
                        );
                    }
                }
            }
            reason.is_none()
        });
        seen.retain(|_, until| *until > now);
        let mut discovered = None;
        for event in replies.try_iter() {
            let event = match event {
                Event::Discovered(supported) => {
                    polling = false;
                    discovered = Some(supported);
                    continue;
                }
                Event::Reply(reply) => reply,
            };
            if !event.session.is_empty() {
                if let Some(session) = sessions.get_mut(&event.session) {
                    session.posting = false;
                    match event.result {
                        Ok(None) => {
                            session.answered = true;
                            session.trace.record("answer_post_acked");
                            if !failed
                                && direct.is_some()
                                && matches!(session.backend, Backend::Quic(_))
                                && !session.ready()
                            {
                                direct_recheck =
                                    Some((now + DIRECT_RECHECK, event.session.clone()));
                            }
                        }
                        Ok(Some(_)) => session
                            .trace
                            .record("answer_post_failed reason=unexpected_body"),
                        Err(e) => {
                            session.trace.record(&format!(
                                "answer_post_failed reason={}",
                                crate::wan_http::failure_category(&e)
                            ));
                            // Never retry a rejected selection, identity or revoked room.
                            if event.op == Some(Operation::Answer)
                                && matches!(
                                    crate::wan_http::http_status(&e),
                                    Some(400 | 401 | 403 | 404 | 409)
                                )
                            {
                                sessions.remove(&event.session);
                                continue;
                            }
                        }
                    }
                    session.next_post = now + Duration::from_secs(2);
                }
                continue;
            }
            if event.op == Some(Operation::PairClose) {
                continue;
            }
            if event.op == Some(Operation::PairOpen) {
                let Some(bridge) = &bridge else { continue };
                let matches_active = active_pair
                    .as_ref()
                    .is_some_and(|pair| Some(pair.seq) == event.pair_seq);
                if !matches_active {
                    continue;
                }
                if let Some(pair) = active_pair.as_mut() {
                    pair.polling = false;
                    match event.result {
                        Ok(None) => pair.state = PairState::Available,
                        Ok(Some(response)) => {
                            // An offer consumes this one-time code even if the
                            // local bridge cannot start or ICE subsequently fails.
                            pair.state = PairState::Failed(
                                "无法处理跨网配对请求，请取消并重新生成配对码。".into(),
                            );
                            let offer = response.offer();
                            if sessions.len() < MAX_SESSIONS
                                && seen.len() < 256
                                && !seen.contains_key(&offer.session)
                                && offer.op == "pair-offer"
                                && offer.host == id.id()
                                && offer.verify(unix_time()).is_ok()
                            {
                                if let Some((raw_code, sdp)) = offer.data.split_once('\n') {
                                    if raw_code == pair.code
                                        && valid_sdp(sdp.as_bytes(), uses_personal_turn(sdp))
                                    {
                                        seen.insert(
                                            offer.session.clone(),
                                            now + Duration::from_secs(2 * CLOCK_SKEW_SECS + 1),
                                        );
                                        if let Some(trace) = Trace::new(dir, &offer.session) {
                                            trace.record("pair_offer_verified");
                                            match Session::start(
                                                dir,
                                                bridge,
                                                base,
                                                &server,
                                                &controls,
                                                &spawner,
                                                &offer.client,
                                                sdp,
                                                BridgePurpose::for_code(
                                                    pair.seq,
                                                    allowed.contains(&offer.client),
                                                ),
                                                trace.clone(),
                                            ) {
                                                Ok(session) => {
                                                    pair.claim(offer.client.clone());
                                                    sessions.insert(offer.session.clone(), session);
                                                }
                                                Err(e) => {
                                                    trace.record("bridge_start_failed");
                                                    note(
                                                        dir,
                                                        &format!("创建跨网配对会话失败：{e}"),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => match classify_pair_open_error(
                            Some(pair),
                            event.pair_seq,
                            crate::wan_http::http_status(&e),
                        ) {
                            PairOpenErrorOutcome::Ignored => {}
                            PairOpenErrorOutcome::ClearActive => {
                                active_pair = None;
                                on_pair(None);
                                continue;
                            }
                            PairOpenErrorOutcome::RetryWithStatus(msg) => {
                                pair.state = PairState::Retry(msg);
                                pair.next_poll = now + Duration::from_secs(4);
                            }
                        },
                    }
                }
                continue;
            }
            let via_wait = matches!(event.source, Source::Waited(_));
            if let Source::Waited(reader) = &event.source {
                // A late result for a retired registration must not touch
                // polling state, including a new reservation for the same pin.
                if !OfferWait::take_current(&mut waiting, reader) {
                    continue;
                }
            } else {
                polling = false;
                direct_recheck = None;
                if !event.op.is_some_and(Operation::supports_transport_v2) || event.result.is_err()
                {
                    reserved = None;
                }
            }
            let response = match event.result {
                // A missed wakeup is harmless. Never retry it in a loop or
                // infer a different transport from a wait's HTTP status.
                Ok(value) if via_wait => value,
                Err(_) if via_wait => continue,
                Ok(value) => {
                    advertised = poll_had_clients;
                    failed = false;
                    retry_delay = POLL;
                    if let (Source::Registered(stamp), Some(op)) = (event.source, event.op) {
                        if advertised && !allowed.is_empty() && now < next_poll {
                            waiting = OfferWait::start(&server, &send, &id, op, stamp).ok();
                        }
                    }
                    value
                }
                Err(e) => {
                    if event.op == Some(Operation::PollTurn)
                        && crate::wan_http::legacy_poll_required(&e)
                    {
                        // Older coordinators reject the new signed operation. Keep
                        // direct service online and notice a server upgrade later.
                        try_turn_after = now + Duration::from_secs(300);
                        next_poll = now;
                        continue;
                    }
                    if crate::wan_http::http_status(&e) == Some(409) {
                        // Roster changed within the same Unix second as our prior poll;
                        // retry right after the second boundary instead of backing off 9s.
                        next_poll = now + Duration::from_millis(1100);
                        continue;
                    }
                    if !failed {
                        note(
                            dir,
                            &format!(
                                "信令服务暂不可用 ({})",
                                crate::wan_http::failure_category(&e)
                            ),
                        );
                    }
                    failed = true;
                    next_poll = now + retry_delay;
                    retry_delay = (retry_delay * 2).min(Duration::from_secs(45));
                    continue;
                }
            };
            let Some(response) = response else { continue };
            let offer = response.offer();
            if sessions.len() == MAX_SESSIONS
                || !can_take_offer(&seen, &offer.session, &offer.data, reserved.is_some())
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
            if via_wait {
                trace.record("offer_received_by_wait");
                // A second paired session (e.g. starting playback after the
                // app list) should not have to wait a full idle heartbeat.
                // Leave the single fixed UDP slot on its own recheck timer.
                if direct.is_none() {
                    next_poll = next_poll.min(now + Duration::from_secs(1));
                }
            }
            if offer.data == PairedSession::OFFER {
                // A direct room never enters the SDP path, including on setup failure.
                let (Some(endpoint), Some(socket)) = (&direct, reserved.take()) else {
                    trace.record("direct_unavailable");
                    continue;
                };
                match endpoint.start(socket, &id, offer, &controls, trace.clone()) {
                    Ok((session, answer)) => {
                        trace.record("answer_post_started");
                        exchange(&server, &send, answer, None)?;
                        sessions.insert(offer.session.clone(), session);
                    }
                    Err(error) => trace.record(&format!("direct_start_failed reason={error:?}")),
                }
                continue;
            }
            #[cfg(feature = "native-ice")]
            if let Some(mode) = ice::Mode::parse(&offer.data) {
                if let Some(endpoint) = ice
                    .as_ref()
                    .filter(|_| ice_enabled && event.op.is_some_and(|op| mode.supported_by(op)))
                {
                    match endpoint.start(offer, mode, &controls, trace.clone(), send.wake.clone()) {
                        Ok(session) => {
                            sessions.insert(offer.session.clone(), session);
                        }
                        Err(error) => trace.record(&format!("ice_start_failed reason={error:?}")),
                    }
                }
                continue;
            }
            let Some(bridge) = &bridge else {
                trace.record("bridge_unavailable");
                continue;
            };
            if !valid_sdp(offer.data.as_bytes(), uses_personal_turn(&offer.data)) {
                trace.record("offer_candidates_rejected");
                continue;
            }
            match Session::start(
                dir,
                bridge,
                base,
                &server,
                &controls,
                &spawner,
                &offer.client,
                &offer.data,
                BridgePurpose::Paired,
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
        if let Some(pair) = active_pair.as_mut() {
            if pair.should_poll(now) {
                let data = format!(
                    "{base}\n{}\n{clean_host_name}\nturn\n{}",
                    pair.code, pair.seq
                );
                let sent = id
                    .sign("pair-open", id.id(), "", "", &data)
                    .map_err(io::Error::other)
                    .and_then(|req| exchange(&server, &send, req, Some(pair.seq)));
                if sent.is_ok() {
                    pair.polling = true;
                    pair.next_poll = now + Duration::from_secs(2);
                } else {
                    pair.state = PairState::Retry("暂时无法发送配对码注册请求，正在重试…".into());
                    pair.next_poll = now + Duration::from_secs(4);
                }
            }
            let info = pair.info(now);
            if pair.last_reported.as_ref() != Some(&info) {
                on_pair(Some(info.clone()));
                pair.last_reported = Some(info);
            }
        }
        let recheck = direct_recheck.as_ref().is_some_and(|(at, token)| {
            now >= *at && sessions.get(token).is_some_and(|s| !s.ready())
        });
        if !polling && (now >= next_poll || recheck) && (!allowed.is_empty() || advertised) {
            waiting = None;
            // Withdrawing v2 also retires the room at the coordinator. Let any
            // in-flight answer POST finish first, including a retry that raced
            // READY after a lost HTTP acknowledgement.
            let direct_ready = if direct.is_none() {
                false
            } else if let Some(active) = sessions
                .values()
                .find(|s| matches!(s.backend, Backend::Quic(_)))
            {
                active.posting || !active.ready()
            } else {
                if !allowed.is_empty() && reserved.is_none() {
                    reserved = direct.as_ref().and_then(|endpoint| endpoint.reserve(dir));
                }
                reserved.is_some()
            };
            let use_ice = ice_enabled && !allowed.is_empty();
            let turn = now >= try_turn_after;
            let operation = presence(turn, direct_ready, use_ice, discovered, bridge.is_some());
            if let Some(op) = operation {
                let mut data = base.to_string();
                // A coordinator without a common carrier must not publish a
                // usable host. An empty signed roster also retires stale rooms.
                transport_available =
                    bridge.is_some() || op.supports_quic_ice() || op.supports_transport_v2();
                if transport_available {
                    for peer in &allowed {
                        data.push('\n');
                        data.push_str(peer);
                    }
                }
                if !op.supports_transport_v2() {
                    reserved = None;
                }
                let poll = id
                    .sign(op.as_str(), id.id(), "", "", &data)
                    .map_err(io::Error::other)?;
                exchange(&server, &send, poll, None)?;
                poll_had_clients = transport_available && !allowed.is_empty();
                // A slower ICE gather may miss the early check. Keep the
                // ordinary poll unless that would reuse the same timestamp.
                if now + Duration::from_secs(1) >= next_poll {
                    next_poll = now + POLL;
                }
            } else {
                discover(&server, &send)?;
            }
            polling = true;
        }
        for (token, session) in &mut sessions {
            if session.drain_until.is_none() {
                session.listener.accept();
            }
            if session.answered || session.posting || now < session.next_post {
                continue;
            }
            if session.answer.is_none() {
                let data = match &mut session.backend {
                    Backend::Native(bridge) => bridge.read_answer().ok(),
                    Backend::Quic(bridge) => bridge.take_answer(),
                };
                let Some(sdp) = data else {
                    continue;
                };
                session.answer = Some(sdp);
                session.trace.record("answer_generated");
            } else if session.ready() {
                // The peer can only finish admission after it has applied this answer.
                // Its proof also stops duplicate POSTs when the HTTP acknowledgement was lost.
                session.trace.record("answer_confirmed_by_peer");
                session.answered = true;
                continue;
            }
            if let Some(data) = &session.answer {
                // The room deduplicates by payload. Re-sign retries so a lost response does
                // not make us submit a stale timestamp for the rest of the setup budget.
                let answer_op = if session.purpose != BridgePurpose::Paired {
                    "pair-answer"
                } else {
                    "answer"
                };
                let answer = id
                    .sign(answer_op, id.id(), &session.client, token, data)
                    .map_err(io::Error::other)?;
                if let Backend::Quic(bridge) = &mut session.backend {
                    bridge.signed(&answer);
                }
                session.trace.record("answer_post_started");
                exchange(&server, &send, answer, None)?;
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
            } else if !transport_available {
                Registration::ComponentUnavailable
            } else if advertised {
                Registration::Registered
            } else {
                Registration::Registering
            };
            let mut status = Status::new(registration);
            for session in sessions.values() {
                session.add_status(&mut status);
            }
            if last_status != Some(status) {
                on_status(status);
                last_status = Some(status);
            }
        }
        match commands.recv_timeout(Duration::from_millis(
            if sessions.is_empty() && active_pair.is_none() {
                250
            } else {
                50
            },
        )) {
            Ok(WanCommand::OpenPairCode) => {
                if bridge.is_none() {
                    on_pair(Some(WanPairInfo::status_only(
                        "跨网配对需要兼容桥。请先在局域网配对，或使用完整版本。",
                    )));
                    continue;
                }
                if let Some(old) = active_pair.take() {
                    if let Ok(close) = id.sign("pair-close", id.id(), "", "", &old.code) {
                        let _ = exchange(&server, &send, close, None);
                    }
                }
                if let Ok(code) = generate_pair_code() {
                    let seq = next_pair_seq;
                    next_pair_seq = next_pair_seq.wrapping_add(1).max(1);
                    active_pair = Some(ActivePair::new(seq, code, Instant::now()));
                } else {
                    on_pair(Some(WanPairInfo::status_only(
                        "生成配对码失败，请取消后重试。",
                    )));
                }
            }
            Ok(WanCommand::ClosePairCode) => {
                if let Some(old) = active_pair.take() {
                    if let Ok(close) = id.sign("pair-close", id.id(), "", "", &old.code) {
                        let _ = exchange(&server, &send, close, None);
                    }
                }
                on_pair(None);
            }
            Ok(WanCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                for session in sessions.values() {
                    if let Backend::Quic(bridge) = &session.backend {
                        bridge.cancel();
                    }
                }
                if let Some(old) = active_pair.take() {
                    if let Ok(close) = id.sign("pair-close", id.id(), "", "", &old.code) {
                        let _ = exchange(&server, &send, close, None);
                    }
                }
                on_pair(None);
                return Ok(());
            }
            Ok(WanCommand::Wake) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_completion_wakes_command_receiver_only_after_publication() {
        let (wake, commands) = mpsc::channel();
        let (replies, incoming) = mpsc::channel();
        let output = SignalOutput { wake, replies };
        output.send(Event::Discovered(PairedCapabilities::default()));
        assert!(matches!(commands.try_recv(), Ok(WanCommand::Wake)));
        assert!(matches!(incoming.try_recv(), Ok(Event::Discovered(_))));
        drop(incoming);
        output.send(Event::Discovered(PairedCapabilities::default()));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn late_wait_result_cannot_disarm_a_replacement_or_run_twice() {
        let old = Arc::new(WaitSocket::default());
        let current = Arc::new(WaitSocket::default());
        let mut waiting = Some(OfferWait(old.clone()));
        drop(waiting.take());
        assert!(!OfferWait::take_current(&mut waiting, &old));
        waiting = Some(OfferWait(current.clone()));
        assert!(!OfferWait::take_current(&mut waiting, &old));
        assert!(OfferWait::take_current(&mut waiting, &current));
        assert!(!OfferWait::take_current(&mut waiting, &current));
    }

    #[test]
    fn busy_direct_slot_defers_only_new_direct_offers_without_consuming_their_nonce() {
        let first = "a".repeat(32);
        let next = "b".repeat(32);
        let mut seen = HashMap::from([(first.clone(), Instant::now())]);
        let direct = PairedSession::OFFER;
        let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
        assert!(!can_take_offer(&seen, &next, direct, false));
        assert!(can_take_offer(&seen, &"c".repeat(32), sdp, false));
        assert!(!can_take_offer(&seen, &first, direct, true));
        assert!(can_take_offer(&seen, &next, direct, true));
        seen.insert(next.clone(), Instant::now());
        assert!(!can_take_offer(&seen, &next, direct, true));
        assert!(!can_take_offer(&seen, &next, sdp, false));
    }

    #[test]
    fn a_single_presence_preserves_turn_and_requires_both_direct_capabilities() {
        let legacy_service = Some(PairedCapabilities::default());
        let direct_service = Some(PairedCapabilities {
            direct: true,
            ice: true,
            relay: false,
            quic_only: false,
        });
        let new_service = Some(PairedCapabilities {
            direct: true,
            ice: true,
            relay: true,
            quic_only: true,
        });
        let relay_alone = Some(PairedCapabilities {
            relay: true,
            ..Default::default()
        });
        for (turn, legacy, direct) in [
            (true, Operation::PollTurn, Operation::PollTurnTransportV2),
            (false, Operation::Poll, Operation::PollTransportV2),
        ] {
            assert_eq!(presence(turn, false, false, None, true), Some(legacy));
            assert_eq!(presence(turn, true, false, None, true), None);
            assert_eq!(
                presence(turn, true, false, legacy_service, true),
                Some(legacy)
            );
            assert_eq!(
                presence(turn, true, false, direct_service, true),
                Some(direct)
            );
            assert_eq!(presence(turn, false, true, None, true), None);
            assert_eq!(
                presence(turn, false, true, legacy_service, true),
                Some(legacy)
            );
            assert_eq!(
                presence(turn, false, true, direct_service, true),
                Some(Operation::ice_presence(turn))
            );
            assert_eq!(presence(turn, false, true, relay_alone, true), Some(legacy));
            assert_eq!(presence(turn, true, false, new_service, true), Some(direct));
            assert_eq!(
                presence(turn, false, true, new_service, true),
                Some(if turn {
                    Operation::PollTurnQuicRelay
                } else {
                    Operation::PollQuicIce
                })
            );
            // A positive probe that completes after losing the endpoint cannot enable QUIC.
            assert_eq!(
                presence(turn, false, false, direct_service, true),
                Some(legacy)
            );
        }
    }

    #[test]
    fn quic_only_registration_requires_support_and_a_live_endpoint() {
        let mut caps = PairedCapabilities {
            direct: false,
            ice: true,
            relay: true,
            quic_only: true,
        };
        assert_eq!(
            presence(true, false, true, Some(caps), false),
            Some(Operation::PollQuicOnly)
        );
        assert_eq!(
            presence(true, false, true, Some(caps), true),
            Some(Operation::PollTurnQuicRelay)
        );
        assert_eq!(presence(true, false, true, None, false), None);
        assert_eq!(
            presence(true, false, false, Some(caps), false),
            Some(Operation::PollTurn)
        );
        caps.quic_only = false;
        assert_eq!(
            presence(true, false, true, Some(caps), false),
            Some(Operation::PollTurnQuicRelay)
        );
        caps.relay = false;
        assert_eq!(
            presence(true, false, true, Some(caps), false),
            Some(Operation::PollQuicIce)
        );
    }

    #[test]
    fn only_a_paired_stream_negotiates_and_it_still_requires_authorization() {
        let plain = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
        let offer = plain.replace("m=", "a=x-flashlink-transport:1 offer bridge-v1\r\nm=");
        for purpose in [BridgePurpose::Pair(1), BridgePurpose::Restore(1)] {
            assert!(purpose.negotiate(plain).unwrap().is_none());
            assert!(purpose.negotiate(&offer).is_err());
        }

        let paired = BridgePurpose::Paired;
        let legacy = paired.negotiate(plain).unwrap().unwrap();
        assert_eq!(legacy.answer(plain).unwrap(), plain);
        assert_eq!(legacy.fallback(), "legacy_peer");
        let selected = paired.negotiate(&offer).unwrap().unwrap();
        assert!(selected
            .answer(plain)
            .unwrap()
            .contains("selected=bridge-v1"));
        assert!(paired
            .negotiate(&offer.replace("bridge-v1", "quic-v2"))
            .is_err());
        assert!(!keep_session(paired, false, None, None, Instant::now()));
    }

    #[test]
    fn pairing_reports_if_the_signaling_worker_has_stopped() {
        let (commands, receiver) = mpsc::channel();
        let host = Host {
            commands,
            worker: None,
        };
        assert!(host.open_pair_code());
        assert!(matches!(receiver.try_recv(), Ok(WanCommand::OpenPairCode)));
        drop(receiver);
        assert!(!host.open_pair_code());
    }

    #[test]
    fn previously_authorized_client_keeps_its_code_until_the_bridge_is_ready() {
        let restore = BridgePurpose::for_code(7, true);
        assert!(!restore.completes_code(7, false));
        assert!(!restore.completes_code(8, true));
        assert!(restore.completes_code(7, true));
        assert!(BridgePurpose::for_code(7, false).completes_code(7, false));
    }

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

    #[test]
    fn only_acknowledged_unused_codes_are_shown() {
        let now = Instant::now();
        let mut pair = ActivePair::new(1, "ABCD2345".into(), now);
        let assert_hidden = |info: WanPairInfo| {
            assert!(info.code.is_empty());
            assert_eq!(info.expires_in_secs, 0);
            assert!(!info.status.is_empty());
        };
        assert_hidden(pair.info(now));
        assert!(pair.should_poll(now));
        pair.state = PairState::Available;
        let later = now + Duration::from_secs(4);
        let info = pair.info(later);
        assert_eq!(info.code, "ABCD-2345");
        assert_eq!(info.expires_in_secs, 116);
        assert_hidden(pair.info(pair.expires));
        assert!(!pair.should_poll(pair.expires));

        let PairOpenErrorOutcome::RetryWithStatus(message) =
            classify_pair_open_error(Some(&pair), Some(1), Some(401))
        else {
            panic!("registration rejection must be visible");
        };
        pair.state = PairState::Retry(message);
        assert_hidden(pair.info(later));
        assert!(pair.should_poll(later));

        pair.claim("c".repeat(64));
        assert_hidden(pair.info(later));
        assert!(!pair.should_poll(later));
        pair.state = PairState::Failed("配对通道已关闭".into());
        assert_hidden(pair.info(later));
        assert!(!pair.should_poll(later));
    }

    #[test]
    fn stale_pair_open_410_does_not_clear_newer_active_pair() {
        let active_b = ActivePair::new(2, "BBBB6789".into(), Instant::now());

        assert!(matches!(
            classify_pair_open_error(Some(&active_b), Some(1), Some(410)),
            PairOpenErrorOutcome::Ignored
        ));
        assert!(matches!(
            classify_pair_open_error(Some(&active_b), Some(2), Some(410)),
            PairOpenErrorOutcome::ClearActive
        ));
    }

    #[test]
    fn claimed_session_gets_bounded_grace_but_cancel_still_closes_it() {
        let now = Instant::now();
        let mut pair = ActivePair::new(3, "ABCD2345".into(), now);
        let code_deadline = now + Duration::from_secs(120);
        assert_eq!(pair.expires, code_deadline);
        pair.claim("b".repeat(64));
        assert_eq!(pair.expires, code_deadline + Duration::from_secs(90));
        for when in [now, code_deadline, pair.expires] {
            assert!(pair.info(when).code.is_empty());
            assert!(!pair.should_poll(when));
        }
        let purpose = BridgePurpose::Pair(pair.seq);
        assert!(keep_session(
            purpose,
            false,
            Some(pair.seq),
            None,
            code_deadline
        ));
        assert!(!keep_session(purpose, false, None, None, code_deadline));
        assert!(!keep_session(purpose, false, Some(4), None, code_deadline));
        let drain = Some(now + Duration::from_secs(3));
        assert!(keep_session(purpose, true, None, drain, now));
        assert!(!keep_session(
            purpose,
            true,
            None,
            drain,
            now + Duration::from_secs(4)
        ));
    }
}
