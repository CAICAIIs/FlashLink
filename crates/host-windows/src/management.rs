use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::json;
#[cfg(any(windows, target_os = "macos"))]
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(any(target_os = "macos", all(not(windows), test)))]
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
#[cfg(any(target_os = "macos", all(not(windows), test)))]
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
#[cfg(target_os = "macos")]
use rustls::pki_types::pem::PemObject;
#[cfg(any(target_os = "macos", all(not(windows), test)))]
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};

pub struct Credentials {
    pub authorization: String,
}

impl Credentials {
    pub fn create(path: &Path) -> Result<Self, String> {
        let mut random = [0u8; 48];
        getrandom::fill(&mut random).map_err(|e| format!("生成本机管理密钥失败：{e}"))?;
        let password = STANDARD.encode(&random[..32]);
        let salt = STANDARD.encode(&random[32..]);
        let username = "flashlink";
        let contents = json!({
            "username": username,
            "salt": salt,
            "password": sunshine_hash(&password, &salt),
        });
        fs::write(path, contents.to_string()).map_err(|e| format!("无法写入管理身份文件：{e}"))?;
        Ok(Self {
            authorization: format!(
                "Basic {}",
                STANDARD.encode(format!("{username}:{password}"))
            ),
        })
    }
}

fn sunshine_hash(password: &str, salt: &str) -> String {
    // Upstream uses util::hex(crypto::hash(password + salt)), whose default is reverse byte order.
    let digest = Sha256::digest([password.as_bytes(), salt.as_bytes()].concat());
    digest.iter().rev().map(|b| format!("{b:02X}")).collect()
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(serde::Deserialize)]
pub struct Pending {
    pub id: String,
    pub address: std::net::IpAddr,
    pub name: String,
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(serde::Deserialize)]
pub struct PairedDevice {
    pub uuid: String,
    pub name: String,
    pub enabled: bool,
}

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaSession {
    pub owner: [u8; 32],
    pub id: u32,
    // Upper bound on the start instant: includes the loopback response time and millisecond rounding.
    pub started_by: std::time::Instant,
}

#[cfg(windows)]
#[derive(serde::Deserialize)]
struct CaptureDisplay {
    id: String,
    name: String,
}

#[cfg(windows)]
#[derive(serde::Deserialize)]
struct CaptureDisplays {
    current: String,
    displays: Vec<CaptureDisplay>,
}

#[cfg(windows)]
impl CaptureDisplays {
    fn wire(self) -> Result<String, String> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        if !(1..=32).contains(&self.displays.len()) {
            return Err("没有可选显示器".into());
        }
        let mut lines = String::new();
        let mut current = "-".to_owned();
        for (i, display) in self.displays.iter().enumerate() {
            let id = URL_SAFE_NO_PAD.encode(display.id.as_bytes());
            if id.is_empty() || id.len() > 128 {
                return Err("显示器标识无效".into());
            }
            if self.current == display.id {
                current = id.clone();
            }
            let mut name = crate::lan::display_name(&display.name);
            if name.is_empty() {
                name = format!("显示器 {}", i + 1);
            }
            lines.push_str(&format!("{id} {name}\n"));
        }
        Ok(format!(
            "DISPLAYS/1 OK {current} {}\n{lines}",
            self.displays.len()
        ))
    }
}

#[cfg(all(windows, test))]
#[test]
fn capture_display_list_encodes_ids_and_limits_names_to_one_wire_line() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let id = "{first-display}";
    let encoded = URL_SAFE_NO_PAD.encode(id);
    let displays = || {
        vec![
            CaptureDisplay {
                id: id.into(),
                name: "外接\n屏\u{202e}".into(),
            },
            CaptureDisplay {
                id: "x".into(),
                name: "".into(),
            },
        ]
    };
    let wire = CaptureDisplays {
        current: id.into(),
        displays: displays(),
    }
    .wire()
    .unwrap();
    assert_eq!(
        wire,
        format!("DISPLAYS/1 OK {encoded} 2\n{encoded} 外接屏\neA 显示器 2\n")
    );
    let detached = CaptureDisplays {
        current: "gone".into(),
        displays: displays(),
    }
    .wire()
    .unwrap();
    assert!(detached.starts_with("DISPLAYS/1 OK - 2\n"));
    assert!(CaptureDisplays {
        current: String::new(),
        displays: Vec::new()
    }
    .wire()
    .is_err());
}

#[cfg(any(target_os = "macos", all(not(windows), test)))]
#[derive(Debug)]
struct PinnedCertVerifier(Vec<u8>);

#[cfg(any(target_os = "macos", all(not(windows), test)))]
impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if end_entity.as_ref() == self.0.as_slice() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            signature,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            signature,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub struct Api {
    port: u16,
    authorization: String,
    #[cfg(windows)]
    cert_der: Vec<u8>,
    #[cfg(windows)]
    tls: native_tls::TlsConnector,
    #[cfg(not(windows))]
    tls: Arc<rustls::ClientConfig>,
}

#[cfg(any(windows, target_os = "macos"))]
fn write_request(
    stream: &mut impl std::io::Write,
    method: &str,
    path: &str,
    port: u16,
    authorization: &str,
    body: Value,
) -> Result<(), String> {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    write!(stream,"{method} {path} HTTP/1.0\r\nHost: localhost:{port}\r\nAuthorization: {authorization}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())
}

#[cfg(any(windows, target_os = "macos"))]
fn read_json_response(stream: impl std::io::Read) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Read};
    let mut reader = BufReader::new(stream.take(96 * 1024));
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let status = line.split_whitespace().nth(1).unwrap_or("?");
    if status != "200" {
        return Err(format!("本机 Sunshine 管理接口返回 HTTP {status}"));
    }
    let mut length = None;
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("管理接口响应中断".into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("Content-Length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let len = length
        .filter(|v| *v <= 64 * 1024)
        .ok_or("管理接口响应长度异常")?;
    let mut json = vec![0; len];
    reader.read_exact(&mut json).map_err(|e| e.to_string())?;
    serde_json::from_slice(&json).map_err(|e| e.to_string())
}

#[cfg(any(windows, target_os = "macos"))]
impl Api {
    pub fn pending(&self) -> Result<Vec<Pending>, String> {
        #[derive(serde::Deserialize)]
        struct Response {
            pairings: Vec<Pending>,
        }
        let response: Response =
            serde_json::from_value(self.request("GET", "/api/pin", Value::Null)?)
                .map_err(|e| e.to_string())?;
        Ok(response.pairings)
    }

    pub fn respond(&self, id: &str, allow: Option<(&str, &str)>) -> Result<bool, String> {
        let result = match allow {
            Some((pin, name)) => self.request(
                "POST",
                "/api/pin",
                json!({"pairing_id":id,"pin":pin,"name":name}),
            )?,
            None => self.request("DELETE", "/api/pin", json!({"pairing_id":id}))?,
        };
        result["status"]
            .as_bool()
            .ok_or_else(|| "本机引擎未确认配对结果".into())
    }

    pub fn devices(&self) -> Result<Vec<PairedDevice>, String> {
        #[derive(serde::Deserialize)]
        struct List {
            named_certs: Vec<PairedDevice>,
        }
        let list: List =
            serde_json::from_value(self.request("GET", "/api/clients/list", Value::Null)?)
                .map_err(|e| e.to_string())?;
        Ok(list.named_certs)
    }

    pub fn revoke(&self, uuid: &str) -> Result<(), String> {
        // Disabling also terminates a live stream for this certificate. Unpairing alone
        // need not terminate it when other devices are still paired.
        if self.request(
            "POST",
            "/api/clients/update",
            json!({"uuid":uuid,"enabled":false}),
        )?["status"]
            != true
        {
            return Err("设备已变更，请重新打开设备列表。".into());
        }
        if self.request("POST", "/api/clients/unpair", json!({"uuid":uuid}))?["status"] != true {
            return Err("设备已禁用，请刷新列表后重试移除。".into());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Api {
    pub fn new(base: u16, cert_path: &Path, creds: Credentials) -> Result<Self, String> {
        let pem = fs::read(cert_path).map_err(|e| format!("读取本机证书失败：{e}"))?;
        let cert = native_tls::Certificate::from_pem(&pem).map_err(|e| e.to_string())?;
        // Sunshine's self-signed GameStream certificate does not name localhost. The exact
        // leaf DER is verified on each established channel before any HTTP data leaves it.
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            port: base + 1,
            authorization: creds.authorization,
            cert_der: cert.to_der().map_err(|e| e.to_string())?,
            tls,
        })
    }

    fn request(&self, method: &str, path: &'static str, body: Value) -> Result<Value, String> {
        let timeout = std::time::Duration::from_secs(if method == "POST" { 12 } else { 3 });
        self.request_with_timeout(method, path, body, timeout)
    }

    fn request_with_timeout(
        &self,
        method: &str,
        path: &'static str,
        body: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        use std::io::Write;
        use std::net::{Ipv4Addr, SocketAddr, TcpStream};
        use std::time::Duration;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        let timeout = Some(timeout);
        stream
            .set_read_timeout(timeout)
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(timeout)
            .map_err(|e| e.to_string())?;
        let mut stream = self
            .tls
            .connect("localhost", stream)
            .map_err(|e| e.to_string())?;
        let peer = stream
            .peer_certificate()
            .map_err(|e| e.to_string())?
            .ok_or("本地引擎未提供证书")?;
        if peer.to_der().map_err(|e| e.to_string())? != self.cert_der {
            return Err("本地端口的证书与此 FlashLink 主机不符".to_string());
        }
        write_request(
            &mut stream,
            method,
            path,
            self.port,
            &self.authorization,
            body,
        )?;
        stream.flush().map_err(|e| e.to_string())?;
        read_json_response(stream)
    }

    pub fn media_sessions(&self) -> Result<Vec<MediaSession>, String> {
        use rustls::pki_types::{pem::PemObject, CertificateDer};
        use std::time::{Duration, Instant};
        #[derive(serde::Deserialize)]
        struct Active {
            cert: String,
            id: u32,
            age_ms: u64,
        }
        let response = self.request("GET", "/api/clients/list", Value::Null)?;
        let sessions: Vec<Active> = serde_json::from_value(
            response
                .get("active_sessions")
                .ok_or("请更新 Windows 串流引擎以支持多设备防窥。")?
                .clone(),
        )
        .map_err(|_| "主机返回的串流会话无效。")?;
        let now = Instant::now();
        sessions
            .into_iter()
            .map(|s| {
                let cert =
                    CertificateDer::from_pem_slice(s.cert.as_bytes()).map_err(|e| e.to_string())?;
                let started_by = now
                    .checked_sub(Duration::from_millis(s.age_ms))
                    .ok_or("主机返回的串流时长无效。")?;
                Ok(MediaSession {
                    owner: Sha256::digest(cert.as_ref()).into(),
                    id: s.id,
                    started_by,
                })
            })
            .collect()
    }

    pub fn displays(
        &self,
        session: u32,
        selection: Option<&str>,
        deadline: std::time::Instant,
    ) -> Result<String, String> {
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let mut body = json!({"session": session});
        if let Some(encoded) = selection {
            let raw = URL_SAFE_NO_PAD
                .decode(encoded)
                .map_err(|_| "显示器标识无效")?;
            body["id"] = String::from_utf8(raw).map_err(|_| "显示器标识无效")?.into();
        }
        let remaining = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or("请求已过期")?;
        let result =
            self.request_with_timeout("POST", "/api/flashlink/displays", body, remaining)?;
        let list: CaptureDisplays = serde_json::from_value(result).map_err(|e| e.to_string())?;
        list.wire()
    }
}

#[cfg(target_os = "macos")]
impl Api {
    pub fn new(base: u16, cert_path: &Path, creds: Credentials) -> Result<Self, String> {
        let pem = fs::read(cert_path).map_err(|e| format!("读取本机证书失败：{e}"))?;
        let cert = CertificateDer::from_pem_slice(&pem).map_err(|e| e.to_string())?;
        // Sunshine's self-signed GameStream certificate does not name localhost. Pin the exact
        // leaf DER so no HTTP data leaves a channel to any other local certificate.
        let tls = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier(cert.as_ref().to_vec())))
            .with_no_client_auth();
        Ok(Self {
            port: base + 1,
            authorization: creds.authorization,
            tls: Arc::new(tls),
        })
    }

    fn request(&self, method: &str, path: &'static str, body: Value) -> Result<Value, String> {
        let timeout = std::time::Duration::from_secs(if method == "POST" { 12 } else { 3 });
        self.request_with_timeout(method, path, body, timeout)
    }

    fn request_with_timeout(
        &self,
        method: &str,
        path: &'static str,
        body: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        use std::io::Write;
        use std::net::{Ipv4Addr, SocketAddr, TcpStream};
        use std::time::Duration;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let stream = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        let timeout = Some(timeout);
        stream
            .set_read_timeout(timeout)
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(timeout)
            .map_err(|e| e.to_string())?;
        let name = ServerName::try_from("localhost").map_err(|e| e.to_string())?;
        let conn = rustls::ClientConnection::new(self.tls.clone(), name)
            .map_err(|e| e.to_string())?;
        let mut stream = rustls::StreamOwned::new(conn, stream);
        while stream.conn.is_handshaking() {
            stream
                .conn
                .complete_io(&mut stream.sock)
                .map_err(|e| e.to_string())?;
        }
        write_request(
            &mut stream,
            method,
            path,
            self.port,
            &self.authorization,
            body,
        )?;
        stream.flush().map_err(|e| e.to_string())?;
        read_json_response(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_are_rotated_without_keeping_the_password_on_disk() {
        let path =
            std::env::temp_dir().join(format!("flashlink-auth-test-{}.json", std::process::id()));
        let first = Credentials::create(&path).unwrap();
        let second = Credentials::create(&path).unwrap();
        assert_ne!(first.authorization, second.authorization);
        let basic = STANDARD
            .decode(second.authorization.strip_prefix("Basic ").unwrap())
            .unwrap();
        let basic = String::from_utf8(basic).unwrap();
        let (_, password) = basic.split_once(':').unwrap();
        let file = fs::read_to_string(&path).unwrap();
        fs::remove_file(path).unwrap();
        let auth: serde_json::Value = serde_json::from_str(&file).unwrap();
        assert_eq!(
            auth["password"],
            sunshine_hash(password, auth["salt"].as_str().unwrap())
        );
        assert!(!file.contains(password));
    }

    #[test]
    fn reverse_sha256_is_the_format_used_by_sunshine() {
        assert_eq!(
            sunshine_hash("ab", "c"),
            "AD1500F261FF10B49C7A1796A36103B02322AE5DDE404141EACF018FBF1678BA"
        );
    }

    #[test]
    #[cfg(not(windows))]
    fn pinned_verifier_accepts_only_the_exact_leaf_certificate() {
        let leaf = CertificateDer::from(vec![1, 2, 3]);
        let other = CertificateDer::from(vec![4, 5, 6]);
        let verifier = PinnedCertVerifier(leaf.as_ref().to_vec());
        let name = ServerName::try_from("localhost").unwrap();
        assert!(verifier
            .verify_server_cert(&leaf, &[], &name, &[], UnixTime::now())
            .is_ok());
        let error = verifier
            .verify_server_cert(&other, &[], &name, &[], UnixTime::now())
            .unwrap_err();
        assert!(matches!(
            error,
            Error::InvalidCertificate(CertificateError::UnknownIssuer)
        ));
    }
}
