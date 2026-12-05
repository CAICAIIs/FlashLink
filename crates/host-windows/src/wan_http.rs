//! Short, bounded signaling requests. Media and peer traffic never enter this connection.
use flashlink_wan_signaling::{fingerprint, Envelope};
use rustls::pki_types::{pem::PemObject, CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    url: String,
    stun: String,
    cert_sha256: String,
    ca_pem: String,
}

pub struct Coordinator {
    host: String,
    port: u16,
    tls: Arc<ClientConfig>,
    pin: String,
    pub stun: String,
}

impl Coordinator {
    pub fn load() -> io::Result<Self> {
        let config = match std::env::var_os("FLASHLINK_WAN_CONFIG") {
            Some(path) => std::fs::read(path)?,
            None => include_bytes!("../../../release/wan-service.json").to_vec(),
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
        let (host, port) = if let Some(ipv6) = authority.strip_prefix('[') {
            let (ip, tail) = ipv6
                .split_once(']')
                .ok_or_else(|| io::Error::other("invalid IPv6 authority"))?;
            ip.parse::<std::net::Ipv6Addr>().map_err(io::Error::other)?;
            let port = if tail.is_empty() {
                443
            } else {
                tail.strip_prefix(':')
                    .and_then(|p| p.parse().ok())
                    .ok_or_else(|| io::Error::other("invalid port"))?
            };
            (ip, port)
        } else {
            match authority.split_once(':') {
                Some((ip, port)) => (ip, port.parse::<u16>().map_err(io::Error::other)?),
                None => (authority, 443),
            }
        };
        ServerName::try_from(host).map_err(io::Error::other)?;
        if port == 0 || !config.stun.starts_with("stun:") {
            return Err(io::Error::other("invalid signaling or STUN endpoint"));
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
        })
    }

    pub fn exchange(&self, request: &Envelope) -> io::Result<Option<Envelope>> {
        let time = Duration::from_secs(5);
        let address = (self.host.as_str(), self.port).to_socket_addrs()?;
        let socket = address
            .take(4)
            .find_map(|addr| TcpStream::connect_timeout(&addr, time).ok())
            .ok_or_else(|| io::Error::other("coordinator unreachable"))?;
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

fn read_response(stream: impl Read) -> io::Result<Option<Envelope>> {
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
        _ => Err(io::Error::other(format!(
            "coordinator returned HTTP {}",
            status.unwrap_or("?")
        ))),
    }
}
