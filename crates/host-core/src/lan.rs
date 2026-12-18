//! Nearby discovery is public. A device becomes trusted only through Sunshine's
//! pairing exchange after the local host user approves the matching request.
pub use crate::audio_wire;
use crate::audio_wire::{Phase, PlaybackTarget, Report, Streams};
use crate::lease::ClientAuth;
use crate::wallpaper::{wire as wallpaper_wire, NoopWallpaperProvider, WallpaperProvider};
use if_addrs::IfAddr;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod live;
use live::LiveChannel;

pub const DISCOVERY_PORT: u16 = 47980;
const LIFETIME: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(100);
const LIVE_ALPN: &[u8] = b"flashlink-live/1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivacyOp {
    Status,
    Enable,
    Disable,
    LeaveVisible,
    LeaveLocked,
}

impl PrivacyOp {
    fn parse(line: &[u8]) -> Option<Self> {
        match line.strip_prefix(b"FLASHLINK_PRIVACY/1 ")? {
            b"query\n" => Some(Self::Status),
            b"on\n" => Some(Self::Enable),
            b"off\n" => Some(Self::Disable),
            b"leave_restore\n" => Some(Self::LeaveVisible),
            b"leave_lock\n" => Some(Self::LeaveLocked),
            _ => None,
        }
    }
}

pub const VIRTUAL_DESKTOP_TIMEOUT: Duration = Duration::from_millis(2500);

/// A live video size, validated at both the TLS and guard pipe boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualSize(u32, u32);

impl VirtualSize {
    pub fn parse(value: &str) -> Option<Self> {
        fn dimension(value: &str) -> Option<u32> {
            if !(2..=4).contains(&value.len())
                || value.starts_with('0')
                || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            value.parse::<u32>().ok()
        }
        let (width, height) = value.split_once(' ')?;
        Self::new(dimension(width)?, dimension(height)?)
    }

    pub fn new(width: u32, height: u32) -> Option<Self> {
        let valid = |n| (64..=4096).contains(&n) && n % 2 == 0;
        (valid(width) && valid(height) && width * height <= 4096 * 2160)
            .then_some(Self(width, height))
    }

    pub fn pixels(self) -> (u32, u32) {
        (self.0, self.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutOp {
    Start,
    Poll,
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StreamOp {
    Privacy(PrivacyOp),
    Displays(Option<String>),
    Desktop,
    VirtualDesktop(VirtualSize),
    Gamepad,
    Shortcut(ShortcutOp, u128),
}

impl StreamOp {
    fn parse(line: &[u8]) -> Option<Self> {
        if let Some(op) = PrivacyOp::parse(line) {
            return Some(Self::Privacy(op));
        }
        if line == b"FLASHLINK_GAMEPAD/1 query\n" {
            return Some(Self::Gamepad);
        }
        if let Some(command) = line.strip_prefix(b"FLASHLINK_SHORTCUT/1 ") {
            let (verb, token) = std::str::from_utf8(command.strip_suffix(b"\n")?)
                .ok()?
                .split_once(' ')?;
            let op = match verb {
                "start" => ShortcutOp::Start,
                "poll" => ShortcutOp::Poll,
                "cancel" => ShortcutOp::Cancel,
                _ => return None,
            };
            if !token_ok(token) {
                return None;
            }
            return Some(Self::Shortcut(op, u128::from_str_radix(token, 16).ok()?));
        }
        if line == b"FLASHLINK_DESKTOP/1 query\n" {
            return Some(Self::Desktop);
        }
        if let Some(value) = line.strip_prefix(b"FLASHLINK_DESKTOP/1 virtual ") {
            let value = std::str::from_utf8(value.strip_suffix(b"\n")?).ok()?;
            return VirtualSize::parse(value).map(Self::VirtualDesktop);
        }
        let command = line
            .strip_prefix(b"FLASHLINK_DISPLAYS/1 ")?
            .strip_suffix(b"\n")?;
        if command == b"list" {
            return Some(Self::Displays(None));
        }
        let id = command.strip_prefix(b"select ")?;
        if !(1..=128).contains(&id.len())
            || id == b"-"
            || !id
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        Some(Self::Displays(Some(std::str::from_utf8(id).ok()?.into())))
    }
}

pub struct StreamRequest {
    pub owner: [u8; 32],
    pub op: StreamOp,
    pub received_at: Instant,
    pub deadline: Instant,
    pub reply: Sender<String>,
}

fn stream_response(
    owner: Option<[u8; 32]>,
    op: StreamOp,
    received_at: Instant,
    queue: &SyncSender<StreamRequest>,
) -> String {
    let Some(owner) = owner else {
        return "NO\n".into();
    };
    let now = Instant::now();
    let (reply, done) = mpsc::channel();
    let normal = now + Duration::from_millis(1500);
    let (deadline, busy) = match op {
        StreamOp::Displays(_) => (
            now + Duration::from_millis(4500),
            "DISPLAYS/1 UNAVAILABLE\n",
        ),
        StreamOp::Desktop => (normal, "DESKTOP/1 UNAVAILABLE\n"),
        // A queued or slow TLS request must not resize a newer desktop.
        StreamOp::VirtualDesktop(_) => (
            received_at + VIRTUAL_DESKTOP_TIMEOUT,
            "DESKTOP/1 UNAVAILABLE\n",
        ),
        StreamOp::Privacy(_) => (normal, "PRIVACY/1 UNAVAILABLE 主机忙，请稍后重试\n"),
        StreamOp::Gamepad => (normal, "GAMEPAD/1 UNAVAILABLE 主机忙，请稍后重试\n"),
        StreamOp::Shortcut(..) => (
            received_at + Duration::from_millis(1500),
            "SHORTCUT/1 BUSY\n",
        ),
    };
    if now >= deadline {
        return busy.into();
    }
    if queue
        .try_send(StreamRequest {
            owner,
            op,
            received_at,
            deadline,
            reply,
        })
        .is_err()
    {
        return busy.into();
    }
    match done.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(response) => response,
        Err(_) => busy.into(),
    }
}

pub struct Approval {
    pub pin: String,
    pub code: String,
    pub name: String,
}

struct Pending {
    peer: IpAddr,
    token: String,
    approval: Approval,
    created: Instant,
}

#[derive(Default)]
struct Inbox(Vec<Pending>);

impl Inbox {
    fn expire(&mut self) {
        self.0.retain(|p| p.created.elapsed() < LIFETIME);
    }

    fn store(&mut self, p: Pending) -> bool {
        self.expire();
        if self.0.len() >= 32
            || self.0.iter().any(|other| other.token == p.token)
            || self.0.iter().filter(|other| other.peer == p.peer).count() >= 3
        {
            return false;
        }
        self.0.push(p);
        true
    }

    fn take(&mut self, peer: IpAddr, pairing_name: &str) -> Option<Approval> {
        self.expire();
        let token = pairing_name.strip_prefix("FlashLink-")?;
        let index = self
            .0
            .iter()
            .position(|p| p.peer == peer && p.token == token)?;
        Some(self.0.swap_remove(index).approval)
    }
}

fn token_ok(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn display_name(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .take(64)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn discover_nonce(query: &[u8]) -> Option<&str> {
    let query = std::str::from_utf8(query).ok()?.strip_suffix('\n')?;
    let nonce = query.strip_prefix("FLASHLINK_DISCOVER/1 ")?;
    token_ok(nonce).then_some(nonce)
}

fn parse_pair(line: &[u8], peer: IpAddr, host_code: &str) -> Option<Pending> {
    let line = std::str::from_utf8(line).ok()?.strip_suffix('\n')?;
    let mut fields = line.strip_prefix("FLASHLINK_PAIR/1 ")?.splitn(3, ' ');
    let token = fields.next()?;
    let pin = fields.next()?;
    let name = display_name(fields.next()?);
    if !token_ok(token)
        || pin.len() != 4
        || !pin.bytes().all(|b| b.is_ascii_digit())
        || name.is_empty()
    {
        return None;
    }
    Some(Pending {
        peer,
        token: token.into(),
        created: Instant::now(),
        approval: Approval {
            pin: pin.into(),
            code: format!("{host_code} {pin}"),
            name,
        },
    })
}

struct Subnets(Vec<(u32, u32)>);

impl Subnets {
    fn local() -> io::Result<Self> {
        let mut nets = vec![(u32::from(Ipv4Addr::LOCALHOST), 0xff000000)];
        for interface in if_addrs::get_if_addrs()? {
            if let IfAddr::V4(v4) = interface.addr {
                let mask = u32::from(v4.netmask);
                if mask != 0 {
                    nets.push((u32::from(v4.ip), mask));
                }
            }
        }
        Ok(Self(nets))
    }

    fn contains(&self, peer: IpAddr) -> bool {
        let IpAddr::V4(ip) = peer else { return false };
        !ip.is_unspecified()
            && !ip.is_multicast()
            && !ip.is_broadcast()
            && self
                .0
                .iter()
                .any(|(addr, mask)| u32::from(ip) & mask == addr & mask)
    }
}

struct DeadlineSocket(TcpStream, Instant);

impl DeadlineSocket {
    fn new(socket: TcpStream, lifetime: Duration) -> io::Result<Self> {
        // Some systems copy the listener's nonblocking flag to each accepted socket.
        socket.set_nonblocking(false)?;
        Ok(Self(socket, Instant::now() + lifetime))
    }

    fn remaining(&self) -> io::Result<Duration> {
        self.1
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "pairing request timed out"))
    }
}

impl Read for DeadlineSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.set_read_timeout(Some(self.remaining()?))?;
        self.0.read(buf)
    }
}

impl Write for DeadlineSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_write_timeout(Some(self.remaining()?))?;
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn receive(
    stream: TcpStream,
    tls: Arc<ServerConfig>,
    pairing: Option<(&Mutex<Inbox>, &str)>,
    session: &SessionControls,
    live: Option<&LiveChannel>,
) -> io::Result<()> {
    let peer = stream.peer_addr()?.ip().to_canonical();
    let received_at = Instant::now();
    let socket = DeadlineSocket::new(stream, Duration::from_secs(5))?;
    let conn = ServerConnection::new(tls).map_err(io::Error::other)?;
    let mut encrypted = StreamOwned::new(conn, socket);
    if let Some(channel) = live {
        encrypted.conn.complete_io(&mut encrypted.sock)?;
        if encrypted.conn.alpn_protocol() == Some(LIVE_ALPN) {
            return channel.serve(encrypted, session);
        }
    }
    let mut line = Vec::new();
    BufReader::new((&mut encrypted).take(512)).read_until(b'\n', &mut line)?;
    let client = encrypted.conn.peer_certificates().and_then(|c| c.first());
    if let Some(channel) = live {
        channel.admit_once(session, client.ok_or(io::ErrorKind::PermissionDenied)?)?;
        encrypted.sock.remaining()?;
    }
    let owner = client.map(|cert| <[u8; 32]>::from(Sha256::digest(cert.as_ref())));
    if let Some(request) = wallpaper_wire::Request::parse(&line) {
        request.respond(&mut encrypted, owner.is_some(), || session.wallpapers.get())?;
        return encrypted.flush();
    }
    if let Some(op) = StreamOp::parse(&line) {
        let reply = stream_response(owner, op, received_at, &session.controls);
        encrypted.write_all(reply.as_bytes())?;
        return encrypted.flush();
    }
    if owner.is_some() && line.starts_with(b"FLASHLINK_DESKTOP/1 ") {
        encrypted.write_all(b"DESKTOP/1 UNAVAILABLE\n")?;
        return encrypted.flush();
    }
    let reply = report_response(&line, owner, received_at, session, || {
        pairing.is_some_and(|(inbox, host_code)| {
            parse_pair(&line, peer, host_code)
                .is_some_and(|p| inbox.lock().is_ok_and(|mut q| q.store(p)))
        })
    });
    encrypted.write_all(&reply)?;
    encrypted.flush()
}

fn report_response(
    line: &[u8],
    owner: Option<[u8; 32]>,
    received_at: Instant,
    session: &SessionControls,
    pairing: impl FnOnce() -> bool,
) -> Vec<u8> {
    let mut audio_route_in_use = false;
    let mut live = false;
    let accepted = if line == b"FLASHLINK_AUDIO_CAPS/1\n" || line == b"FLASHLINK_AUDIO_CAPS/2\n" {
        session.audio_control && owner.is_some()
    } else if line == b"FLASHLINK_STREAM/1\n" || line == b"FLASHLINK_STREAM/3\n" {
        live = true;
        owner.is_some_and(|id| {
            session.streams.lock().is_ok_and(|mut s| {
                let now = Instant::now();
                s.privacy_beat(id, received_at);
                if session.audio_control {
                    s.legacy(id, now);
                }
                true
            })
        })
    } else if let Some(report) = Report::parse(line) {
        session.audio_control
            && owner.is_some_and(|id| {
                let Ok(mut state) = session.streams.lock() else {
                    return false;
                };
                let now = Instant::now();
                live = report.phase == Phase::Live;
                if live {
                    state.privacy_beat(id, received_at);
                }
                if state.route_conflict(id, &report, now) {
                    audio_route_in_use = true;
                    return false;
                }
                if report.phase != Phase::Prepare {
                    return state.update(id, report, received_at);
                }
                let reply = state.prepare(id, report, now);
                drop(state);
                reply.is_some_and(|reply| {
                    reply.recv_timeout(Duration::from_millis(1500)) == Ok(true)
                })
            })
    } else {
        pairing()
    };
    let mut reply = Vec::new();
    let report_desktop = live && line.starts_with(b"FLASHLINK_STREAM/3") && owner.is_some();
    if report_desktop {
        let restricted = (session.desktop_restricted)();
        reply.extend_from_slice(if restricted {
            b"RESTRICTED "
        } else {
            b"READY "
        });
    }
    reply.extend_from_slice(if accepted {
        b"OK\n"
    } else if audio_route_in_use {
        b"AUDIO_ROUTE_IN_USE\n"
    } else {
        b"NO\n"
    });
    reply
}

pub struct Nearby {
    pub session_controls: SessionControls,
    controls: Receiver<StreamRequest>,
    streams: Arc<Mutex<Streams>>,
    inbox: Arc<Mutex<Inbox>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct ControlCertificates {
    host: CertificateDer<'static>,
    paired_devices: PathBuf,
}

pub type DesktopRestrictedCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct SessionControls {
    cert: ControlCertificates,
    key: PathBuf,
    streams: Arc<Mutex<Streams>>,
    controls: SyncSender<StreamRequest>,
    wallpapers: Arc<dyn WallpaperProvider>,
    desktop_restricted: DesktopRestrictedCheck,
    audio_control: bool,
    inbox: Arc<Mutex<Inbox>>,
    host_code: String,
}

fn control_tls(
    cert: &ControlCertificates,
    key_path: &Path,
    auth: ClientAuth,
) -> io::Result<Arc<ServerConfig>> {
    let key = PrivateKeyDer::from_pem_file(key_path).map_err(io::Error::other)?;
    let mut config = ServerConfig::builder()
        .with_client_cert_verifier(Arc::new(crate::lease::PairedClients(
            cert.paired_devices.clone(),
            auth,
        )))
        .with_single_cert(vec![cert.host.clone()], key)
        .map_err(io::Error::other)?;
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    Ok(Arc::new(config))
}

/// Each WAN bridge can reach only its own control listener. Paired listeners require the
/// offering device's current paired certificate; temporary WAN pairing listeners accept one
/// pairing consent request on loopback and feed it into the host's confirmation inbox.
pub struct SessionListener {
    listener: TcpListener,
    tls: Arc<ServerConfig>,
    controls: SessionControls,
    active: Arc<AtomicUsize>,
    allow_pairing: bool,
    live: Option<Arc<LiveChannel>>,
}

impl SessionControls {
    pub fn paired_clients(&self) -> crate::lease::PairedClients {
        crate::lease::PairedClients(self.cert.paired_devices.clone(), ClientAuth::Paired)
    }

    pub fn listen(&self, owner: [u8; 32]) -> io::Result<SessionListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(SessionListener {
            listener,
            tls: control_tls(&self.cert, &self.key, ClientAuth::Session(owner))?,
            controls: self.clone(),
            active: Arc::new(AtomicUsize::new(0)),
            allow_pairing: false,
            live: None,
        })
    }

    /// Only an authenticated QUIC room offers a persistent live-report
    /// channel. Clients without ALPN keep their ordinary single request.
    pub fn listen_quic(&self, owner: [u8; 32]) -> io::Result<SessionListener> {
        let mut listener = self.listen(owner)?;
        Arc::make_mut(&mut listener.tls).alpn_protocols = vec![LIVE_ALPN.to_vec()];
        listener.live = Some(Arc::new(LiveChannel::default()));
        Ok(listener)
    }

    pub fn listen_for_pairing(&self) -> io::Result<SessionListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(SessionListener {
            listener,
            tls: control_tls(&self.cert, &self.key, ClientAuth::LocalPairing)?,
            controls: self.clone(),
            active: Arc::new(AtomicUsize::new(0)),
            allow_pairing: true,
            live: None,
        })
    }
}

impl SessionListener {
    pub fn port(&self) -> io::Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    pub fn accept(&self) {
        while self.active.load(Ordering::Acquire) < 8 {
            let Ok((stream, _)) = self.listener.accept() else {
                break;
            };
            self.active.fetch_add(1, Ordering::AcqRel);
            let live = self.live.clone();
            let (tls, data, count, allow_pairing) = (
                self.tls.clone(),
                self.controls.clone(),
                self.active.clone(),
                self.allow_pairing,
            );
            if thread::Builder::new()
                .name("FlashLink WAN control".into())
                .spawn(move || {
                    let pairing =
                        allow_pairing.then_some((data.inbox.as_ref(), data.host_code.as_str()));
                    let _ = receive(stream, tls, pairing, &data, live.as_deref());
                    count.fetch_sub(1, Ordering::AcqRel);
                })
                .is_err()
            {
                self.active.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

impl Drop for SessionListener {
    fn drop(&mut self) {
        if let Some(live) = &self.live {
            live.close();
        }
    }
}

pub fn dual_stack_socket() -> io::Result<socket2::Socket> {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_only_v6(false)?;
    Ok(socket)
}

fn control_listener(address: Ipv4Addr, port: u16) -> io::Result<TcpListener> {
    if address.is_unspecified() {
        if let Ok(socket) = dual_stack_socket() {
            #[cfg(unix)]
            socket.set_reuse_address(true)?;
            socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
            socket.listen(128)?;
            return Ok(socket.into());
        }
    }
    TcpListener::bind((address, port))
}

impl Nearby {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        base: u16,
        name: &str,
        default_name: &str,
        cert_path: &Path,
        key_path: &Path,
        paired_devices: &Path,
        wallpapers: Arc<dyn WallpaperProvider>,
        desktop_restricted: DesktopRestrictedCheck,
    ) -> io::Result<Self> {
        Self::start_with_audio_control(
            base,
            name,
            default_name,
            cert_path,
            key_path,
            paired_devices,
            wallpapers,
            desktop_restricted,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_audio_control(
        base: u16,
        name: &str,
        default_name: &str,
        cert_path: &Path,
        key_path: &Path,
        paired_devices: &Path,
        wallpapers: Arc<dyn WallpaperProvider>,
        desktop_restricted: DesktopRestrictedCheck,
        audio_control: bool,
    ) -> io::Result<Self> {
        let discovery_port = DISCOVERY_PORT;
        #[cfg(test)]
        let discovery_port = std::env::var("FLASHLINK_WAN_TEST_DISCOVERY_PORT")
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(discovery_port);
        Self::listen_with_options(
            Ipv4Addr::UNSPECIFIED,
            base,
            discovery_port,
            name,
            default_name,
            cert_path,
            key_path,
            paired_devices,
            wallpapers,
            desktop_restricted,
            audio_control,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn listen(
        bind_address: Ipv4Addr,
        base: u16,
        discovery_port: u16,
        name: &str,
        cert_path: &Path,
        key_path: &Path,
        paired_devices: &Path,
        desktop_restricted: DesktopRestrictedCheck,
    ) -> io::Result<Self> {
        Self::listen_with_options(
            bind_address,
            base,
            discovery_port,
            name,
            "FlashLink Host",
            cert_path,
            key_path,
            paired_devices,
            Arc::new(NoopWallpaperProvider),
            desktop_restricted,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn listen_with_options(
        bind_address: Ipv4Addr,
        base: u16,
        discovery_port: u16,
        name: &str,
        default_name: &str,
        cert_path: &Path,
        key_path: &Path,
        paired_devices: &Path,
        wallpapers: Arc<dyn WallpaperProvider>,
        desktop_restricted: DesktopRestrictedCheck,
        audio_control: bool,
    ) -> io::Result<Self> {
        let consent = base
            .checked_sub(8)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid Sunshine port"))?;
        let cert = CertificateDer::from_pem_file(cert_path).map_err(io::Error::other)?;
        let fingerprint = format!("{:x}", Sha256::digest(cert.as_ref()));
        let prefix = fingerprint[..12].to_ascii_uppercase();
        let host_code = format!("{} {} {}", &prefix[..4], &prefix[4..8], &prefix[8..12]);
        let cert = ControlCertificates {
            host: cert,
            paired_devices: paired_devices.into(),
        };
        let local_tls = control_tls(&cert, key_path, ClientAuth::LocalPairing)?;
        let remote_tls = control_tls(&cert, key_path, ClientAuth::Paired)?;
        let streams = Arc::new(Mutex::new(Streams::default()));
        let (control_tx, controls) = mpsc::sync_channel(8);
        let udp = UdpSocket::bind((bind_address, discovery_port))
            .map_err(|e| io::Error::new(e.kind(), format!("设备发现 UDP {discovery_port}: {e}")))?;
        udp.set_read_timeout(Some(POLL))?;
        let listener = control_listener(bind_address, consent)
            .map_err(|e| io::Error::new(e.kind(), format!("设备授权 TCP {consent}: {e}")))?;
        listener.set_nonblocking(true)?;
        let mut networks = Subnets::local()?;
        let name = display_name(name);
        let name = if name.is_empty() { default_name } else { &name };
        let info = format!("{base} {fingerprint} {name}\n");
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (queue, signal) = (inbox.clone(), stop.clone());
        let session_controls = SessionControls {
            cert,
            key: key_path.into(),
            streams: streams.clone(),
            controls: control_tx,
            wallpapers,
            desktop_restricted,
            audio_control,
            inbox: inbox.clone(),
            host_code: host_code.clone(),
        };
        let lan_controls = session_controls.clone();
        let worker = thread::Builder::new()
            .name("FlashLink nearby".into())
            .spawn(move || {
                let local_active = Arc::new(AtomicUsize::new(0));
                let remote_active = Arc::new(AtomicUsize::new(0));
                let mut last_networks = Instant::now();
                let mut buf = [0; 256];
                while !signal.load(Ordering::Acquire) {
                    if last_networks.elapsed() >= Duration::from_secs(5) {
                        networks = Subnets::local().unwrap_or_else(|_| Subnets(Vec::new()));
                        last_networks = Instant::now();
                    }
                    if let Ok((n, peer)) = udp.recv_from(&mut buf) {
                        if networks.contains(peer.ip()) {
                            if let Some(nonce) = discover_nonce(&buf[..n]) {
                                let _ = udp.send_to(
                                    format!("FLASHLINK_HOST/1 {nonce} {info}").as_bytes(),
                                    peer,
                                );
                            }
                        }
                    }
                    if let Ok((stream, peer)) = listener.accept() {
                        let local = networks.contains(peer.ip().to_canonical());
                        let (active, tls) = if local {
                            (&local_active, local_tls.clone())
                        } else {
                            (&remote_active, remote_tls.clone())
                        };
                        if active.load(Ordering::Acquire) >= 8 {
                            continue;
                        }
                        active.fetch_add(1, Ordering::AcqRel);
                        let (queue, count) = (queue.clone(), active.clone());
                        let host_code = host_code.clone();
                        let data = lan_controls.clone();
                        if thread::Builder::new()
                            .name("FlashLink control".into())
                            .spawn(move || {
                                let _ = receive(
                                    stream,
                                    tls,
                                    local.then_some((&queue, &host_code)),
                                    &data,
                                    None,
                                );
                                count.fetch_sub(1, Ordering::AcqRel);
                            })
                            .is_err()
                        {
                            active.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
            })?;
        Ok(Self {
            session_controls,
            controls,
            streams,
            inbox,
            stop,
            worker: Some(worker),
        })
    }

    pub fn heartbeat(&self, owner: &[u8; 32]) -> Option<Instant> {
        self.streams.lock().ok()?.privacy_beats.get(owner).copied()
    }

    pub fn privacy_beat(&self, owner: [u8; 32], received_at: Instant) {
        if let Ok(mut streams) = self.streams.lock() {
            streams.privacy_beat(owner, received_at);
        }
    }

    pub fn control_requests(&self) -> impl Iterator<Item = StreamRequest> + '_ {
        self.controls.try_iter()
    }

    pub fn may_resume(&self) -> bool {
        self.streams
            .lock()
            .map_or(true, |s| s.may_resume(Instant::now()))
    }

    pub fn apply_audio(
        &self,
        now: Instant,
        stopping: bool,
        media_active: impl Fn() -> bool,
        online: impl FnMut() -> Option<audio_wire::OnlineAudio>,
        apply: impl FnOnce(PlaybackTarget) -> io::Result<()>,
    ) -> io::Result<()> {
        self.streams
            .lock()
            .map_err(|_| io::Error::other("stream state unavailable"))?
            .apply_shared(now, stopping, media_active, online, apply)
    }

    pub fn take_request(&self, source_ip: IpAddr, pairing_name: &str) -> Option<Approval> {
        self.inbox
            .lock()
            .ok()?
            .take(source_ip.to_canonical(), pairing_name)
    }
}

impl Drop for Nearby {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
#[path = "lan_wan_test.rs"]
mod wan_test;

#[cfg(test)]
mod tests {
    use super::*;
    const TOKEN: &str = "281202ee7c001f0281202ee7c001f02a";

    #[test]
    fn shortcut_commands_require_an_authenticated_fresh_request_and_exact_token() {
        let token = u128::from_str_radix(TOKEN, 16).unwrap();
        for (verb, op) in [
            ("start", ShortcutOp::Start),
            ("poll", ShortcutOp::Poll),
            ("cancel", ShortcutOp::Cancel),
        ] {
            let line = format!("FLASHLINK_SHORTCUT/1 {verb} {TOKEN}\n");
            assert_eq!(
                StreamOp::parse(line.as_bytes()),
                Some(StreamOp::Shortcut(op, token))
            );
        }
        for invalid in [
            format!("start {TOKEN}"),
            format!("start {TOKEN}\r\n"),
            format!("record {TOKEN}\n"),
            format!("poll {TOKEN} extra\n"),
            format!("cancel  {TOKEN}\n"),
            format!("start {}\n", TOKEN.to_uppercase()),
            format!("poll {}\n", &TOKEN[1..]),
            format!("start {TOKEN}0\n"),
            "cancel \n".to_string(),
        ] {
            let line = format!("FLASHLINK_SHORTCUT/1 {invalid}");
            assert_eq!(StreamOp::parse(line.as_bytes()), None);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let op = || StreamOp::Shortcut(ShortcutOp::Start, token);
        assert_eq!(stream_response(None, op(), Instant::now(), &tx), "NO\n");
        assert_eq!(
            stream_response(
                Some([1; 32]),
                op(),
                Instant::now() - Duration::from_secs(2),
                &tx
            ),
            "SHORTCUT/1 BUSY\n"
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn virtual_desktop_requires_a_complete_valid_live_size_and_fresh_request() {
        for (width, height) in [
            (64, 64),
            (2560, 1600),
            (2400, 1080),
            (4096, 2160),
            (2160, 4096),
        ] {
            let line = format!("FLASHLINK_DESKTOP/1 virtual {width} {height}\n");
            assert_eq!(
                StreamOp::parse(line.as_bytes()),
                Some(StreamOp::VirtualDesktop(VirtualSize(width, height)))
            );
        }
        for invalid in [
            "64 64",
            "64 64\r\n",
            "64 64 \n",
            "64 64 64\n",
            "64  64\n",
            "+64 64\n",
            "064 64\n",
            "64\t64\n",
            "64 63\n",
            "65 64\n",
            "4097 64\n",
            "4096 2162\n",
            "3840 2560\n",
            "4294967296 100\n",
            "0 0\n",
        ] {
            let line = format!("FLASHLINK_DESKTOP/1 virtual {invalid}");
            assert_eq!(StreamOp::parse(line.as_bytes()), None);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let op = || StreamOp::VirtualDesktop(VirtualSize(2560, 1600));
        assert_eq!(stream_response(None, op(), Instant::now(), &tx), "NO\n");
        assert_eq!(
            stream_response(
                Some([1; 32]),
                op(),
                Instant::now() - VIRTUAL_DESKTOP_TIMEOUT,
                &tx
            ),
            "DESKTOP/1 UNAVAILABLE\n"
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn desktop_size_is_a_read_only_paired_session_query() {
        assert_eq!(
            StreamOp::parse(b"FLASHLINK_DESKTOP/1 query\n"),
            Some(StreamOp::Desktop)
        );
        assert_eq!(StreamOp::parse(b"FLASHLINK_DESKTOP/1 query"), None);
        assert_eq!(
            StreamOp::parse(b"FLASHLINK_DESKTOP/1 set 1920 1200\n"),
            None
        );
        let (tx, rx) = mpsc::sync_channel(1);
        assert_eq!(
            stream_response(None, StreamOp::Desktop, Instant::now(), &tx),
            "NO\n"
        );
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert_eq!(
            stream_response(Some([1; 32]), StreamOp::Desktop, Instant::now(), &tx),
            "DESKTOP/1 UNAVAILABLE\n"
        );
    }

    #[test]
    fn display_commands_require_a_complete_id_and_a_verified_peer() {
        assert_eq!(
            StreamOp::parse(b"FLASHLINK_DISPLAYS/1 list\n"),
            Some(StreamOp::Displays(None))
        );
        assert_eq!(
            StreamOp::parse(b"FLASHLINK_DISPLAYS/1 select abc-_9\n"),
            Some(StreamOp::Displays(Some("abc-_9".into())))
        );
        for invalid in ["-", "", "x y", "x/", "id\r", &"a".repeat(129)] {
            assert_eq!(
                StreamOp::parse(format!("FLASHLINK_DISPLAYS/1 select {invalid}\n").as_bytes()),
                None
            );
        }
        assert_eq!(StreamOp::parse(b"FLASHLINK_DISPLAYS/1 list"), None);
        assert_eq!(
            StreamOp::parse(b"FLASHLINK_GAMEPAD/1 query\n"),
            Some(StreamOp::Gamepad)
        );
        assert_eq!(StreamOp::parse(b"FLASHLINK_GAMEPAD/1 query"), None);
        assert_eq!(StreamOp::parse(b"FLASHLINK_GAMEPAD/1 status\n"), None);
        let (tx, rx) = mpsc::sync_channel(1);
        assert_eq!(
            stream_response(None, StreamOp::Displays(None), Instant::now(), &tx),
            "NO\n"
        );
        assert_eq!(
            stream_response(None, StreamOp::Gamepad, Instant::now(), &tx),
            "NO\n"
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn privacy_control_requires_a_verified_peer_and_a_complete_command() {
        assert_eq!(
            PrivacyOp::parse(b"FLASHLINK_PRIVACY/1 on\n"),
            Some(PrivacyOp::Enable)
        );
        assert_eq!(PrivacyOp::parse(b"FLASHLINK_PRIVACY/1 off "), None);
        assert_eq!(PrivacyOp::parse(b"FLASHLINK_PRIVACY/1 off name\n"), None);
        let (tx, rx) = mpsc::sync_channel(1);
        assert_eq!(
            stream_response(
                None,
                StreamOp::Privacy(PrivacyOp::Enable),
                Instant::now(),
                &tx
            ),
            "NO\n"
        );
        assert!(rx.try_recv().is_err());
        thread::scope(|scope| {
            scope.spawn(move || {
                let request = rx.recv().unwrap();
                assert_eq!(request.owner, [7; 32]);
                assert_eq!(request.op, StreamOp::Privacy(PrivacyOp::Enable));
                assert!(request.deadline > Instant::now());
                request.reply.send("PRIVACY/1 PREPARING\n".into()).unwrap();
            });
            assert_eq!(
                stream_response(
                    Some([7; 32]),
                    StreamOp::Privacy(PrivacyOp::Enable),
                    Instant::now(),
                    &tx
                ),
                "PRIVACY/1 PREPARING\n"
            );
        });
    }

    #[test]
    fn simultaneous_viewers_have_independent_privacy_heartbeats() {
        let mut streams = Streams::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        streams.privacy_beat([1; 32], now);
        streams.privacy_beat([2; 32], later);
        streams.privacy_beat([2; 32], now);
        assert_eq!(streams.privacy_beats.get(&[1; 32]), Some(&now));
        assert_eq!(streams.privacy_beats.get(&[2; 32]), Some(&later));
        streams.privacy_beat([2; 32], now + Duration::from_secs(10));
        assert!(!streams.privacy_beats.contains_key(&[1; 32]));
    }

    #[test]
    fn discovery_echoes_only_valid_nonces() {
        let query = format!("FLASHLINK_DISCOVER/1 {TOKEN}\n");
        assert_eq!(discover_nonce(query.as_bytes()), Some(TOKEN));
        assert_eq!(discover_nonce(b"FLASHLINK_DISCOVER/1 extra fields\n"), None);
        assert_eq!(discover_nonce(format!("{query}extra").as_bytes()), None);
    }

    #[test]
    fn approval_requires_both_peer_and_one_time_token() {
        let line = format!("FLASHLINK_PAIR/1 {TOKEN} 0123 我的平板\n");
        let peer: IpAddr = "192.168.1.3".parse().unwrap();
        let mut q = Inbox::default();
        assert!(q.store(parse_pair(line.as_bytes(), peer, "AB12 CDEF 45AB").unwrap()));
        assert!(!q.store(parse_pair(line.as_bytes(), peer, "AB12 CDEF 45AB").unwrap()));
        let name = format!("FlashLink-{TOKEN}");
        assert!(q.take("192.168.1.4".parse().unwrap(), &name).is_none());
        assert!(q.take(peer, "Other").is_none());
        let approved = q.take(peer, &name).unwrap();
        assert_eq!(
            (
                approved.pin.as_str(),
                approved.code.as_str(),
                approved.name.as_str()
            ),
            ("0123", "AB12 CDEF 45AB 0123", "我的平板")
        );
        assert!(q.take(peer, &name).is_none());
        let mut old = parse_pair(line.as_bytes(), peer, "AB12 CDEF 45AB").unwrap();
        old.created -= LIFETIME;
        assert!(q.store(old));
        assert!(q.take(peer, &name).is_none());
        assert!(parse_pair(
            format!("FLASHLINK_PAIR/1 {TOKEN} 1234 bad\nextra").as_bytes(),
            peer,
            "AB12 CDEF 45AB"
        )
        .is_none());
    }

    #[test]
    fn accepted_socket_waits_for_data_after_the_tls_handshake() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        server.set_nonblocking(true).unwrap();
        let mut reader = DeadlineSocket::new(server, Duration::from_secs(3)).unwrap();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            client.write_all(b"test").unwrap();
        });
        let mut reply = [0; 4];
        reader.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"test");
        writer.join().unwrap();
    }

    #[test]
    fn discovery_uses_current_interface_prefix() {
        let subnets = Subnets(vec![(
            u32::from(Ipv4Addr::new(192, 168, 4, 10)),
            0xffffff00,
        )]);
        assert!(subnets.contains("192.168.4.19".parse().unwrap()));
        assert!(!subnets.contains("192.168.5.19".parse().unwrap()));
        assert!(!subnets.contains("0.0.0.0".parse().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn control_listener_rebinds_while_previous_connection_is_in_time_wait() {
        let listener = control_listener(Ipv4Addr::UNSPECIFIED, 0).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let (server, _) = listener.accept().unwrap();
        // Close the server side first so the OS retains a TIME_WAIT entry on this port.
        drop(server);
        drop(listener);
        let mut eof = [0u8; 1];
        assert_eq!(client.read(&mut eof).unwrap(), 0);
        drop(client);

        let rebound = control_listener(Ipv4Addr::UNSPECIFIED, port);
        assert!(
            rebound.is_ok(),
            "control_listener failed to rebind port {port} during TIME_WAIT: {:?}",
            rebound.err()
        );
    }
}
