//! GameStream / Sunshine HTTP & mTLS client and FlashLink consent / pairing handshake.
use super::identity::{
    cert_fingerprint, extract_x509_signature, parse_cert_pem, verify_cert_sha256, ClientIdentity,
};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    pub hostname: String,
    pub unique_id: String,
    pub app_version: String,
    pub gfe_version: String,
    pub paired: bool,
    pub running_game_id: i32,
    pub https_port: u16,
    pub local_ip: Option<String>,
    pub external_ip: Option<String>,
    pub server_codec_mode_support: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub id: i32,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct LaunchResult {
    pub rtsp_session_url: String,
}

#[derive(Debug)]
pub enum GameStreamError {
    Unreachable(String),
    AuthRejected(u16, String),
    CertMismatch(String),
    PairingFailed(String),
    Protocol(String),
    Cancelled,
}

impl std::fmt::Display for GameStreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(s)
            | Self::CertMismatch(s)
            | Self::PairingFailed(s)
            | Self::Protocol(s) => f.write_str(s),
            Self::AuthRejected(code, msg) => write!(f, "HTTP {code}: {msg}"),
            Self::Cancelled => f.write_str("已取消"),
        }
    }
}

impl std::error::Error for GameStreamError {}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(buf)
}

pub fn random_hex(bytes_len: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes_len];
    getrandom::fill(&mut buf).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(hex_lower(&buf))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

pub fn hex_decode(input: &str) -> Result<Vec<u8>, GameStreamError> {
    let s = input.trim();
    if !s.is_ascii() || s.len() % 2 != 0 {
        return Err(GameStreamError::Protocol("十六进制字段长度无效".into()));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        let byte = u8::from_str_radix(&s[i..i + 2], 16)
            .map_err(|_| GameStreamError::Protocol("十六进制字段格式无效".into()))?;
        out.push(byte);
    }
    Ok(out)
}

pub fn confirmation_code(host_fingerprint: &str, pin: &str) -> String {
    let prefix = host_fingerprint[..12.min(host_fingerprint.len())].to_ascii_uppercase();
    if prefix.len() == 12 {
        format!(
            "{} {} {} {pin}",
            &prefix[..4],
            &prefix[4..8],
            &prefix[8..12]
        )
    } else {
        format!("{prefix} {pin}")
    }
}

/// Send FlashLink's first-time consent request over TLS (`base - 8`), pinned to the expected host fingerprint.
/// Returns the verified leaf certificate DER.
pub fn send_consent_request(
    identity: &ClientIdentity,
    host: &str,
    base_port: u16,
    expected_fingerprint: &str,
    token: &str,
    pin: &str,
    device_name: &str,
) -> Result<Vec<u8>, GameStreamError> {
    let consent_port = base_port
        .checked_sub(8)
        .ok_or_else(|| GameStreamError::Protocol("无效的串流端口".into()))?;
    let tls_cfg = identity
        .tls_config_pinned_fingerprint(expected_fingerprint.to_owned())
        .map_err(|e| GameStreamError::Protocol(e.to_string()))?;
    let socket = connect_tcp(host, consent_port, Duration::from_secs(4))?;
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;

    let server_name = ServerName::try_from("localhost").unwrap();
    let tls = ClientConnection::new(tls_cfg, server_name)
        .map_err(|e| GameStreamError::Protocol(e.to_string()))?;
    let mut conn = StreamOwned::new(tls, socket);
    while conn.conn.is_handshaking() {
        conn.conn
            .complete_io(&mut conn.sock)
            .map_err(|e| GameStreamError::CertMismatch(format!("主机证书校验失败：{e}")))?;
    }
    let leaf = conn
        .conn
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| c.as_ref().to_vec())
        .ok_or_else(|| GameStreamError::CertMismatch("主机未提供证书".into()))?;
    if cert_fingerprint(&leaf) != expected_fingerprint {
        return Err(GameStreamError::CertMismatch("主机证书指纹不匹配".into()));
    }

    let safe_name: String = device_name
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    let line = format!("FLASHLINK_PAIR/1 {token} {pin} {safe_name}\n");
    conn.write_all(line.as_bytes())
        .and_then(|_| conn.flush())
        .map_err(|e| GameStreamError::Unreachable(format!("发送授权请求失败：{e}")))?;

    let mut reply = [0u8; 3];
    conn.read_exact(&mut reply)
        .map_err(|e| GameStreamError::Unreachable(format!("读取授权回执失败：{e}")))?;
    if &reply != b"OK\n" {
        return Err(GameStreamError::PairingFailed(
            "电脑未接受配对请求，请稍后重试。".into(),
        ));
    }
    Ok(leaf)
}

pub struct GameStreamClient<'a> {
    identity: &'a ClientIdentity,
    request: Option<&'a flashlink_client::session::Request>,
    host: String,
    http_port: u16,
    https_port: u16,
    server_cert_der: Option<Vec<u8>>,
}

impl<'a> GameStreamClient<'a> {
    pub fn new(
        identity: &'a ClientIdentity,
        host: impl Into<String>,
        base_port: u16,
        server_cert_der: Option<Vec<u8>>,
    ) -> Self {
        Self {
            identity,
            request: None,
            host: host.into(),
            http_port: base_port,
            https_port: base_port.saturating_sub(5),
            server_cert_der,
        }
    }

    pub fn with_request(mut self, request: &'a flashlink_client::session::Request) -> Self {
        self.request = Some(request);
        self
    }

    pub fn set_server_cert(&mut self, cert_der: Vec<u8>) {
        self.server_cert_der = Some(cert_der);
    }

    pub fn server_info_http(&self, timeout: Duration) -> Result<ServerInfo, GameStreamError> {
        let xml = self.get_http("/serverinfo", "", timeout)?;
        parse_server_info(&xml, self.https_port)
    }

    pub fn server_info_https(&self, timeout: Duration) -> Result<ServerInfo, GameStreamError> {
        let xml = self.get_https("/serverinfo", "", timeout)?;
        parse_server_info(&xml, self.https_port)
    }

    /// Execute the full Moonlight Gen-7+ SHA-256 + AES-128-ECB pairing exchange against Sunshine.
    /// Calls `on_committed(&server_cert_der)` immediately after Step 4 (`clientpairingsecret`)
    /// is accepted by Sunshine so the caller can persist the recoverable paired-host record
    /// before Step 5 (`pairchallenge`) runs.
    pub fn pair(
        &mut self,
        pin: &str,
        pairing_token: &str,
        expected_server_cert: &[u8],
        cancel: &AtomicBool,
        reconnect_after_commit: bool,
        on_committed: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<Vec<u8>, GameStreamError> {
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }
        let devicename = format!("FlashLink-{pairing_token}");
        let salt = random_bytes::<16>().map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let aes_key = derive_pairing_aes_key(&salt, pin);

        // Step 1: Send salt + client PEM cert hex; Sunshine waits up to ~90s for user approval.
        let get_cert_query = format!(
            "devicename={devicename}&updateState=1&phrase=getservercert&salt={}&clientcert={}",
            hex_upper(&salt),
            hex_upper(self.identity.cert_pem())
        );
        let get_cert_xml = self.get_http_response(
            "/pair",
            &get_cert_query,
            Duration::from_secs(95),
            Some(cancel),
        )?;
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }
        if xml_tag(&get_cert_xml, "paired").as_deref() != Some("1") {
            return Err(GameStreamError::PairingFailed(
                "电脑未授权此连接，或确认已超时。".into(),
            ));
        }

        let plaincert_hex = xml_tag(&get_cert_xml, "plaincert").ok_or_else(|| {
            GameStreamError::PairingFailed("电脑正在处理其他配对请求，请稍后重试。".into())
        })?;
        if plaincert_hex.trim().is_empty() {
            return Err(GameStreamError::PairingFailed(
                "电脑正在处理其他配对请求，请稍后重试。".into(),
            ));
        }
        let server_cert_pem = hex_decode(&plaincert_hex)?;
        let server_cert_der = parse_cert_pem(&server_cert_pem)
            .map_err(|e| GameStreamError::CertMismatch(format!("无法解析主机证书：{e}")))?;
        if server_cert_der != expected_server_cert {
            return Err(GameStreamError::CertMismatch(
                "配对返回的主机证书与预期不符。".into(),
            ));
        }
        self.set_server_cert(server_cert_der.clone());

        // Step 2: Send encrypted random challenge.
        let random_challenge =
            random_bytes::<16>().map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let enc_challenge = aes_ecb_encrypt(&random_challenge, &aes_key);
        let ch_query = format!(
            "devicename={devicename}&updateState=1&clientchallenge={}",
            hex_upper(&enc_challenge)
        );
        let ch_xml = self.get_http("/pair", &ch_query, Duration::from_secs(15))?;
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }
        if xml_tag(&ch_xml, "paired").as_deref() != Some("1") {
            return Err(GameStreamError::PairingFailed("配对质询被拒绝。".into()));
        }
        let enc_server_resp = hex_decode(
            &xml_tag(&ch_xml, "challengeresponse")
                .ok_or_else(|| GameStreamError::Protocol("缺少 challengeresponse".into()))?,
        )?;
        let dec_server_resp = aes_ecb_decrypt(&enc_server_resp, &aes_key);
        if dec_server_resp.len() < 48 {
            return Err(GameStreamError::PairingFailed("主机质询应答长度异常。".into()));
        }
        let server_response = &dec_server_resp[..32];
        let server_challenge = &dec_server_resp[32..48];

        // Step 3: Reply with encrypted SHA-256(server_challenge || client_cert_sig || client_secret).
        let client_secret =
            random_bytes::<16>().map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let client_cert_sig = self
            .identity
            .cert_signature()
            .map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let mut resp_hasher = Sha256::new();
        resp_hasher.update(server_challenge);
        resp_hasher.update(&client_cert_sig);
        resp_hasher.update(client_secret);
        let client_resp_hash = resp_hasher.finalize();
        let enc_client_resp = aes_ecb_encrypt(&client_resp_hash, &aes_key);

        let sec_query = format!(
            "devicename={devicename}&updateState=1&serverchallengeresp={}",
            hex_upper(&enc_client_resp)
        );
        let sec_xml = self.get_http("/pair", &sec_query, Duration::from_secs(15))?;
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }
        if xml_tag(&sec_xml, "paired").as_deref() != Some("1") {
            return Err(GameStreamError::PairingFailed("主机未接受配对响应。".into()));
        }
        let server_secret_resp = hex_decode(
            &xml_tag(&sec_xml, "pairingsecret")
                .ok_or_else(|| GameStreamError::Protocol("缺少 pairingsecret".into()))?,
        )?;
        if server_secret_resp.len() <= 16 {
            return Err(GameStreamError::PairingFailed("主机签名秘密格式无效。".into()));
        }
        let server_secret = &server_secret_resp[..16];
        let server_signature = &server_secret_resp[16..];

        // Verify server signature over server_secret.
        if !verify_cert_sha256(&server_cert_der, server_secret, server_signature)
            .unwrap_or(false)
        {
            return Err(GameStreamError::CertMismatch("主机配对签名验证失败。".into()));
        }

        // Verify server knew the PIN.
        let server_cert_sig = extract_x509_signature(&server_cert_der)
            .map_err(|e| GameStreamError::CertMismatch(e.to_string()))?;
        let mut check_hasher = Sha256::new();
        check_hasher.update(random_challenge);
        check_hasher.update(&server_cert_sig);
        check_hasher.update(server_secret);
        if check_hasher.finalize().as_slice() != server_response {
            return Err(GameStreamError::PairingFailed("验证码不匹配，请重新配对。".into()));
        }

        // Final cancellation check before Step 4 (clientpairingsecret), which is the
        // commit point where Sunshine persists this client's certificate (Sunshine's
        // GameStream HTTP/HTTPS servers do not expose an /unpair route).
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }

        // Step 4: Send our signed client_secret. Sunshine persists this client's
        // certificate as soon as it accepts this request, so immediately notify
        // `on_committed` to save the recoverable local paired-host record before
        // running Step 5 (HTTPS mTLS pairchallenge).
        let mut client_pairing_secret = Vec::with_capacity(16 + 256);
        client_pairing_secret.extend_from_slice(&client_secret);
        client_pairing_secret.extend_from_slice(&self.identity.sign_sha256(&client_secret));
        let final_query = format!(
            "devicename={devicename}&updateState=1&clientpairingsecret={}",
            hex_upper(&client_pairing_secret)
        );
        let final_xml = self.get_http("/pair", &final_query, Duration::from_secs(15))?;
        if xml_tag(&final_xml, "paired").as_deref() != Some("1") {
            return Err(GameStreamError::PairingFailed("主机拒绝客户端配对凭证。".into()));
        }

        on_committed(&server_cert_der).map_err(GameStreamError::Protocol)?;
        if cancel.load(Ordering::Acquire) {
            return Err(GameStreamError::Cancelled);
        }

        if reconnect_after_commit {
            // The WAN client verifies PairStatus over a fresh pinned, authenticated bridge.
            return Ok(server_cert_der);
        }
        // Step 5: Complete HTTPS mTLS pairchallenge to verify the newly paired certificate.
        let challenge_query = format!("devicename={devicename}&updateState=1&phrase=pairchallenge");
        let challenge_xml = self.get_https("/pair", &challenge_query, Duration::from_secs(15))?;
        if xml_tag(&challenge_xml, "paired").as_deref() != Some("1") {
            return Err(GameStreamError::PairingFailed("配对确认握手失败。".into()));
        }

        Ok(server_cert_der)
    }

    pub fn app_list(&self) -> Result<Vec<AppEntry>, GameStreamError> {
        let xml = self.get_https("/applist", "", Duration::from_secs(10))?;
        Ok(parse_app_list(&xml))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn launch_or_resume(
        &self,
        resume: bool,
        app_id: i32,
        width: u32,
        height: u32,
        fps: u32,
        rikey: &[u8; 16],
        rikey_id: u32,
        play_local_audio: bool,
        port_offset: i32,
    ) -> Result<LaunchResult, GameStreamError> {
        let verb = if resume { "/resume" } else { "/launch" };
        let query = format!(
            "appid={app_id}&mode={width}x{height}x{fps}&additionalStates=1&sops=0&rikey={}&rikeyid={rikey_id}&localAudioPlayMode={}&surroundAudioInfo=196610&remoteControllersBitmap=0&gcmap=0&gcpersist=0&corever=1",
            hex_upper(rikey),
            if play_local_audio { 1 } else { 0 }
        );
        let xml = self.get_https(verb, &query, Duration::from_secs(30))?;
        let key = if resume { "resume" } else { "gamesession" };
        if xml_tag(&xml, key).as_deref() == Some("0") {
            return Err(GameStreamError::Protocol("主机拒绝启动桌面串流会话。".into()));
        }
        let rtsp_session_url = rtsp_session_url(&xml, &self.host, self.http_port, port_offset)?;
        Ok(LaunchResult { rtsp_session_url })
    }

    #[allow(dead_code)]
    pub fn cancel(&self) -> Result<(), GameStreamError> {
        let _ = self.get_https("/cancel", "", Duration::from_secs(5))?;
        Ok(())
    }

    fn build_path(&self, endpoint: &str, extra_query: &str) -> Result<String, GameStreamError> {
        let req_uuid = random_hex(16).map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let mut path = format!(
            "{endpoint}?uniqueid={}&uuid={req_uuid}",
            self.identity.unique_id()
        );
        if !extra_query.is_empty() {
            path.push('&');
            path.push_str(extra_query);
        }
        Ok(path)
    }

    fn get_http(
        &self,
        endpoint: &str,
        extra_query: &str,
        timeout: Duration,
    ) -> Result<String, GameStreamError> {
        self.get_http_response(endpoint, extra_query, timeout, None)
    }

    fn get_http_response(
        &self,
        endpoint: &str,
        extra_query: &str,
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<String, GameStreamError> {
        let path = self.build_path(endpoint, extra_query)?;
        let mut stream = connect_tcp(&self.host, self.http_port, timeout.min(Duration::from_secs(4)))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
        let host_hdr = format_host_header(&self.host, self.http_port);
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"
        )
        .and_then(|_| stream.flush())
        .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
        if let Some(cancel) = cancel {
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
            let result = read_http_xml_response(PairingReader {
                stream,
                cancel,
                deadline: Instant::now() + timeout,
            });
            if cancel.load(Ordering::Acquire) {
                return Err(GameStreamError::Cancelled);
            }
            return result;
        }
        read_http_xml_response(stream)
    }

    fn get_https(
        &self,
        endpoint: &str,
        extra_query: &str,
        timeout: Duration,
    ) -> Result<String, GameStreamError> {
        let server_cert = self
            .server_cert_der
            .clone()
            .ok_or_else(|| GameStreamError::CertMismatch("缺少已配对主机证书".into()))?;
        let tls_cfg = self
            .identity
            .tls_config_pinned(server_cert, true)
            .map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let path = self.build_path(endpoint, extra_query)?;
        let socket = connect_tcp(
            &self.host,
            self.https_port,
            timeout.min(Duration::from_secs(4)),
        )?;
        // Interrupt only this socket, never the host's other RTSP sessions.
        let _pending = if let Some(request) = self.request {
            let handle = socket.try_clone().map_err(http_io_error)?;
            Some(
                request
                    .pending(move || {
                        let _ = handle.shutdown(std::net::Shutdown::Both);
                    })
                    .map_err(|_| GameStreamError::Cancelled)?,
            )
        } else {
            None
        };
        // The shorter cached-address probes only bound TCP connect. Once a
        // peer answers, keep the original TLS/serverinfo read budget on VPNs.
        socket
            .set_read_timeout(Some(timeout.max(Duration::from_secs(3))))
            .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| GameStreamError::Unreachable(e.to_string()))?;
        let server_name = ServerName::try_from("localhost").unwrap();
        let tls = ClientConnection::new(tls_cfg, server_name)
            .map_err(|e| GameStreamError::Protocol(e.to_string()))?;
        let mut conn = StreamOwned::new(tls, socket);
        while conn.conn.is_handshaking() {
            conn.conn
                .complete_io(&mut conn.sock)
                .map_err(http_io_error)?;
        }
        let host_hdr = format_host_header(&self.host, self.https_port);
        write!(
            conn,
            "GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"
        )
        .and_then(|_| conn.flush())
        .map_err(http_io_error)?;
        read_http_xml_response(conn)
    }
}

fn format_host_header(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, GameStreamError> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| GameStreamError::Unreachable(format!("无法解析地址 {host}：{e}")))?
        .take(4)
        .collect();
    if addrs.is_empty() {
        return Err(GameStreamError::Unreachable(format!("无法解析地址 {host}")));
    }
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => return Ok(s),
            Err(e) => last_err = Some(e),
        }
    }
    Err(GameStreamError::Unreachable(format!(
        "无法连接 {host}:{port}：{}",
        last_err.map_or_else(|| "超时".into(), |e| e.to_string())
    )))
}

struct PairingReader<'a> {
    stream: TcpStream,
    cancel: &'a AtomicBool,
    deadline: Instant,
}

impl Read for PairingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !self.cancel.load(Ordering::Acquire) && Instant::now() < self.deadline {
            match self.stream.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue
                }
                result => return result,
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, "配对等待已结束"))
    }
}

// In TLS 1.3 a peer can reject the client certificate on the first response
// read. Classify rustls errors consistently across handshake, write and read.
fn http_io_error(error: io::Error) -> GameStreamError {
    use rustls::{AlertDescription as Alert, Error as TlsError};
    match error.get_ref().and_then(|e| e.downcast_ref::<TlsError>()) {
        Some(TlsError::InvalidCertificate(_) | TlsError::NoCertificatesPresented) => {
            GameStreamError::CertMismatch(format!("主机证书校验失败：{error}"))
        }
        Some(TlsError::AlertReceived(
            Alert::AccessDenied
            | Alert::BadCertificate
            | Alert::CertificateRequired
            | Alert::CertificateRevoked
            | Alert::CertificateExpired
            | Alert::CertificateUnknown
            | Alert::UnsupportedCertificate
            | Alert::UnknownCA,
        )) => GameStreamError::AuthRejected(401, format!("主机拒绝客户端证书：{error}")),
        Some(_) => GameStreamError::Protocol(format!("TLS 协议错误：{error}")),
        None => GameStreamError::Unreachable(error.to_string()),
    }
}

fn http_line(reader: &mut impl BufRead) -> Result<String, GameStreamError> {
    let mut line = String::new();
    reader
        .take(8193)
        .read_line(&mut line)
        .map_err(http_io_error)?;
    if line.len() > 8192 || !line.ends_with('\n') {
        return Err(GameStreamError::Protocol("HTTP 响应行无效或过长".into()));
    }
    Ok(line)
}

fn read_http_xml_response(stream: impl Read) -> Result<String, GameStreamError> {
    let mut reader = BufReader::new(stream);
    let status_line = http_line(&mut reader)?;
    let http_code = status_line
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| GameStreamError::Protocol("HTTP 响应状态行无效".into()))?;
    if http_code == 401 || http_code == 403 {
        return Err(GameStreamError::AuthRejected(
            http_code,
            "设备授权已失效或被主机拒绝".into(),
        ));
    }

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut header_bytes = status_line.len();
    loop {
        let line = http_line(&mut reader)?;
        header_bytes += line.len();
        if header_bytes > 65536 {
            return Err(GameStreamError::Protocol("HTTP 响应头过大".into()));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }

    let body_bytes = if chunked {
        read_chunked(&mut reader)?
    } else if let Some(len) = content_length {
        if len > 2 * 1024 * 1024 {
            return Err(GameStreamError::Protocol("响应体过大".into()));
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).map_err(http_io_error)?;
        buf
    } else {
        let mut buf = Vec::new();
        reader
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map_err(http_io_error)?;
        if buf.len() > 2 * 1024 * 1024 {
            return Err(GameStreamError::Protocol("响应体过大".into()));
        }
        buf
    };

    if http_code != 200 {
        return Err(GameStreamError::Protocol(format!("主机返回 HTTP {http_code}")));
    }

    let xml = String::from_utf8(body_bytes)
        .map_err(|_| GameStreamError::Protocol("主机返回的 XML 编码无效".into()))?;
    if let Some((status_code, status_msg)) = xml_root_status(&xml) {
        if status_code == 401 || status_code == 403 {
            return Err(GameStreamError::AuthRejected(status_code as u16, status_msg));
        }
        if status_code != 200 {
            return Err(GameStreamError::Protocol(format!(
                "主机返回错误 ({status_code}): {status_msg}"
            )));
        }
    }
    Ok(xml)
}

fn read_chunked(reader: &mut impl BufRead) -> Result<Vec<u8>, GameStreamError> {
    let mut out = Vec::new();
    loop {
        let line = http_line(reader)?;
        let size_str = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| GameStreamError::Protocol("chunked 长度无效".into()))?;
        if size == 0 {
            break;
        }
        if size > 2 * 1024 * 1024 - out.len() {
            return Err(GameStreamError::Protocol("chunked 响应过大".into()));
        }
        let start = out.len();
        out.resize(start + size, 0);
        reader
            .read_exact(&mut out[start..])
            .map_err(http_io_error)?;
        let mut crlf = [0u8; 2];
        if reader.read_exact(&mut crlf).is_err() || crlf != *b"\r\n" {
            return Err(GameStreamError::Protocol("chunked 分隔符无效".into()));
        }
    }
    Ok(out)
}

pub fn derive_pairing_aes_key(salt: &[u8], pin: &str) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(pin.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key
}

pub fn aes_ecb_encrypt(input: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let rounded = (input.len() + 15) & !15;
    let mut buf = vec![0u8; rounded];
    buf[..input.len()].copy_from_slice(input);
    for chunk in buf.chunks_exact_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    buf
}

pub fn aes_ecb_decrypt(input: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let rounded = (input.len() + 15) & !15;
    let mut buf = vec![0u8; rounded];
    buf[..input.len()].copy_from_slice(input);
    for chunk in buf.chunks_exact_mut(16) {
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
    }
    buf
}

fn xml_root_status(xml: &str) -> Option<(i64, String)> {
    let start = xml.find("<root")?;
    let end = xml[start..].find('>')? + start;
    let tag = &xml[start..end];
    let code = xml_attr(tag, "status_code")?.parse::<i64>().ok()?;
    let msg = xml_attr(tag, "status_message").unwrap_or_default();
    Some((code, msg))
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let pos = tag.find(&needle)? + needle.len();
    let end = tag[pos..].find('"')? + pos;
    Some(xml_unescape(&tag[pos..end]))
}

pub fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml_unescape(&xml[start..end]))
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn rtsp_session_url(
    xml: &str,
    host: &str,
    local_base: u16,
    port_offset: i32,
) -> Result<String, GameStreamError> {
    if let Some(url) = xml_tag(xml, "sessionUrl0").filter(|url| !url.trim().is_empty()) {
        return Ok(url);
    }
    // The player applies local_base - remote_base to the RTSP port once.
    // Keep the fallback in the same remote port space as a host-supplied URL.
    let port = i64::from(local_base) - i64::from(port_offset) + 21;
    if !(1024..=65535).contains(&port) {
        return Err(GameStreamError::Protocol("主机 RTSP 端口无效".into()));
    }
    Ok(format!("rtsp://{host}:{port}"))
}

fn parse_server_info(xml: &str, default_https: u16) -> Result<ServerInfo, GameStreamError> {
    let unique_id = xml_tag(xml, "uniqueid")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GameStreamError::Protocol("主机 serverinfo 缺少 uniqueid".into()))?;
    let hostname = xml_tag(xml, "hostname")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Windows 电脑".into());
    let app_version = xml_tag(xml, "appversion").unwrap_or_else(|| "7.1.431.-1".into());
    let gfe_version = xml_tag(xml, "GfeVersion").unwrap_or_else(|| "3.23.0.74".into());
    let paired = xml_tag(xml, "PairStatus").as_deref() == Some("1");
    let running_game_id = xml_tag(xml, "currentgame")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    let https_port = xml_tag(xml, "HttpsPort")
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(default_https);
    let local_ip = xml_tag(xml, "LocalIP").filter(|s| !s.is_empty());
    let external_ip = xml_tag(xml, "ExternalIP").filter(|s| !s.is_empty());
    let server_codec_mode_support = xml_tag(xml, "ServerCodecModeSupport")
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0x03);
    Ok(ServerInfo {
        hostname,
        unique_id,
        app_version,
        gfe_version,
        paired,
        running_game_id,
        https_port,
        local_ip,
        external_ip,
        server_codec_mode_support,
    })
}

pub fn parse_app_list(xml: &str) -> Vec<AppEntry> {
    let mut apps = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<App>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</App>") else {
            break;
        };
        let block = &after[..end];
        if let (Some(id_s), Some(title)) = (xml_tag(block, "ID"), xml_tag(block, "AppTitle")) {
            if let Ok(id) = id_s.trim().parse::<i32>() {
                apps.push(AppEntry { id, title });
            }
        }
        rest = &after[end + 6..];
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtsp_fallback_keeps_remote_port_until_the_player_maps_it() {
        let host = "127.0.0.1";
        for (local, remote) in [(47989, 47989), (51000, 47989), (51000, 56000)] {
            let offset = i32::from(local) - remote;
            for xml in ["<root/>", "<sessionUrl0> </sessionUrl0>"] {
                assert_eq!(
                    rtsp_session_url(xml, host, local, offset).unwrap(),
                    format!("rtsp://{host}:{}", remote + 21)
                );
            }
        }
        let url = "rtspenc://192.168.1.8:48010/session";
        let xml = format!("<sessionUrl0>{url}</sessionUrl0>");
        assert_eq!(rtsp_session_url(&xml, host, 51000, 3011).unwrap(), url);
        assert!(rtsp_session_url("<root/>", host, 51000, -14515).is_err());
    }

    #[test]
    fn cancelling_during_consent_wait_releases_the_connection() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                let mut reader = PairingReader {
                    stream, cancel: &cancel, deadline: Instant::now() + Duration::from_secs(10),
                };
                reader.read(&mut [0; 1])
            });
            std::thread::sleep(Duration::from_millis(100));
            let start = Instant::now();
            cancel.store(true, Ordering::Release);
            assert!(task.join().unwrap().is_err());
            assert!(start.elapsed() < Duration::from_secs(2));
        });
    }

    #[test]
    fn a_late_tls_or_http_rejection_is_not_a_transport_loss() {
        struct Rejected;
        impl Read for Rejected {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    rustls::Error::AlertReceived(rustls::AlertDescription::AccessDenied),
                ))
            }
        }
        assert!(matches!(
            read_http_xml_response(Rejected),
            Err(GameStreamError::AuthRejected(..))
        ));
        for status in [401, 403] {
            let response = format!("HTTP/1.1 {status} Denied\r\n");
            assert!(matches!(
                read_http_xml_response(response.as_bytes()),
                Err(GameStreamError::AuthRejected(code, _)) if code == status
            ));
        }
        let bad_cert = rustls::Error::InvalidCertificate(rustls::CertificateError::BadSignature);
        assert!(matches!(
            http_io_error(io::Error::new(io::ErrorKind::InvalidData, bad_cert)),
            GameStreamError::CertMismatch(_)
        ));
        assert!(matches!(
            http_io_error(io::ErrorKind::ConnectionReset.into()),
            GameStreamError::Unreachable(_)
        ));
    }

    #[test]
    fn reads_chunked_and_fixed_length_http_responses() {
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ntest\r\n0\r\n\r\n";
        assert_eq!(read_http_xml_response(&chunked[..]).unwrap(), "test");
        let fixed = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest";
        assert_eq!(read_http_xml_response(&fixed[..]).unwrap(), "test");
    }

    #[test]
    fn aes_ecb_round_trip_and_xml_parsing() {
        let key = derive_pairing_aes_key(b"0123456789abcdef", "1234");
        let plain = [7u8; 32];
        let enc = aes_ecb_encrypt(&plain, &key);
        assert_eq!(enc.len(), 32);
        assert_eq!(aes_ecb_decrypt(&enc, &key), plain);

        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>MyPC</hostname>
  <appversion>7.1.431.-1</appversion>
  <uniqueid>0123456789ABCDEF</uniqueid>
  <PairStatus>1</PairStatus>
  <currentgame>0</currentgame>
  <HttpsPort>47984</HttpsPort>
</root>"#;
        let info = parse_server_info(xml, 47984).unwrap();
        assert_eq!(info.hostname, "MyPC");
        assert!(info.paired);
        assert_eq!(info.https_port, 47984);

        let apps = parse_app_list(
            "<root status_code=\"200\"><App><ID>881448767</ID><AppTitle>Desktop</AppTitle></App></root>",
        );
        assert_eq!(
            apps,
            vec![AppEntry {
                id: 881448767,
                title: "Desktop".into()
            }]
        );
    }
}
