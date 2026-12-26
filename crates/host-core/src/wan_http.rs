//! Short, bounded signaling requests. Media and peer traffic never enter this connection.
use flashlink_wan_signaling::{
    fingerprint, quic, Envelope, Operation, OFFER_WAIT_HEADER, OFFER_WAIT_SECS, PROTOCOL_VERSION,
};
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROFILE: &str = "wan-signaling.json";
const MAX_PROFILE: usize = 16 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    url: String,
    stun: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stun_alternate: Option<String>,
    cert_sha256: String,
    ca_pem: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalSource {
    Default,
    Personal,
    Environment,
}

/// UI state, separate from the transport. The built-in service never exports
/// its URL or configuration. A saved personal profile can be reactivated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalSettings {
    pub source: SignalSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub profile: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct Saved {
    personal: bool,
    profile: Option<Config>,
}

fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((MAX_PROFILE + 257) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PROFILE + 256 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "信令配置过大"));
    }
    Ok(bytes)
}

fn read_saved(dir: &Path) -> io::Result<Saved> {
    match read_file(&dir.join(PROFILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(e) => Err(e),
    }
}

fn selected(dir: &Path) -> io::Result<(SignalSettings, Coordinator)> {
    let (source, (active, server), profile) =
        if let Some(path) = std::env::var_os("FLASHLINK_WAN_CONFIG") {
            let cfg = Config::validated(&read_file(Path::new(&path))?)?;
            let public = serde_json::to_string(&cfg.0)?;
            (SignalSource::Environment, cfg, Some(public))
        } else {
            let saved = read_saved(dir)?;
            let stored = saved
                .profile
                .map(|c| serde_json::to_string(&c))
                .transpose()?;
            if saved.personal {
                let json = stored
                    .as_ref()
                    .ok_or_else(|| io::Error::other("缺少已选的自建信令配置"))?;
                (
                    SignalSource::Personal,
                    Config::validated(json.as_bytes())?,
                    stored,
                )
            } else {
                // Export validated public fields only, also when the saved server is inactive.
                let public = stored.filter(|s| Config::validated(s.as_bytes()).is_ok());
                (
                    SignalSource::Default,
                    Config::validated(include_bytes!(env!("FLASHLINK_EMBEDDED_WAN_CONFIG")))?,
                    public,
                )
            }
        };
    Ok((
        SignalSettings {
            source,
            url: (source != SignalSource::Default).then_some(active.url),
            profile,
        },
        server,
    ))
}

impl SignalSettings {
    pub fn load(dir: &Path) -> Self {
        selected(dir)
            .map(|(settings, _)| settings)
            .unwrap_or_else(|_| Self {
                source: if std::env::var_os("FLASHLINK_WAN_CONFIG").is_some() {
                    SignalSource::Environment
                } else {
                    SignalSource::Personal
                },
                url: None,
                profile: None,
            })
    }

    pub fn save(dir: &Path, input: Option<&str>, personal: bool) -> io::Result<()> {
        if std::env::var_os("FLASHLINK_WAN_CONFIG").is_some() {
            return Err(io::Error::other("信令配置由 FLASHLINK_WAN_CONFIG 指定"));
        }
        let profile = if let Some(input) = input {
            Some(Config::validated(input.as_bytes())?.0)
        } else {
            // An explicit return to the default must also succeed after a damaged import.
            match read_saved(dir) {
                Ok(saved) => saved.profile,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    None
                }
                Err(e) => return Err(e),
            }
        };
        let bytes = serde_json::to_vec(&Saved { personal, profile })?;
        fs::create_dir_all(dir)?;
        let temp = dir.join(format!("wan-signaling-{}.tmp", std::process::id()));
        let mut file = fs::File::create(&temp)?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(err) = result.and_then(|_| fs::rename(&temp, dir.join(PROFILE))) {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        Ok(())
    }
}

pub struct Coordinator {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    pin: String,
    pub stun: String,
    pub stun_alternate: Option<String>,
}

/// The supervisor can interrupt an idle HTTPS read without waiting for
/// the worker thread. A cancellation before connect also prevents a POST.
#[derive(Default)]
pub(crate) struct WaitSocket(Mutex<WaitState>);

#[derive(Default)]
enum WaitState {
    #[default]
    Connecting,
    Reading(TcpStream),
    Cancelled,
}

impl WaitSocket {
    fn attach(&self, stream: &TcpStream) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        if !matches!(*state, WaitState::Connecting) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        *state = WaitState::Reading(stream.try_clone()?);
        Ok(())
    }

    pub(crate) fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        if let WaitState::Reading(stream) = std::mem::replace(&mut *state, WaitState::Cancelled) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

// Older coordinators may wrap the signed offer with TURN credentials. Accept
// either response shape, but only deserialize the signed offer.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum OfferResponse {
    Wrapped { offer: Envelope },
    Plain(Envelope),
}

impl OfferResponse {
    pub fn offer(&self) -> &Envelope {
        match self {
            Self::Wrapped { offer } | Self::Plain(offer) => offer,
        }
    }
}

fn endpoint(authority: &str, default_port: u16) -> io::Result<(&str, u16)> {
    let invalid = || io::Error::other("invalid endpoint");
    let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
        let (ip, tail) = ipv6.split_once(']').ok_or_else(invalid)?;
        ip.parse::<std::net::Ipv6Addr>().map_err(io::Error::other)?;
        (
            ip,
            if tail.is_empty() {
                None
            } else {
                Some(tail.strip_prefix(':').ok_or_else(invalid)?)
            },
        )
    } else if let Some((host, port)) = authority.split_once(':') {
        (host, Some(port))
    } else {
        (authority, None)
    };
    ServerName::try_from(host).map_err(io::Error::other)?;
    let port = match port {
        Some(raw) if raw.bytes().all(|b| b.is_ascii_digit()) => {
            raw.parse::<u16>().map_err(io::Error::other)?
        }
        Some(_) => return Err(invalid()),
        None => default_port,
    };
    if port == 0 {
        return Err(invalid());
    }
    Ok((host, port))
}

impl Config {
    fn validated(bytes: &[u8]) -> io::Result<(Self, Coordinator)> {
        if bytes.len() > MAX_PROFILE {
            return Err(io::Error::other("信令配置超过 16 KiB"));
        }
        let config: Self = serde_json::from_slice(bytes)?;
        let authority = config
            .url
            .strip_prefix("https://")
            .ok_or_else(|| io::Error::other("HTTPS required"))?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        let (host, port) = endpoint(authority, 443)?;
        let primary = config
            .stun
            .strip_prefix("stun:")
            .ok_or_else(|| io::Error::other("invalid STUN endpoint"))?;
        let (primary_host, primary_port) = endpoint(primary, 3478)?;
        let stun_alternate = config.stun_alternate.clone().filter(|s| !s.is_empty());
        if let Some(alt) = &stun_alternate {
            let (other_host, other_port) = endpoint(
                alt.strip_prefix("stun:")
                    .ok_or_else(|| io::Error::other("invalid alternate STUN endpoint"))?,
                3478,
            )?;
            if primary_host.eq_ignore_ascii_case(other_host) && primary_port == other_port {
                return Err(io::Error::other("duplicate STUN endpoint"));
            }
        }
        let pem_body = config
            .ca_pem
            .trim()
            .strip_prefix("-----BEGIN CERTIFICATE-----")
            .and_then(|pem| pem.strip_suffix("-----END CERTIFICATE-----"))
            .ok_or_else(|| io::Error::other("需要单个 PEM 公共证书"))?;
        if !pem_body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/= \r\n\t".contains(&b))
        {
            return Err(io::Error::other("需要单个 PEM 公共证书"));
        }
        let ca =
            CertificateDer::from_pem_slice(config.ca_pem.as_bytes()).map_err(io::Error::other)?;
        if fingerprint(ca.as_ref()) != config.cert_sha256 {
            return Err(io::Error::other("coordinator certificate pin mismatch"));
        }
        let mut roots = RootCertStore::empty();
        roots.add(ca).map_err(io::Error::other)?;
        let tls = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let coordinator = Coordinator {
            host: host.into(),
            port,
            tls: Arc::new(tls),
            pin: config.cert_sha256.clone(),
            stun: config.stun.clone(),
            stun_alternate,
        };
        Ok((config, coordinator))
    }
}

impl Coordinator {
    pub fn load(dir: &Path) -> io::Result<Self> {
        selected(dir).map(|(_, coordinator)| coordinator)
    }

    /// Validate a pinned profile without persisting it or changing the active service.
    pub fn from_profile(bytes: &[u8]) -> io::Result<Self> {
        Config::validated(bytes).map(|(_, coordinator)| coordinator)
    }

    /// A capability only permits a new wire format. The caller must already
    /// have an enabled endpoint and key before requesting direct registration.
    /// The normal bridge path performs no extra probe or parallel registration.
    pub fn paired_presence(&self, client_turn: bool, direct_ready: bool) -> io::Result<Operation> {
        let v2 = direct_ready && self.supports_paired_transport_v2()?;
        Ok(Operation::presence(client_turn, v2))
    }

    pub fn supports_paired_transport_v2(&self) -> io::Result<bool> {
        transport_v2_capability(self.request(None))
    }

    pub(crate) fn paired_capabilities(&self) -> io::Result<PairedCapabilities> {
        paired_capabilities(self.request(None))
    }

    /// Same verified profile and cancellation contract as the paired exchange.
    /// A missing endpoint on a pinned legacy coordinator is handled by the parser.
    pub fn paired_capabilities_guarded<G>(
        &self,
        resolve: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
        timeout: impl Fn(Duration) -> io::Result<Duration>,
        watch: impl FnOnce(&TcpStream) -> io::Result<G>,
    ) -> io::Result<PairedCapabilities> {
        let addresses = resolve(&self.host, self.port)?;
        paired_capabilities(
            self.request_guarded(None, None, addresses.into_iter(), timeout, watch)
                .map(|reply| reply.body),
        )
    }

    pub fn exchange(&self, request: &Envelope) -> io::Result<Option<OfferResponse>> {
        Ok(self.host_exchange(request, None)?.0)
    }

    pub(crate) fn host_exchange(
        &self,
        request: &Envelope,
        wait: Option<&WaitSocket>,
    ) -> io::Result<(Option<OfferResponse>, bool)> {
        let response = self.request_with_headers(Some(request), wait)?;
        let offer = response
            .body
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()?;
        Ok((
            offer,
            response.can_wait && request.operation().is_some_and(Operation::is_presence),
        ))
    }

    pub fn exchange_json(&self, request: &Envelope) -> io::Result<Option<serde_json::Value>> {
        self.request(Some(request))?
            .as_deref()
            .map(exchange_object)
            .transpose()
    }

    /// The client owns cancellation for DNS, each TCP connect and the TLS socket.
    pub fn exchange_json_guarded<G>(
        &self,
        request: &Envelope,
        resolve: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
        timeout: impl Fn(Duration) -> io::Result<Duration>,
        watch: impl FnOnce(&TcpStream) -> io::Result<G>,
    ) -> io::Result<Option<serde_json::Value>> {
        let addresses = resolve(&self.host, self.port)?;
        let reply =
            self.request_guarded(Some(request), None, addresses.into_iter(), timeout, watch)?;
        reply.body.as_deref().map(exchange_object).transpose()
    }

    fn request(&self, request: Option<&Envelope>) -> io::Result<Option<Vec<u8>>> {
        Ok(self.request_with_headers(request, None)?.body)
    }

    fn request_with_headers(
        &self,
        request: Option<&Envelope>,
        wait: Option<&WaitSocket>,
    ) -> io::Result<SignalResponse> {
        let addresses = (self.host.as_str(), self.port).to_socket_addrs()?;
        self.request_guarded(request, wait, addresses, Ok, |_| Ok(()))
    }

    fn request_guarded<G>(
        &self,
        request: Option<&Envelope>,
        wait: Option<&WaitSocket>,
        address: impl Iterator<Item = SocketAddr>,
        timeout: impl Fn(Duration) -> io::Result<Duration>,
        watch: impl FnOnce(&TcpStream) -> io::Result<G>,
    ) -> io::Result<SignalResponse> {
        let time = Duration::from_secs(5);
        let mut connected = None;
        for addr in address.take(4) {
            if let Ok(socket) = TcpStream::connect_timeout(&addr, timeout(time)?) {
                connected = Some(socket);
                break;
            }
        }
        let socket = connected.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "coordinator unreachable")
        })?;
        let _guard = watch(&socket)?;
        socket.set_read_timeout(Some(time))?;
        socket.set_write_timeout(Some(time))?;
        if let Some(wait) = wait {
            wait.attach(&socket)?;
        }
        let name = ServerName::try_from(self.host.clone()).map_err(io::Error::other)?;
        let tls = ClientConnection::new(self.tls.clone(), name).map_err(io::Error::other)?;
        let mut conn = StreamOwned::new(tls, socket);
        while conn.conn.is_handshaking() {
            conn.conn.complete_io(&mut conn.sock)?;
        }
        if conn
            .conn
            .peer_certificates()
            .and_then(|certs| certs.first())
            .is_none_or(|cert| fingerprint(cert.as_ref()) != self.pin)
        {
            return Err(io::Error::other("unexpected coordinator certificate"));
        }
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if let Some(request) = request {
            let body = serde_json::to_vec(request)?;
            // A legacy coordinator can ignore this hint and reply 204 immediately.
            let wait_hint = if request.operation() == Some(Operation::Read) {
                "FlashLink-Answer-Wait: 1\r\n"
            } else {
                ""
            };
            write!(conn, "POST /v2/exchange HTTP/1.1\r\nHost: {host}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{wait_hint}Connection: close\r\n\r\n", self.port, body.len())?;
            conn.write_all(&body)?;
        } else {
            write!(
                conn,
                "GET /v2/capabilities HTTP/1.1\r\nHost: {host}:{}\r\nConnection: close\r\n\r\n",
                self.port
            )?;
        }
        conn.flush()?;
        if wait.is_some() {
            conn.sock
                .set_read_timeout(Some(Duration::from_secs(OFFER_WAIT_SECS + 2)))?;
        }
        read_signal_response(conn)
    }
}

// Do not let Value's last-key-wins behavior hide a conflicting capability,
// certificate or signature. An older peer can omit fields, never repeat them.
fn exchange_object(body: &[u8]) -> io::Result<serde_json::Value> {
    struct UniqueFields;
    impl<'de> serde::de::Visitor<'de> for UniqueFields {
        type Value = serde_json::Value;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a signaling response object")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut fields = serde_json::Map::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate signaling field"));
                }
            }
            Ok(serde_json::Value::Object(fields))
        }
    }

    let mut json = serde_json::Deserializer::from_slice(body);
    let reply = serde::Deserializer::deserialize_map(&mut json, UniqueFields)?;
    json.end()?;
    Ok(reply)
}

fn transport_v2_capability(response: io::Result<Option<Vec<u8>>>) -> io::Result<bool> {
    Ok(paired_capabilities(response)?.direct)
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairedCapabilities {
    pub direct: bool,
    pub ice: bool,
    pub relay: bool,
    pub quic_only: bool,
}

fn paired_capabilities(response: io::Result<Option<Vec<u8>>>) -> io::Result<PairedCapabilities> {
    use flashlink_wan_signaling::ice;
    #[derive(Deserialize)]
    struct Capabilities {
        protocol: u8,
        capabilities: Vec<String>,
    }
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid coordinator capabilities",
        )
    };
    let body = match response {
        // Only the fixed capabilities URL on a pinned pre-v1.3 service may be missing.
        Err(e) if http_status(&e) == Some(404) => return Ok(PairedCapabilities::default()),
        other => other?.ok_or_else(invalid)?,
    };
    if body.len() > 8192 {
        return Err(invalid());
    }
    let caps: Capabilities = serde_json::from_slice(&body).map_err(|_| invalid())?;
    if caps.protocol != PROTOCOL_VERSION
        || caps.capabilities.len() > 64
        || caps.capabilities.iter().enumerate().any(|(i, value)| {
            value.is_empty()
                || value.len() > 64
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                || caps.capabilities[..i].contains(value)
        })
    {
        return Err(invalid());
    }
    let has = |name| caps.capabilities.iter().any(|v| v == name);
    Ok(PairedCapabilities {
        direct: has(quic::CAPABILITY),
        ice: has(ice::CAPABILITY),
        relay: has(ice::TURN_CAPABILITY),
        quic_only: has(ice::ONLY_CAPABILITY),
    })
}

struct SignalResponse {
    body: Option<Vec<u8>>,
    can_wait: bool,
}

#[cfg(test)]
fn read_response_bytes(stream: impl Read) -> io::Result<Option<Vec<u8>>> {
    Ok(read_signal_response(stream)?.body)
}

fn read_signal_response(stream: impl Read) -> io::Result<SignalResponse> {
    // The coordinator returns a fixed-length JSON envelope or an empty 204.
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    while head.len() < 8192 {
        let old = head.len();
        let added = (&mut reader)
            .take((8192 - old) as u64)
            .read_until(b'\n', &mut head)?;
        if added == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete signaling response",
            ));
        }
        if &head[old..] == b"\r\n" {
            break;
        }
    }
    let text = std::str::from_utf8(&head).map_err(io::Error::other)?;
    if !text.ends_with("\r\n\r\n") {
        return Err(io::Error::other("oversized signaling headers"));
    }
    let mut lines = text.lines();
    let mut status_line = lines.next().unwrap_or_default().split_ascii_whitespace();
    if !matches!(status_line.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid signaling response",
        ));
    }
    let status = status_line.next().filter(|s| s.len() == 3);
    // A missing, duplicated or unrecognized hint keeps ordinary polling.
    let mut hints = lines
        .clone()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case(OFFER_WAIT_HEADER))
        .map(|(_, value)| value.trim());
    let can_wait = hints.next() == Some("1") && hints.next().is_none();
    match status {
        Some("204") => Ok(SignalResponse {
            body: None,
            can_wait,
        }),
        Some("200") => {
            let size = lines
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .filter(|n| (1..=80 * 1024).contains(n))
                .ok_or_else(|| io::Error::other("invalid signaling response size"))?;
            let mut data = vec![0; size];
            reader.read_exact(&mut data)?;
            Ok(SignalResponse {
                body: Some(data),
                can_wait,
            })
        }
        _ => {
            let code = status
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|s| (100..=599).contains(s))
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP status"))?;
            Err(io::Error::other(HttpStatus(code)))
        }
    }
}

#[cfg(test)]
fn read_response(stream: impl Read) -> io::Result<Option<OfferResponse>> {
    match read_response_bytes(stream)? {
        None => Ok(None),
        Some(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
    }
}

#[derive(Debug)]
struct HttpStatus(u16);

impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "coordinator returned HTTP {}", self.0)
    }
}

impl std::error::Error for HttpStatus {}

pub fn http_status(error: &io::Error) -> Option<u16> {
    error
        .get_ref()
        .and_then(|e| e.downcast_ref::<HttpStatus>())
        .map(|s| s.0)
}

pub fn legacy_poll_required(error: &io::Error) -> bool {
    // Never interpret an authentication failure as an unsupported operation.
    http_status(error) == Some(400)
}

/// Safe to display or copy. Never forward a transport error's raw text,
/// which can include the server address or certificate information.
pub fn failure_category(error: &io::Error) -> String {
    if let Some(status) = error.get_ref().and_then(|e| e.downcast_ref::<HttpStatus>()) {
        return format!("http_{}", status.0);
    }
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "timeout",
        io::ErrorKind::NotConnected | io::ErrorKind::ConnectionRefused => "unreachable",
        io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof => "connection_lost",
        io::ErrorKind::InvalidData => "invalid_response",
        _ => "transport",
    }
    .into()
}

/// Older host logs may include the destination of a failed TLS connection.
/// Redact only the built-in endpoints so LAN and custom addresses stay useful.
pub fn redact_builtin_endpoints(mut text: String) -> String {
    let Ok(config) =
        serde_json::from_slice::<Config>(include_bytes!(env!("FLASHLINK_EMBEDDED_WAN_CONFIG")))
    else {
        return "无法读取信令配置，已隐藏日志。".into();
    };
    let mut hosts = Vec::new();
    for address in [&config.url, &config.stun]
        .into_iter()
        .chain(config.stun_alternate.as_ref())
    {
        let value = address.trim_end_matches('/');
        let authority = value
            .strip_prefix("https://")
            .or_else(|| value.strip_prefix("stun:"));
        if let Some(authority) = authority {
            if let Ok((host, _)) = endpoint(authority, 443) {
                text = text
                    .replace(value, "官方服务")
                    .replace(authority, "官方服务");
                hosts.push(host);
            }
        }
    }
    for host in hosts {
        text = text.replace(host, "官方服务");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_recognized_wait_hint_on_success_opts_in() {
        for (headers, enabled) in [
            ("", false),
            ("FlashLink-Offer-Wait: 1\r\n", true),
            ("flashlink-offer-wait: 2\r\n", false),
            ("flashlink-offer-wait: 1, 1\r\n", false),
            (
                "flashlink-offer-wait: 1\r\nFLASHLINK-OFFER-WAIT: 1\r\n",
                false,
            ),
        ] {
            let empty = format!("HTTP/1.1 204 No Content\r\n{headers}\r\n");
            let reply = read_signal_response(empty.as_bytes()).unwrap();
            assert_eq!(reply.can_wait, enabled);
            assert!(reply.body.is_none());
            let full = format!("HTTP/1.1 200 OK\r\n{headers}Content-Length: 2\r\n\r\n{{}}");
            let reply = read_signal_response(full.as_bytes()).unwrap();
            assert_eq!(reply.can_wait, enabled);
            assert_eq!(reply.body.unwrap(), b"{}");
        }
        let rejected = b"HTTP/1.1 401 Unauthorized\r\nFlashLink-Offer-Wait: 1\r\n\r\n";
        assert!(read_signal_response(&rejected[..]).is_err());
    }

    #[test]
    fn retiring_a_wait_cancels_a_connection_before_or_after_attach() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let retired = WaitSocket::default();
        retired.cancel();
        assert_eq!(
            retired.attach(&stream).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        let active = WaitSocket::default();
        active.attach(&stream).unwrap();
        active.cancel();
        active.cancel();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn exchange_rejects_duplicate_fields_before_transport_selection_or_verification() {
        for invalid in [
            r#"{"pairedQuicIceV1":true,"pairedQuicIceV1":false}"#,
            r#"{"base":47989,"\u0062ase":47989}"#,
            r#"{"sig":null,"sig":"signature"}"#,
            r#"{"clientTurnSupported":false,"clientTurnSupported":true}"#,
            r#"{"base":47989}{}"#,
            "[]",
        ] {
            assert!(exchange_object(invalid.as_bytes()).is_err());
        }
        let legacy = exchange_object(br#"{"base":47989}"#).unwrap();
        assert_eq!(legacy["base"], 47989);
        let current = exchange_object(br#"{"base":47989,"pairedQuicIceV1":true}"#).unwrap();
        assert_eq!(current["pairedQuicIceV1"], true);
    }

    #[test]
    fn service_capabilities_are_independent_and_read_in_one_response() {
        use flashlink_wan_signaling::ice;
        for (name, direct, ice, relay) in [
            (quic::CAPABILITY, true, false, false),
            (ice::CAPABILITY, false, true, false),
            (ice::TURN_CAPABILITY, false, false, true),
            (ice::ONLY_CAPABILITY, false, false, false),
        ] {
            let payload = format!(r#"{{"protocol":2,"capabilities":["{name}"]}}"#);
            assert_eq!(
                paired_capabilities(Ok(Some(payload.into_bytes()))).unwrap(),
                PairedCapabilities {
                    direct,
                    ice,
                    relay,
                    quic_only: name == ice::ONLY_CAPABILITY
                }
            );
        }
    }
    #[test]
    fn only_authenticated_legacy_capabilities_allow_an_old_poll() {
        let status = |n| transport_v2_capability(Err(io::Error::other(HttpStatus(n))));
        assert!(!status(404).unwrap());
        for n in [400, 401, 403, 409, 429, 500] {
            assert_eq!(http_status(&status(n).unwrap_err()), Some(n));
        }
        let check = |v: &str| transport_v2_capability(Ok(Some(v.as_bytes().to_vec())));
        assert!(!check(r#"{"protocol":2,"capabilities":["paired-transport-v1"]}"#).unwrap());
        assert!(
            check(r#"{"protocol":2,"capabilities":["future-1","paired-transport-v2"]}"#).unwrap()
        );
        for bad in [
            r#"{"protocol":1,"capabilities":["paired-transport-v2"]}"#,
            r#"{"protocol":2,"capabilities":["a","a"]}"#,
            r#"{"protocol":2,"capabilities":[true]}"#,
            r#"{"protocol":2,"capabilities":[],"capabilities":["paired-transport-v2"]}"#,
            "{}",
        ] {
            assert!(check(bad).is_err());
        }
        assert!(transport_v2_capability(Ok(None)).is_err());
        assert!(transport_v2_capability(Err(io::ErrorKind::PermissionDenied.into())).is_err());
        for line in ["invalid 404", "HTTP/1.1 0404", "HTTP/1.1 +404"] {
            let response = format!("{line}\r\n\r\n");
            assert!(transport_v2_capability(read_response_bytes(response.as_bytes())).is_err());
        }
    }

    #[test]
    fn interrupted_signaling_replies_are_transport_losses_not_bad_responses() {
        for reply in [
            "",
            "HTTP/1.1 20",
            "HTTP/1.1 204 No Content\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}",
        ] {
            let error = read_response_bytes(reply.as_bytes()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
            assert_eq!(failure_category(&error), "connection_lost");
        }
        let rejected =
            read_response_bytes(b"HTTP/1.1 401 Unauthorized\r\n\r\n".as_slice()).unwrap_err();
        assert_eq!(http_status(&rejected), Some(401));
    }

    #[test]
    fn built_in_endpoints_stay_out_of_ui_state_logs_and_diagnostics() {
        let dir = std::env::temp_dir().join(format!("flashlink-default-{}", std::process::id()));
        let (settings, server) = selected(&dir).unwrap();
        assert_eq!(settings.source, SignalSource::Default);
        let ui = serde_json::to_value(&settings).unwrap();
        assert!(ui.get("url").is_none());
        assert!(settings.profile.is_none());
        let raw = format!(
            "TLS {}:{} {} LAN=192.0.2.10:47989",
            server.host, server.port, server.stun
        );
        let error = io::Error::other(raw.clone());
        assert_eq!(failure_category(&error), "transport");
        let log = redact_builtin_endpoints(raw);
        assert!(!log.contains(&server.host));
        assert!(!log.contains(&server.stun));
        assert!(log.contains("LAN=192.0.2.10:47989"));
    }

    #[test]
    fn personal_profile_persists_independently_of_server_selection() {
        let dir = std::env::temp_dir().join(format!("flashlink-signaling-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let default = include_bytes!("../../../release/wan-service.json");
        let mut config: serde_json::Value = serde_json::from_slice(default).unwrap();
        config["url"] = "https://private.example:8543".into();
        config["stun"] = "stun:private.example:3578".into();
        let json = config.to_string();
        assert_eq!(SignalSettings::load(&dir).source, SignalSource::Default);
        SignalSettings::save(&dir, Some(&json), false).unwrap();
        let dormant = SignalSettings::load(&dir);
        assert_eq!(dormant.source, SignalSource::Default);
        assert!(dormant.url.is_none());
        let exported = dormant.profile.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&exported).unwrap(),
            config
        );
        SignalSettings::save(&dir, Some(&exported), true).unwrap();
        assert_eq!(
            SignalSettings::load(&dir).url.as_deref(),
            Some("https://private.example:8543")
        );
        let server = Coordinator::load(&dir).unwrap();
        assert_eq!(
            (server.host.as_str(), server.port),
            ("private.example", 8543)
        );
        assert_eq!(server.stun, "stun:private.example:3578");
        for (field, value) in [
            ("url", "http://private.example"),
            ("url", "https://user@private.example/x"),
            ("url", "https://private.example?token=secret"),
            ("stun", "stun:wrong/path"),
            ("certSha256", "abcd"),
            ("unexpected", "secret"),
        ] {
            let mut bad = config.clone();
            bad[field] = value.into();
            assert!(SignalSettings::save(&dir, Some(&bad.to_string()), true).is_err());
            assert_eq!(SignalSettings::load(&dir).source, SignalSource::Personal);
        }
        SignalSettings::save(&dir, None, false).unwrap();
        let restored = SignalSettings::load(&dir);
        assert_eq!(restored.source, SignalSource::Default);
        assert!(restored.url.is_none());
        assert_eq!(restored.profile, Some(exported));
        fs::write(dir.join(PROFILE), "{").unwrap();
        assert!(Coordinator::load(&dir).is_err());
        SignalSettings::save(&dir, None, false).unwrap();
        assert_eq!(SignalSettings::load(&dir).source, SignalSource::Default);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_turn_wrapper_only_delivers_the_signed_offer() {
        let offer = serde_json::json!({
            "op": "offer", "host": "", "client": "", "session": "session-1",
            "time": 3, "data": "sdp", "cert": "", "sig": ""
        });
        let turn = serde_json::json!({
            "host": "relay.example", "port": 3478, "username": "temporary",
            "password": "fixture", "relayOnly": false
        });
        for body in [
            offer.clone(),
            serde_json::json!({ "offer": offer, "turn": turn }),
        ] {
            let body = body.to_string();
            let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let response = read_response(wire.as_bytes()).unwrap().unwrap();
            assert_eq!(response.offer().session, "session-1");
        }
    }

    #[test]
    fn only_bad_request_can_trigger_a_legacy_poll() {
        assert!(legacy_poll_required(&io::Error::other(HttpStatus(400))));
        for status in [401, 403, 429, 500] {
            assert!(!legacy_poll_required(&io::Error::other(HttpStatus(status))));
        }
        assert!(!legacy_poll_required(&io::Error::other("TLS error")));
    }

    #[test]
    fn alternate_stun_is_optional_and_must_be_a_distinct_stun_endpoint() {
        let default = include_bytes!("../../../release/wan-service.json");
        assert!(Coordinator::from_profile(default)
            .unwrap()
            .stun_alternate
            .is_none());
        let mut config: serde_json::Value = serde_json::from_slice(default).unwrap();
        config["stun"] = "stun:primary.example".into();
        for alt in [
            "turn:other.example",
            "stun:PRIMARY.example:3478",
            "stun:other.example/extra",
            "stun:other.example:0",
            "stun:user@other.example",
            "stun:other.example:65536",
        ] {
            config["stunAlternate"] = alt.into();
            assert!(
                Coordinator::from_profile(&serde_json::to_vec(&config).unwrap()).is_err(),
                "{alt}"
            );
        }
        for alt in ["stun:other.example:3478", "stun:[2001:db8::1]:3479"] {
            config["stunAlternate"] = alt.into();
            let coordinator =
                Coordinator::from_profile(&serde_json::to_vec(&config).unwrap()).unwrap();
            assert_eq!(coordinator.stun_alternate.as_deref(), Some(alt));
        }
    }
}
