//! Short, bounded signaling requests. Media and peer traffic never enter this connection.
use flashlink_wan_signaling::{fingerprint, Envelope};
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    url: String,
    stun: String,
    stun_alternate: Option<String>,
    cert_sha256: String,
    ca_pem: String,
}

pub struct Coordinator {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    pin: String,
    pub stun: String,
    pub stun_alternate: Option<String>,
}

// The outer response comes from the pinned coordinator. Only the inner envelope
// is signed by the client, and it is always verified before starting a bridge.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum OfferResponse {
    WithTurn { offer: Envelope, turn: TurnConfig },
    Plain(Envelope),
}

impl OfferResponse {
    pub fn parts(&self) -> (&Envelope, Option<&TurnConfig>) {
        match self {
            Self::WithTurn { offer, turn } => (offer, Some(turn)),
            Self::Plain(offer) => (offer, None),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnConfig {
    host: String,
    port: u16,
    username: String,
    password: String,
    relay_only: bool,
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

impl Coordinator {
    pub fn load() -> io::Result<Self> {
        let config = match std::env::var_os("FLASHLINK_WAN_CONFIG") {
            Some(path) => std::fs::read(path)?,
            None => include_bytes!(env!("FLASHLINK_EMBEDDED_WAN_CONFIG")).to_vec(),
        };
        Self::parse(&config)
    }

    fn parse(bytes: &[u8]) -> io::Result<Self> {
        let config: Config = serde_json::from_slice(bytes)?;
        let authority = config
            .url
            .strip_prefix("https://")
            .ok_or_else(|| io::Error::other("HTTPS required"))?
            .trim_end_matches('/');
        let (host, port) = endpoint(authority, 443)?;
        let primary = config
            .stun
            .strip_prefix("stun:")
            .ok_or_else(|| io::Error::other("invalid STUN endpoint"))?;
        let stun_alternate = config.stun_alternate.filter(|s| !s.is_empty());
        if let Some(alt) = &stun_alternate {
            let (other_host, other_port) = endpoint(
                alt.strip_prefix("stun:")
                    .ok_or_else(|| io::Error::other("invalid alternate STUN endpoint"))?,
                3478,
            )?;
            if let Ok((primary_host, primary_port)) = endpoint(primary, 3478) {
                if primary_host.eq_ignore_ascii_case(other_host) && primary_port == other_port {
                    return Err(io::Error::other("duplicate STUN endpoint"));
                }
            }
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
        Ok(Self {
            host: host.into(),
            port,
            tls: Arc::new(tls),
            pin: config.cert_sha256,
            stun: config.stun,
            stun_alternate,
        })
    }

    pub fn exchange(&self, request: &Envelope) -> io::Result<Option<OfferResponse>> {
        let time = Duration::from_secs(5);
        let address = (self.host.as_str(), self.port).to_socket_addrs()?;
        let socket = address
            .take(4)
            .find_map(|addr| TcpStream::connect_timeout(&addr, time).ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "coordinator unreachable")
            })?;
        socket.set_read_timeout(Some(time))?;
        socket.set_write_timeout(Some(time))?;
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
        let body = serde_json::to_vec(request)?;
        write!(conn, "POST /v2/exchange HTTP/1.1\r\nHost: {host}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", self.port, body.len())?;
        conn.write_all(&body)?;
        conn.flush()?;
        read_response(conn)
    }
}

fn read_response(stream: impl Read) -> io::Result<Option<OfferResponse>> {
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
            return Err(io::Error::other("incomplete signaling response"));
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
    let status = lines
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1));
    match status {
        Some("204") => Ok(None),
        Some("200") => {
            let size = lines
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .filter(|n| (1..=80 * 1024).contains(n))
                .ok_or_else(|| io::Error::other("invalid signaling response size"))?;
            let mut data = vec![0; size];
            reader.read_exact(&mut data)?;
            Ok(Some(serde_json::from_slice(&data)?))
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

#[derive(Debug)]
struct HttpStatus(u16);

impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "coordinator returned HTTP {}", self.0)
    }
}

impl std::error::Error for HttpStatus {}

pub fn legacy_poll_required(error: &io::Error) -> bool {
    matches!(
        error.get_ref().and_then(|e| e.downcast_ref::<HttpStatus>()),
        Some(HttpStatus(400 | 401))
    )
}

pub(super) fn failure_category(error: &io::Error) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_reads_legacy_offer_or_coordinator_turn_credentials() {
        let offer = serde_json::json!({
            "op": "offer", "host": "", "client": "", "session": "session-1",
            "time": 3, "data": "sdp", "cert": "", "sig": ""
        });
        let turn = serde_json::json!({
            "host": "relay.example", "port": 3478, "username": "temporary",
            "password": "fixture", "relayOnly": false
        });
        for (body, relayed) in [
            (offer.clone(), false),
            (serde_json::json!({ "offer": offer, "turn": turn }), true),
        ] {
            let body = body.to_string();
            let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let response = read_response(wire.as_bytes()).unwrap().unwrap();
            let (offer, config) = response.parts();
            assert_eq!(offer.session, "session-1");
            assert_eq!(
                config.map(|c| serde_json::to_value(c).unwrap()),
                relayed.then(|| turn.clone())
            );
        }
        assert!(legacy_poll_required(&io::Error::other(HttpStatus(401))));
        assert!(!legacy_poll_required(&io::Error::other(HttpStatus(429))));
    }

    #[test]
    fn alternate_stun_is_optional_and_must_be_a_distinct_stun_endpoint() {
        let default = include_bytes!("../../../release/wan-service.json");
        assert!(Coordinator::parse(default)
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
                Coordinator::parse(&serde_json::to_vec(&config).unwrap()).is_err(),
                "{alt}"
            );
        }
        for alt in ["stun:other.example:3478", "stun:[2001:db8::1]:3479"] {
            config["stunAlternate"] = alt.into();
            let coordinator = Coordinator::parse(&serde_json::to_vec(&config).unwrap()).unwrap();
            assert_eq!(coordinator.stun_alternate.as_deref(), Some(alt));
        }
    }
}
