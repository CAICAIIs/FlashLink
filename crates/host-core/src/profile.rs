use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENGINE_NAME: &str = "FlashLink";
pub const AUTOMATIC_PORTS: &[u16] = &[47989, 49000, 49100, 49200];
const APPS: &str = r#"{"env":{},"apps":[{"name":"Desktop","image-path":"desktop.png"}]}"#;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub sunshine: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub port: Option<u16>,
}

pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut options = Options::default();
    while let Some(key) = args.next() {
        let key = key.to_str().ok_or("invalid argument")?;
        match key {
            "-h" | "--help" => return Ok(None),
            "--sunshine" | "--state-dir" | "--port" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {key}"))?;
                if value.is_empty() {
                    return Err(format!("empty value for {key}"));
                }
                match key {
                    "--sunshine" => options.sunshine = Some(value.into()),
                    "--state-dir" => options.state_dir = Some(value.into()),
                    _ => {
                        let port = value
                            .to_str()
                            .and_then(|s| s.parse::<u16>().ok())
                            .filter(|port| (1032..=65514).contains(port))
                            .ok_or("--port must be between 1032 and 65514")?;
                        options.port = Some(port);
                    }
                }
            }
            _ => return Err(format!("unknown argument {key}; try --help")),
        }
    }
    Ok(Some(options))
}

pub fn select_port(
    requested: Option<u16>,
    check: impl Fn(u16) -> Result<(), String>,
) -> Result<u16, String> {
    if let Some(port) = requested {
        check(port)?;
        return Ok(port);
    }
    let mut conflicts = Vec::new();
    for &base in AUTOMATIC_PORTS {
        match check(base) {
            Ok(()) => return Ok(base),
            Err(error) => conflicts.push(error),
        }
    }
    Err(format!(
        "找不到可用的串流端口组。\n{}",
        conflicts.join("\n")
    ))
}

pub fn check_ports(base: u16) -> Result<(), String> {
    let message = |protocol: &str, port, e: io::Error| format!("无法绑定 {protocol} {port}：{e}");
    for port in [base - 8, base - 5, base, base + 1, base + 21] {
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|e| message("TCP", port, e))?;
    }
    for port in [base + 9, base + 10, base + 11] {
        if port == crate::lan::DISCOVERY_PORT {
            return Err(format!("UDP {port} 已预留给 FlashLink 设备发现。"));
        }
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).map_err(|e| message("UDP", port, e))?;
    }
    Ok(())
}

pub fn local_connection(port: u16) -> io::Result<TcpStream> {
    TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(250),
    )
}

pub fn ready(base: u16) -> io::Result<bool> {
    let mut stream = local_connection(base)?;
    stream.set_read_timeout(Some(Duration::from_millis(300)))?;
    stream.set_write_timeout(Some(Duration::from_millis(300)))?;
    stream.write_all(b"GET /serverinfo HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut body = String::new();
    stream.take(32 * 1024).read_to_string(&mut body)?;
    Ok(
        body.contains(&format!("<hostname>{ENGINE_NAME}</hostname>"))
            && local_connection(base + 1).is_ok(),
    )
}

pub fn lan_address() -> Option<String> {
    // Connecting a datagram socket selects the default route without sending a packet.
    let socket = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

pub fn log_note(path: &Path) -> String {
    let mut details = String::new();
    if let Ok(mut file) = fs::File::open(path) {
        let len = file.metadata().map(|s| s.len()).unwrap_or(0);
        let _ = file.seek(SeekFrom::Start(len.saturating_sub(8192)));
        let mut bytes = Vec::new();
        let _ = file.take(8192).read_to_end(&mut bytes);
        if let Some(line) = String::from_utf8_lossy(&bytes)
            .lines()
            .rev()
            .find(|line| line.contains("Fatal:") || line.contains("Error:"))
        {
            details = line.chars().take(230).collect();
        }
    }
    format!("{details}\n日志：{}", path.display())
}

pub fn check_legacy_recovery(engine_dir: &Path, program_data: Option<&Path>) -> Result<(), String> {
    // An unpatched developer-supplied engine may restore another instance's display/NVIDIA state.
    let display = engine_dir.join("config").join("display_device.state");
    let gpu = program_data.map(|dir| dir.join("Sunshine").join("nvprefs_undo.json"));
    for path in std::iter::once(display).chain(gpu) {
        if path
            .try_exists()
            .map_err(|e| format!("cannot check {}: {e}", path.display()))?
        {
            return Err(format!(
                "手动指定的串流引擎可能会使用已有的 Sunshine 恢复文件 {}。请使用 FlashLink 随包提供的引擎。",
                path.display()
            ));
        }
    }
    Ok(())
}

pub struct Profile {
    pub config: PathBuf,
    pub log: PathBuf,
    pub auth: PathBuf,
    pub paired_devices: PathBuf,
    pub overrides: Vec<String>,
    _lock: ProfileLock,
}

struct ProfileLock(File);

impl Drop for ProfileLock {
    fn drop(&mut self) {
        // A concurrent fork can keep the underlying open file description alive
        // until exec. Release ownership when the host ends, not on the last close.
        let _ = self.0.unlock();
    }
}

impl Profile {
    fn lock(directory: &Path) -> io::Result<ProfileLock> {
        fs::create_dir_all(directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("flashlink-demo.lock"))?;
        lock.try_lock().map_err(|e| {
            io::Error::other(format!("无法锁定主机配置目录 {}：{e}", directory.display()))
        })?;
        Ok(ProfileLock(lock))
    }

    // Port selection or package verification can fail before the engine opens its log.
    pub fn record_host_error(directory: &Path, error: &str) -> io::Result<()> {
        let _lock = Self::lock(directory)?;
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("flashlink-sunshine.log"))?;
        writeln!(log, "[FlashLink] Error: {error}")
    }

    /// Sunshine opens its output with truncation. Keep the most recent log that actually
    /// contained a stream, including across screen lock and automatic engine restart. Moving the
    /// file leaves only one copy and preserves its timestamp for the local diagnostics collector.
    pub fn remember_stream_log(&self) {
        use std::io::{BufRead, BufReader};
        let Ok(log) = File::open(&self.log) else {
            return;
        };
        let active = BufReader::new(log)
            .split(b'\n')
            .map_while(Result::ok)
            .any(|line| {
                line.windows(b": Info: CLIENT CONNECTED".len())
                    .any(|s| s == b": Info: CLIENT CONNECTED")
            });
        if active {
            let _ = fs::rename(
                &self.log,
                self.log.with_file_name("flashlink-sunshine-previous.log"),
            );
        }
    }

    /// `gamepad` reflects whether Windows can currently attach a virtual gamepad; Sunshine
    /// otherwise keeps accepting keyboard and mouse input and ignores client gamepads.
    pub fn prepare(directory: &Path, port: u16, gamepad: bool) -> io::Result<Self> {
        let controller = if gamepad {
            "controller=enabled"
        } else {
            "controller=disabled"
        };
        Self::prepare_with_overrides(
            directory,
            port,
            &[
                "install_steam_audio_drivers=disabled",
                controller,
                // ViGEmBus needs no license and hides Virtual HID Driver prompts; it is also the
                // only backend the host can prepare, so keep the engine pinned to it.
                "gamepad_driver=vigembus",
                "dd_configuration_option=disabled",
                // Sunshine otherwise adjusts the machine's NVIDIA OpenGL/Vulkan swapchain policy.
                "nvenc_opengl_vulkan_on_dxgi=disabled",
            ],
        )
    }

    /// Prepare a Sunshine profile with platform-specific extra overrides.
    pub fn prepare_with_overrides(
        directory: &Path,
        port: u16,
        extra_overrides: &[&str],
    ) -> io::Result<Self> {
        let directory = std::path::absolute(directory)?;
        let root = directory.to_str().ok_or_else(|| invalid_path(&directory))?;
        // Sunshine treats '#' as a comment, and '=' in its config filename as a CLI setting.
        if root.contains(['#', '=', '\r', '\n']) {
            return Err(invalid_path(&directory));
        }
        let lock = Self::lock(&directory)?;
        // Keep the profile filenames shared with earlier versions and the same instance lock.
        let config = directory.join("flashlink-demo.conf");
        let auth = directory.join("flashlink-gui-auth.json");
        let log = directory.join("flashlink-sunshine.log");
        create_if_missing(
            &config,
            b"# FlashLink managed profile. The launcher supplies per-run settings.\n",
        )?;
        create_if_missing(&directory.join("flashlink-apps.json"), APPS.as_bytes())?;

        let paired_devices = directory.join("flashlink-state.json");
        let mut overrides = vec![
            format!("port={port}"),
            format!("sunshine_name={ENGINE_NAME}"),
            format!("credentials_file={}", auth.display()),
            format!("file_state={}", paired_devices.display()),
            if crate::lan::dual_stack_socket().is_ok() {
                "address_family=both"
            } else {
                "address_family=ipv4"
            }
            .to_owned(),
            "origin_web_ui_allowed=pc".to_string(),
            "lan_encryption_mode=2".to_string(),
            "wan_encryption_mode=2".to_string(),
            "upnp=disabled".to_string(),
        ];
        overrides.extend(extra_overrides.iter().map(|s| (*s).to_owned()));
        // Sunshine resolves relative paths under its installation directory's config folder.
        // Keep state, identity and credentials under the current user's profile directory.
        for (key, name) in [
            ("file_apps", "flashlink-apps.json"),
            ("pkey", "flashlink-key.pem"),
            ("cert", "flashlink-cert.pem"),
            ("log_path", "flashlink-sunshine.log"),
        ] {
            overrides.push(format!("{key}={}", directory.join(name).display()));
        }
        Ok(Self {
            config,
            log,
            auth,
            paired_devices,
            overrides,
            _lock: lock,
        })
    }
}

fn create_if_missing(path: &Path, contents: &[u8]) -> io::Result<()> {
    match File::create_new(path) {
        Ok(mut file) => file.write_all(contents),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn invalid_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "Sunshine needs a Unicode profile path without '#', '=', or line breaks: {}",
            path.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn profile_unlock_does_not_wait_for_an_inherited_descriptor() {
        let dir = std::env::temp_dir().join(format!("flashlink-lock-{}", std::process::id()));
        let guard = Profile::lock(&dir).unwrap();
        // Like a concurrent fork before exec, dup retains the open file description.
        let inherited = guard.0.try_clone().unwrap();
        assert!(Profile::lock(&dir).is_err());
        drop(guard);
        let next = Profile::lock(&dir).unwrap();
        drop(inherited);
        assert!(Profile::lock(&dir).is_err());
        drop(next);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restart_retains_last_stream_diagnostics_without_overwriting_with_idle_startup() {
        let dir =
            std::env::temp_dir().join(format!("flashlink-log-restart-{}", std::process::id()));
        let profile = Profile::prepare(&dir, 47989, false).unwrap();
        let sample = b"[time]: Info: CLIENT CONNECTED\n[time]: Info: Opus initialized: 48 kHz\n";
        fs::write(&profile.log, sample).unwrap();
        profile.remember_stream_log();
        assert!(!profile.log.exists());
        fs::write(&profile.log, b"[time]: Info: idle\n").unwrap();
        profile.remember_stream_log();
        assert_eq!(
            fs::read(dir.join("flashlink-sunshine-previous.log")).unwrap(),
            sample
        );
        drop(profile);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_uses_local_state_and_preserves_pairing_across_runs() {
        let root = std::env::temp_dir().join(format!(
            "flashlink-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let profile = Profile::prepare(&root, 47989, true).unwrap();
        assert!(profile.config.is_file());
        assert!(profile.overrides.contains(&"controller=enabled".to_owned()));
        assert!(profile
            .overrides
            .contains(&"gamepad_driver=vigembus".to_owned()));
        assert!(profile
            .overrides
            .contains(&format!("credentials_file={}", profile.auth.display())));
        assert_eq!(profile.log, root.join("flashlink-sunshine.log"));
        assert!(profile
            .overrides
            .contains(&"lan_encryption_mode=2".to_owned()));
        assert!(profile
            .overrides
            .contains(&"origin_web_ui_allowed=pc".to_owned()));
        assert!(profile.overrides.contains(&format!(
            "file_state={}",
            root.join("flashlink-state.json").display()
        )));
        assert!(Profile::prepare(&root, 49000, false).is_err());
        assert!(Profile::record_host_error(&root, "other instance").is_err());
        fs::write(root.join("flashlink-state.json"), b"paired-device").unwrap();
        drop(profile);
        Profile::record_host_error(&root, "TCP 49000").unwrap();
        assert!(fs::read_to_string(root.join("flashlink-sunshine.log"))
            .unwrap()
            .contains("TCP 49000"));
        drop(Profile::prepare(&root, 47989, false).unwrap());
        assert_eq!(
            fs::read(root.join("flashlink-state.json")).unwrap(),
            b"paired-device"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn leaves_upstream_recovery_files_to_the_instance_that_created_them() {
        let root = std::env::temp_dir().join(format!("flashlink-recovery-{}", std::process::id()));
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(root.join("Sunshine")).unwrap();
        assert!(check_legacy_recovery(&root, Some(&root)).is_ok());
        for file in ["config/display_device.state", "Sunshine/nvprefs_undo.json"] {
            let path = root.join(file);
            std::fs::write(&path, b"original settings").unwrap();
            assert!(check_legacy_recovery(&root, Some(&root)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"original settings");
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn occupied_ports_fall_back_only_when_the_port_was_automatic() {
        let occupied = |base| Err(format!("TCP {base}"));
        let free_at_49000 = |base| {
            if base == 49000 {
                Ok(())
            } else {
                occupied(base)
            }
        };
        assert_eq!(select_port(None, free_at_49000), Ok(49000));
        assert_eq!(
            select_port(Some(47989), free_at_49000),
            Err("TCP 47989".into())
        );
        let message = select_port(None, occupied).unwrap_err();
        for port in AUTOMATIC_PORTS {
            assert!(message.contains(&format!("TCP {port}")));
        }
    }

    #[test]
    fn validates_every_port_offset_and_preserves_paths_with_spaces() {
        let args = [
            "--sunshine",
            "C:/Program Files/Sunshine/sunshine.exe",
            "--port",
            "65514",
        ];
        let opts = parse_args(args.map(OsString::from)).unwrap().unwrap();
        assert_eq!(opts.port, Some(65514));
        assert_eq!(opts.sunshine, Some(PathBuf::from(args[1])));
        for invalid in ["0", "1028", "65515", "x"] {
            assert!(parse_args(["--port", invalid].map(OsString::from)).is_err());
        }
    }
}
