//! Checks run off the window thread. The service authorizes the final stop after rechecking streams.
use base64::{engine::general_purpose::STANDARD, Engine};
use flashlink_update::{
    windows_release, Asset, FEED_URL, MAX_FEED_BYTES, WINDOWS_BUILD, WINDOWS_VERSION,
};
use sha2::{Digest, Sha256};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, SystemTime},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

const NO_WINDOW: u32 = 0x08000000;
const INSTALL_SCRIPT: &str = include_str!("../assets/install-update.ps1");
const FETCH_SCRIPT: &str = include_str!("../assets/fetch-update.ps1");

fn system_dir() -> io::Result<PathBuf> {
    Ok(PathBuf::from(
        env::var_os("SystemRoot").ok_or_else(|| io::Error::other("找不到 Windows 系统目录"))?,
    )
    .join("System32"))
}

fn updates_dir() -> io::Result<PathBuf> {
    let dir = PathBuf::from(
        env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("找不到本机用户目录"))?,
    )
    .join("FlashLink")
    .join("Updates");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn check_due() -> bool {
    let Ok(dir) = updates_dir() else { return false };
    let stamp = dir.join("last-check");
    let recent = fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_some_and(|elapsed| elapsed < Duration::from_secs(86400));
    !recent && fs::write(stamp, []).is_ok()
}

pub(crate) fn fetch(url: &str, max: u64, output: &mut impl Write) -> io::Result<u64> {
    let mut child = powershell(FETCH_SCRIPT)?
        .env("FLASHLINK_FETCH_URL", url)
        .env(
            "FLASHLINK_FETCH_TIMEOUT_MS",
            if max <= MAX_FEED_BYTES as u64 {
                "25000"
            } else {
                "900000"
            },
        )
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut reader = child.stdout.take().unwrap().take(max + 1);
    let transferred = io::copy(&mut reader, output);
    drop(reader);
    if !matches!(&transferred, Ok(n) if *n <= max) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(transferred
            .err()
            .unwrap_or_else(|| io::Error::other("文件超过清单声明的长度")));
    }
    if !child.wait()?.success() {
        return Err(io::Error::other(
            "连接 GitHub Releases 失败，请检查网络或 Windows 代理设置后重试。",
        ));
    }
    transferred
}

struct Offer {
    version: String,
    notes: String,
    asset: Asset,
    single: bool,
}

fn check() -> Result<Option<Offer>, String> {
    let mut bytes = Vec::new();
    fetch(FEED_URL, MAX_FEED_BYTES as u64, &mut bytes).map_err(|e| e.to_string())?;
    let release = windows_release(&bytes)?;
    if release.build <= WINDOWS_BUILD {
        return Ok(None);
    }
    let single = crate::bundle::single_file().map_err(|e| e.to_string())?;
    if !single
        && !env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|dir| dir.join(crate::bundle::ENGINE_MEMBER)))
            .is_some_and(|p| p.is_file())
    {
        return Err("当前程序来自开发目录，请从官方发行页下载 Windows 正式包。".into());
    }
    Ok(Some(Offer {
        version: release.version,
        notes: release.notes,
        asset: if single { release.exe } else { release.zip },
        single,
    }))
}

struct Package {
    file: PathBuf,
    offer: Offer,
    handed_off: bool,
    install_lock: Option<fs::File>,
}

fn reserve_install(root: &Path) -> io::Result<fs::File> {
    if fs::symlink_metadata(root)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("安装目录是重解析点"));
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root.join("install.lock"))?;
    if lock.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("更新锁是重解析点"));
    }
    // A writable existing lock alone doesn't prove that we can stage the update beside the EXE.
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
    let probe = root.join(format!(
        ".flashlink-probe-{:032x}",
        u128::from_le_bytes(nonce)
    ));
    fs::create_dir(&probe)?;
    fs::remove_dir(probe)?;
    Ok(lock)
}
impl Drop for Package {
    fn drop(&mut self) {
        if !self.handed_off {
            let _ = fs::remove_file(&self.file);
        }
    }
}

struct Counted<W> {
    inner: W,
    done: Arc<AtomicU64>,
}
impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn download(offer: Offer, done: Arc<AtomicU64>) -> io::Result<Package> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let path = updates_dir()?.join(format!("package-{:032x}.tmp", u128::from_le_bytes(random)));
    let file = fs::File::create_new(&path)?;
    let package = Package {
        file: path,
        offer,
        handed_off: false,
        install_lock: None,
    };
    let asset = &package.offer.asset;
    let mut file = Counted { inner: file, done };
    let count = fetch(&asset.url, asset.size, &mut file)?;
    drop(file);
    let mut hasher = Sha256::new();
    io::copy(&mut fs::File::open(&package.file)?, &mut hasher)?;
    if count != asset.size || format!("{:x}", hasher.finalize()) != asset.sha256 {
        return Err(io::Error::other(
            "下载不完整或 SHA-256 校验失败，已取消更新。",
        ));
    }
    Ok(package)
}

enum Task {
    Checked(Result<Option<Offer>, String>),
    Downloaded(Result<Package, String>),
}

#[derive(PartialEq, Eq)]
enum Activity {
    Idle,
    Checking,
    Downloading,
}

pub struct Client {
    tx: mpsc::Sender<Task>,
    rx: mpsc::Receiver<Task>,
    activity: Activity,
    manual: bool,
    offer: Option<Offer>,
    asking: Option<Offer>,
    package: Option<Package>,
    done: Arc<AtomicU64>,
    total: u64,
}

/// Interaction raised by `poll`; the native UI shows MessageBoxes, the bridge forwards them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Info(String),
    Offer {
        from: String,
        version: String,
        notes: String,
    },
}

/// `Some(accept)` answers an offer at once; `None` defers it to `decide`.
pub trait Prompt {
    fn visible(&self) -> bool;
    fn show(&mut self, notice: Notice) -> Option<bool>;
}

struct Native(HWND);
impl Prompt for Native {
    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.0) != 0 && IsIconic(self.0) == 0 }
    }
    fn show(&mut self, notice: Notice) -> Option<bool> {
        Some(match notice {
            Notice::Info(text) => {
                message(self.0, &text, MB_OK);
                false
            }
            Notice::Offer {
                from,
                version,
                notes,
            } => {
                let body = format!(
                    "FlashLink {from} → {version}\r\n\r\n{notes}\r\n\r\n现在下载并在主机空闲时重启更新？"
                );
                message(self.0, &body, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES
            }
        })
    }
}

fn message(window: HWND, body: &str, style: MESSAGEBOX_STYLE) -> i32 {
    let text: Vec<_> = body.encode_utf16().chain([0]).collect();
    let title: Vec<_> = "FlashLink 更新".encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(window, text.as_ptr(), title.as_ptr(), style) }
}

impl Client {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut client = Self {
            tx,
            rx,
            activity: Activity::Idle,
            manual: false,
            offer: None,
            asking: None,
            package: None,
            done: Arc::new(AtomicU64::new(0)),
            total: 0,
        };
        if check_due() {
            client.check(false);
        }
        client
    }
    pub fn check(&mut self, manual: bool) {
        self.manual |= manual;
        if self.activity != Activity::Idle
            || self.offer.is_some()
            || self.asking.is_some()
            || self.package.is_some()
        {
            return;
        }
        self.activity = Activity::Checking;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(Task::Checked(check()));
        });
    }

    pub fn status(&self) -> &'static str {
        if self.package.is_some() {
            "已下载，等待主机空闲"
        } else if self.offer.is_some() || self.asking.is_some() {
            "有新版本可用"
        } else {
            match self.activity {
                Activity::Idle => "",
                Activity::Checking => "正在检查更新…",
                Activity::Downloading => "正在下载更新…",
            }
        }
    }

    /// Bytes downloaded and expected size while a package download is running.
    pub fn progress(&self) -> Option<(u64, u64)> {
        (self.activity == Activity::Downloading).then(|| {
            (
                self.done.load(Ordering::Relaxed).min(self.total),
                self.total,
            )
        })
    }

    pub fn cancel_handoff(&mut self) {
        self.package = None;
    }
    pub fn needs_idle(&self) -> bool {
        self.offer.is_some()
            || self.asking.is_some()
            || self.package.is_some()
            || self.activity == Activity::Downloading
    }
    pub fn retry_handoff(&mut self) {
        if let Some(package) = &mut self.package {
            package.install_lock = None;
        }
    }

    /// Answer an offer previously deferred by a `Prompt`.
    pub fn decide(&mut self, accept: bool) {
        let Some(offer) = self.asking.take() else {
            return;
        };
        if accept {
            self.start_download(offer);
        }
    }

    fn start_download(&mut self, offer: Offer) {
        self.activity = Activity::Downloading;
        self.total = offer.asset.size;
        self.done.store(0, Ordering::Relaxed);
        let (tx, done) = (self.tx.clone(), self.done.clone());
        thread::spawn(move || {
            let _ = tx.send(Task::Downloaded(
                download(offer, done).map_err(|e| e.to_string()),
            ));
        });
    }

    /// Return true once per idle transition to request an authoritative stop from the worker.
    pub fn poll(&mut self, window: HWND, idle: bool) -> bool {
        self.poll_with(&mut Native(window), idle)
    }

    pub fn poll_with(&mut self, prompt: &mut dyn Prompt, idle: bool) -> bool {
        for task in self.rx.try_iter().collect::<Vec<_>>() {
            self.activity = Activity::Idle;
            match task {
                Task::Checked(Ok(offer)) => {
                    self.offer = offer;
                    if self.offer.is_none() && self.manual {
                        prompt.show(Notice::Info(format!(
                            "当前 Windows 版本 {WINDOWS_VERSION} 已是最新版。"
                        )));
                    }
                }
                Task::Checked(Err(e)) if self.manual => {
                    prompt.show(Notice::Info(format!("检查更新失败：{e}")));
                }
                Task::Downloaded(Err(e)) => {
                    prompt.show(Notice::Info(format!("更新未完成：{e}")));
                }
                Task::Downloaded(Ok(package)) => {
                    self.package = Some(package);
                }
                _ => {}
            }
            if self.offer.is_none() {
                self.manual = false;
            }
        }
        if self.manual || (idle && prompt.visible()) {
            if let Some(offer) = self.offer.take() {
                self.manual = false;
                let notice = Notice::Offer {
                    from: WINDOWS_VERSION.into(),
                    version: offer.version.clone(),
                    notes: offer.notes.clone(),
                };
                match prompt.show(notice) {
                    Some(true) => self.start_download(offer),
                    Some(false) => {}
                    None => self.asking = Some(offer),
                }
            }
        }
        if !idle {
            self.retry_handoff();
            return false;
        }
        let Some(package) = &mut self.package else {
            return false;
        };
        if package.install_lock.is_some() {
            return false;
        }
        let lock = env::current_exe().and_then(|exe| {
            reserve_install(
                exe.parent()
                    .ok_or_else(|| io::Error::other("无法定位安装目录"))?,
            )
        });
        match lock {
            Ok(lock) => {
                package.install_lock = Some(lock);
                true
            }
            Err(error) => {
                self.package = None;
                prompt.show(Notice::Info(format!(
                    "当前安装目录无法开始更新：{error}。请检查目录写入权限及是否有其他更新正在运行。主机仍在运行。"
                )));
                false
            }
        }
    }

    pub fn launch(&mut self) -> io::Result<()> {
        let mut package = self
            .package
            .take()
            .ok_or_else(|| io::Error::other("更新包不可用"))?;
        installer(&env::current_exe()?)?
            .env("FLASHLINK_UPDATE_RECOVER", "0")
            .env("FLASHLINK_UPDATE_FILE", &package.file)
            .env("FLASHLINK_UPDATE_HASH", &package.offer.asset.sha256)
            .env(
                "FLASHLINK_UPDATE_SIZE",
                package.offer.asset.size.to_string(),
            )
            .env(
                "FLASHLINK_UPDATE_SINGLE",
                if package.offer.single { "1" } else { "0" },
            )
            .spawn()?;
        package.handed_off = true;
        Ok(())
    }
}

fn powershell(script: &str) -> io::Result<Command> {
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut command = Command::new(system_dir()?.join("WindowsPowerShell/v1.0/powershell.exe"));
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ])
        .env_remove("PSModulePath")
        .creation_flags(NO_WINDOW);
    Ok(command)
}

fn installer(target: &Path) -> io::Result<Command> {
    let args = env::args_os()
        .skip(1)
        .map(|a| quote_arg(&a.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    let mut command = powershell(INSTALL_SCRIPT)?;
    command
        .env_remove("FLASHLINK_UPDATE_BOOT")
        .env("FLASHLINK_UPDATE_PARENT", std::process::id().to_string())
        .env("FLASHLINK_UPDATE_ARGS", args)
        .env("FLASHLINK_UPDATE_TARGET", target);
    Ok(command)
}

pub fn recover_if_interrupted() -> io::Result<bool> {
    let exe = env::current_exe()?;
    if !exe
        .with_file_name(".flashlink-update.pending")
        .try_exists()?
        || env::var_os("FLASHLINK_UPDATE_BOOT").is_some()
    {
        return Ok(false);
    }
    installer(&exe)?
        .env("FLASHLINK_UPDATE_RECOVER", "1")
        .spawn()?;
    Ok(true)
}

// CommandLineToArgvW quoting, including backslashes before a quote or the closing delimiter.
fn quote_arg(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        let quote = c == '"';
        out.extend(std::iter::repeat_n(
            '\\',
            if quote { slashes * 2 + 1 } else { slashes },
        ));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// The install helper waits for this event before discarding its backups.
pub fn acknowledge_startup() {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE},
    };
    let Some(token) = env::var("FLASHLINK_UPDATE_BOOT").ok() else {
        return;
    };
    if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let name: Vec<_> = format!("Local\\FlashLinkUpdate-{token}")
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::time::Instant;

    #[test]
    fn checks_install_directory_and_reserves_it_before_requesting_shutdown() {
        let root = env::temp_dir().join(format!("flashlink-install-probe-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("install.lock");
        fs::create_dir(&path).unwrap();
        assert!(reserve_install(&root).is_err());
        fs::remove_dir(&path).unwrap();
        let reservation = reserve_install(&root).unwrap();
        assert!(reserve_install(&root).is_err());
        drop(reservation);
        drop(reserve_install(&root).unwrap());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn updater_tunnels_https_through_the_configured_proxy() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let script = format!(
            "& {{\n{FETCH_SCRIPT}\n}} -proxy ([Net.WebProxy]::new('http://{}'))",
            listener.local_addr().unwrap()
        );
        let mut child = powershell(&script)
            .unwrap()
            .env("FLASHLINK_FETCH_URL", "https://update.example.invalid/feed")
            .env("FLASHLINK_FETCH_TIMEOUT_MS", "5000")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut first_line = String::new();
        while Instant::now() < deadline && child.try_wait().unwrap().is_none() {
            if let Ok((mut socket, _)) = listener.accept() {
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                BufReader::new(&socket).read_line(&mut first_line).unwrap();
                socket.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!child.wait().unwrap().success());
        assert_eq!(
            first_line.trim(),
            "CONNECT update.example.invalid:443 HTTP/1.1"
        );
    }

    #[test]
    fn restart_preserves_windows_quoting_and_helper_fits_process_command_line() {
        assert_eq!(quote_arg(r"C:\state folder\"), "\"C:\\state folder\\\\\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert!(INSTALL_SCRIPT.encode_utf16().count().div_ceil(3) * 8 + 256 < 32767);
    }
}
