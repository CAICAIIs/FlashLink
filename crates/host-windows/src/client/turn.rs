//! Personal TURN/UDP relay configuration and streaming preferences for the Windows client.
//!
//! Credentials are used locally by QUIC or passed to the legacy bridge via a
//! short-lived session file. The coordinator and UI never receive the password.
use super::store::atomic_write;
use flashlink_host_core::ui_protocol::ClientResolutionMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const TURN_FILE: &str = "personal-turn.json";
pub(crate) const STREAM_FILE: &str = "stream-settings.json";
const MAX_CONFIG_BYTES: usize = 8 * 1024;

static CONFIG_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalTurnConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub relay_only: bool,
}

impl PersonalTurnConfig {
    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn to_public(&self) -> PersonalTurnPublic {
        PersonalTurnPublic {
            configured: true,
            address: self.address(),
            username: self.username.clone(),
            enabled: self.enabled,
            relay_only: self.relay_only,
        }
    }

    /// JSON payload consumed and deleted by `wan_bridge.exe` (`configure_turn`).
    pub fn to_bridge_json(&self) -> serde_json::Value {
        serde_json::json!({
            "host": self.host,
            "port": self.port,
            "username": self.username,
            "password": self.password,
            "relayOnly": self.relay_only,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_host(&self.host)?;
        if self.port == 0 {
            return Err("TURN 端口须在 1 至 65535 之间。".into());
        }
        validate_credential(&self.username, "用户名")?;
        validate_credential(&self.password, "密码")?;
        Ok(())
    }
}

pub use flashlink_host_core::ui_protocol::{ClientStreamSettings, PersonalTurnPublic};

pub fn parse_turn_address(input: &str) -> Result<(String, u16), String> {
    let invalid = || "请输入有效的 TURN/UDP 服务器地址，例如 turn.example.org:3478。".to_owned();
    let mut value = input.trim();
    if let Some(rest) = value.strip_prefix("turn:") {
        value = rest;
    }
    if let Some(rest) = value.strip_suffix("?transport=udp") {
        value = rest;
    }
    if value.is_empty()
        || value.len() > 261
        || value.contains('/')
        || value.contains('?')
        || value.contains('#')
        || value.contains('@')
        || value.contains('%')
        || value.chars().any(char::is_whitespace)
    {
        return Err(invalid());
    }

    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (addr, tail) = rest.split_once(']').ok_or_else(invalid)?;
        addr.parse::<Ipv6Addr>().map_err(|_| invalid())?;
        let port = if tail.is_empty() {
            3478
        } else {
            let port_str = tail.strip_prefix(':').ok_or_else(invalid)?;
            parse_port(port_str).ok_or_else(invalid)?
        };
        (addr.to_owned(), port)
    } else if value.matches(':').count() > 1 {
        // Bare IPv6 literal without port.
        value.parse::<Ipv6Addr>().map_err(|_| invalid())?;
        (value.to_owned(), 3478)
    } else if let Some((h, port_str)) = value.rsplit_once(':') {
        let port = parse_port(port_str).ok_or_else(invalid)?;
        (h.to_owned(), port)
    } else {
        (value.to_owned(), 3478)
    };

    validate_host(&host).map_err(|_| invalid())?;
    Ok((host, port))
}

fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = s.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

fn validate_host(host: &str) -> Result<(), String> {
    if host.is_empty()
        || host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.starts_with('-')
        || host.ends_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-'))
    {
        return Err("TURN 服务器主机名或 IP 格式无效。".into());
    }
    Ok(())
}

fn validate_credential(value: &str, label: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 255 || value.chars().any(char::is_control) {
        return Err(format!("请输入有效的 TURN {label}（1 至 255 字节，不含控制字符）。"));
    }
    Ok(())
}

pub struct ClientConfigStore {
    turn_path: PathBuf,
    stream_path: PathBuf,
}

impl ClientConfigStore {
    pub fn new(client_dir: &Path) -> Self {
        Self {
            turn_path: client_dir.join(TURN_FILE),
            stream_path: client_dir.join(STREAM_FILE),
        }
    }

    pub fn load_turn(&self) -> io::Result<Option<PersonalTurnConfig>> {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.load_turn_locked()
    }

    pub fn save_turn_input(
        &self,
        address: &str,
        username: &str,
        password: Option<&str>,
        enabled: bool,
        relay_only: bool,
    ) -> Result<PersonalTurnConfig, String> {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let existing = self.load_turn_locked().ok().flatten();
        let (host, port) = parse_turn_address(address)?;
        let username = username.trim().to_owned();
        let resolved_password = match password {
            Some(p) if !p.is_empty() => p.to_owned(),
            _ => existing
                .filter(|old| old.host.eq_ignore_ascii_case(&host) && old.port == port && old.username == username)
                .map(|c| c.password)
                .ok_or_else(|| "首次配置或更换服务器、用户名时，请输入 TURN 密码。".to_owned())?,
        };
        let config = PersonalTurnConfig {
            host,
            port,
            username,
            password: resolved_password,
            enabled,
            relay_only: enabled && relay_only,
        };
        config.validate()?;
        if let Some(parent) = self.turn_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?;
        atomic_write(&self.turn_path, &bytes).map_err(|e| e.to_string())?;
        Ok(config)
    }

    pub fn clear_turn(&self) -> io::Result<()> {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match fs::remove_file(&self.turn_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn load_stream_settings(&self) -> ClientStreamSettings {
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match fs::read(&self.stream_path) {
            Ok(bytes) if bytes.len() <= MAX_CONFIG_BYTES => {
                let mut settings = serde_json::from_slice::<ClientStreamSettings>(&bytes)
                    .ok()
                    .filter(|s| s.validate().is_ok())
                    .unwrap_or_default();
                // Older releases wrote the default dimensions even when the
                // user only changed the bitrate. Preserve other explicit sizes.
                if settings.resolution_mode == ClientResolutionMode::Legacy {
                    settings.resolution_mode = if (settings.width, settings.height) == (1920, 1080) {
                        ClientResolutionMode::Auto
                    } else {
                        ClientResolutionMode::Fixed
                    };
                }
                settings
            }
            _ => ClientStreamSettings::default(),
        }
    }

    pub fn save_stream_settings(
        &self,
        settings: ClientStreamSettings,
    ) -> Result<ClientStreamSettings, String> {
        settings.validate()?;
        let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(parent) = self.stream_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
        atomic_write(&self.stream_path, &bytes).map_err(|e| e.to_string())?;
        Ok(settings)
    }

    fn load_turn_locked(&self) -> io::Result<Option<PersonalTurnConfig>> {
        match fs::read(&self.turn_path) {
            Ok(bytes) => {
                if bytes.len() > MAX_CONFIG_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "TURN 配置文件过大",
                    ));
                }
                let config: PersonalTurnConfig = serde_json::from_slice(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                config
                    .validate()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                Ok(Some(config))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_turn_addresses_like_android() {
        assert_eq!(
            parse_turn_address("turn.example.org").unwrap(),
            ("turn.example.org".into(), 3478)
        );
        assert_eq!(
            parse_turn_address("turn:turn.example.org:5349?transport=udp").unwrap(),
            ("turn.example.org".into(), 5349)
        );
        assert_eq!(
            parse_turn_address("203.0.113.5:3478").unwrap(),
            ("203.0.113.5".into(), 3478)
        );
        assert_eq!(
            parse_turn_address("[2001:db8::1]:3479").unwrap(),
            ("2001:db8::1".into(), 3479)
        );
        for bad in [
            "",
            "turn://user@turn.example.org:3478",
            "turn.example.org:0",
            "turn.example.org:99999",
            "turn.example.org/path",
            "turn.example.org?transport=tcp",
            "user@turn.example.org:3478",
        ] {
            assert!(parse_turn_address(bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn turn_store_preserves_password_on_toggle_and_never_exposes_it_in_public_view() {
        let dir = std::env::temp_dir().join(format!("flashlink-turn-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = ClientConfigStore::new(&dir);
        assert!(store.load_turn().unwrap().is_none());

        let saved = store
            .save_turn_input("turn:relay.example.org:3478", "alice", Some("s3cr3t"), true, false)
            .unwrap();
        assert_eq!(saved.host, "relay.example.org");
        assert_eq!(saved.port, 3478);
        assert!(saved.enabled);
        assert!(!saved.relay_only);

        let public = saved.to_public();
        let public_json = serde_json::to_string(&public).unwrap();
        assert!(!public_json.contains("s3cr3t"));
        assert_eq!(public.address, "relay.example.org:3478");

        // Updating without password preserves the previously stored secret.
        let updated = store
            .save_turn_input("relay.example.org:3478", "alice", None, true, true)
            .unwrap();
        assert_eq!(updated.password, "s3cr3t");
        assert!(updated.relay_only);
        assert_eq!(updated.to_bridge_json()["relayOnly"], true);
        assert!(store.save_turn_input("other.example.org", "alice", None, true, false).is_err());
        assert!(store.save_turn_input("relay.example.org", "bob", None, true, false).is_err());

        // Disabling clears relay_only.
        let disabled = store
            .save_turn_input("relay.example.org:3478", "alice", None, false, true)
            .unwrap();
        assert!(!disabled.enabled);
        assert!(!disabled.relay_only);

        store.clear_turn().unwrap();
        assert!(store.load_turn().unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_settings_validate_and_cap_relay_bitrate() {
        let dir =
            std::env::temp_dir().join(format!("flashlink-stream-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = ClientConfigStore::new(&dir);
        let defaults = store.load_stream_settings();
        assert_eq!(defaults.resolution_mode, ClientResolutionMode::Auto);
        assert_eq!(defaults.effective_bitrate_kbps(false), 15000);
        assert_eq!(defaults.effective_bitrate_kbps(true), 6000);
        assert!(defaults.capture_system_keys);
        assert!(!defaults.compatibility_mode);

        let custom = ClientStreamSettings {
            resolution_mode: ClientResolutionMode::Fixed,
            width: 2560,
            height: 1440,
            fps: 120,
            bitrate_kbps: 30000,
            relay_bitrate_kbps: 8000,
            capture_system_keys: false,
            start_fullscreen: true,
            show_stats_hud: true,
            scale_mode: "fill".into(),
            compatibility_mode: true,
        };
        store.save_stream_settings(custom.clone()).unwrap();
        assert_eq!(store.load_stream_settings(), custom);
        assert_eq!(custom.effective_bitrate_kbps(true), 8000);
        fs::write(
            &store.stream_path,
            r#"{"width":1920,"height":1080,"fps":90}"#,
        )
        .unwrap();
        let migrated = store.load_stream_settings();
        assert_eq!(migrated.resolution_mode, ClientResolutionMode::Auto);
        assert_eq!(migrated.fps, 90);
        assert!(!migrated.compatibility_mode);
        fs::write(&store.stream_path, r#"{"width":2240,"height":1400}"#).unwrap();
        let legacy = store.load_stream_settings();
        assert_eq!(legacy.resolution_mode, ClientResolutionMode::Fixed);
        assert_eq!((legacy.width, legacy.height), (2240, 1400));
        for mode in ["smooth", "hd", "ultra"] {
            let json = format!(r#"{{"resolution_mode":"{mode}","width":1728,"height":1080}}"#);
            fs::write(&store.stream_path, json).unwrap();
            let previous = store.load_stream_settings();
            assert_eq!(previous.resolution_mode, ClientResolutionMode::Fixed);
            assert_eq!((previous.width, previous.height), (1728, 1080));
        }
        let manual_1080p = ClientStreamSettings {
            resolution_mode: ClientResolutionMode::Fixed,
            ..Default::default()
        };
        store.save_stream_settings(manual_1080p.clone()).unwrap();
        assert_eq!(store.load_stream_settings(), manual_1080p);
        let _ = fs::remove_dir_all(&dir);
    }
}
