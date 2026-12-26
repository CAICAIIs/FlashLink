//! The downloadable GUI executable has the verified engine ZIP, a text notice and a fixed
//! footer after the PE image. The Windows loader ignores the overlay; no external installer runs.
use sha2::{Digest, Sha256};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command},
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

const MAGIC: &[u8; 16] = b"FLASHLINK-PACK-1";
// Only bundle.py pins an embedded engine. A developer can supply an explicit path.
const ZIP_HASH: &str = match option_env!("FLASHLINK_ENGINE_ZIP_SHA256") {
    Some(value) => value,
    None => "",
};
const EXE_HASH: &str = match option_env!("FLASHLINK_ENGINE_EXE_SHA256") {
    Some(value) => value,
    None => "",
};
pub const ENGINE_MEMBER: &str = "Sunshine/FlashLinkStream.exe";
pub(crate) const STREAM_INSTALLER: &str = "Sunshine/tools/flashlink-stream-runtime.msi";
pub(crate) const MSI_HASH: Option<&str> = option_env!("FLASHLINK_STREAM_RUNTIME_SHA256");
const BRIDGE_HASH: Option<&str> = option_env!("FLASHLINK_WAN_EXE_SHA256");
// Only unpackaged developer builds may supply a bridge without a pinned hash.
pub(crate) const LEGACY_BRIDGE_ENABLED: bool =
    !cfg!(feature = "no-legacy-bridge") && (ZIP_HASH.is_empty() || BRIDGE_HASH.is_some());

pub struct Engine {
    pub path: PathBuf,
    pub isolated: bool,
}

struct Bundle {
    file: fs::File,
    zip_offset: u64,
    zip_len: u64,
    notice_len: u64,
}
impl Bundle {
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let mut file = fs::File::open(path)?;
        let total = file.metadata()?.len();
        if total < 32 {
            return Ok(None);
        }
        file.seek(SeekFrom::End(-32))?;
        let mut footer = [0; 32];
        file.read_exact(&mut footer)?;
        if &footer[16..] != MAGIC {
            return Ok(None);
        }
        let size = u64::from_le_bytes(footer[..8].try_into().unwrap());
        let notice = u64::from_le_bytes(footer[8..16].try_into().unwrap());
        let expected_size = option_env!("FLASHLINK_ENGINE_ZIP_SIZE")
            .unwrap_or("38060196")
            .parse::<u64>()
            .map_err(io::Error::other)?;
        if size != expected_size
            || size > 256 * 1024 * 1024
            || notice > 16 * 1024 * 1024
            || total <= 32 + size + notice
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "离线包长度无效，请重新下载",
            ));
        }
        Ok(Some(Self {
            file,
            zip_offset: total - 32 - size - notice,
            zip_len: size,
            notice_len: notice,
        }))
    }
}

pub(crate) fn appdata() -> io::Result<PathBuf> {
    if let Some(root) = crate::setup::installed_root() {
        return Ok(root);
    }
    default_root()
}

pub(crate) fn default_root() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("FlashLink"))
        .ok_or_else(|| io::Error::other("缺少当前用户的本地目录"))
}
pub(crate) fn nonce() -> io::Result<String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
pub(crate) fn hash_file(path: &Path) -> io::Result<String> {
    hash_open_file(&mut fs::File::open(path)?)
}

fn hash_open_file(file: &mut fs::File) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn verify_files(directory: &Path, files: &BTreeMap<String, String>) -> io::Result<()> {
    for (name, digest) in files {
        if name.contains(['\\', ':'])
            || name.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !hash_file(&directory.join(name)).is_ok_and(|actual| actual == *digest)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("内置串流引擎文件 {name} 缺失或校验失败。"),
            ));
        }
    }
    Ok(())
}

fn verify_libraries(directory: &Path, manifest: &str) -> io::Result<()> {
    let libraries: BTreeMap<String, String> = serde_json::from_str(manifest)?;
    // Both the engine and the service runner have executable directories.
    // Even a statically linked build must reject leftover DLLs in either one.
    for prefix in ["", "tools/"] {
        let entries = match fs::read_dir(directory.join(prefix)) {
            Err(e) if !prefix.is_empty() && e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        for entry in entries {
            let name = entry?.file_name();
            if Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            {
                let relative = format!("{prefix}{}", name.to_string_lossy());
                if !libraries
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(&relative))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("串流引擎目录存在未登记的依赖 {relative}。"),
                    ));
                }
            }
        }
    }
    verify_files(directory, &libraries)
}

fn verify_assets(directory: &Path, manifest: &str) -> io::Result<()> {
    let assets: BTreeMap<String, String> = serde_json::from_str(manifest)?;
    if !assets.contains_key("flashlink-engine.json")
        || !assets.keys().any(|name| name.starts_with("assets/"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "内置串流引擎资源清单不完整。",
        ));
    }
    verify_files(directory, &assets)
}

fn verify_engine_files(exe: &Path) -> io::Result<()> {
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("引擎目录无效"))?;
    verify_libraries(
        directory,
        option_env!("FLASHLINK_ENGINE_DLL_MANIFEST").ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "缺少内置串流引擎依赖清单。")
        })?,
    )?;
    verify_assets(
        directory,
        option_env!("FLASHLINK_ENGINE_ASSET_MANIFEST").ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "缺少内置串流引擎资源清单。")
        })?,
    )
}

pub(crate) fn verify_bundled_engine(exe: &Path) -> io::Result<()> {
    if hash_file(exe)? != EXE_HASH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "内置串流引擎版本不匹配。",
        ));
    }
    verify_engine_files(exe)
}

pub(crate) fn verify_stream_runner(engine: &Path) -> io::Result<()> {
    let digest = hash_file(&engine.with_file_name("tools/sunshinesvc.exe"))?;
    if Some(digest.as_str()) != option_env!("FLASHLINK_STREAM_RUNNER_SHA256") {
        return Err(io::Error::other("系统串流服务程序校验失败"));
    }
    Ok(())
}

fn verify_embedded_runtime(exe: &Path) -> io::Result<()> {
    verify_bundled_engine(exe)?;
    verify_stream_runner(exe)?;
    if LEGACY_BRIDGE_ENABLED && BRIDGE_HASH.is_some() {
        wan_bridge(exe)?;
    }
    if option_env!("FLASHLINK_PLAYER_EXE_SHA256").is_some() {
        win_player(exe)?;
    }
    Ok(())
}

fn bridge_digest() -> io::Result<Option<&'static str>> {
    if !LEGACY_BRIDGE_ENABLED {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "此版本的跨网连接仅支持 QUIC。请先在局域网配对，并使用支持 QUIC 的主机和自动连接模式。",
        ));
    }
    Ok(BRIDGE_HASH)
}

pub fn wan_bridge(engine: &Path) -> io::Result<PathBuf> {
    let hash = bridge_digest()?;
    let mut path = engine.with_file_name("wan_bridge.exe");
    if cfg!(debug_assertions) {
        if let Some(custom) = env::var_os("FLASHLINK_WAN_BRIDGE") {
            path = std::path::absolute(custom)?;
        }
    }
    if let Some(hash) = hash {
        checked_bridge(&path, hash)?;
    } else if !path.is_file() {
        return Err(io::Error::other("缺少跨网兼容组件 wan_bridge.exe"));
    }
    Ok(path)
}

fn checked_bridge(path: &Path, hash: &str) -> io::Result<fs::File> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    if hash_open_file(&mut file)? != hash {
        return Err(io::Error::other("跨网兼容组件 wan_bridge.exe 校验失败"));
    }
    Ok(file)
}

// The host may have been running for hours, or pairing may have waited for
// signaling. Recheck the image and deny writes/replacement through CreateProcess.
pub(crate) fn spawn_bridge(command: &mut Command) -> io::Result<Child> {
    let path = Path::new(command.get_program());
    let _image = bridge_digest()?
        .map(|hash| checked_bridge(path, hash))
        .transpose()?;
    command.spawn()
}

pub fn win_player(engine: &Path) -> io::Result<PathBuf> {
    let beside_engine = engine.with_file_name("flashlink-player.exe");
    let path = if cfg!(debug_assertions) {
        env::var_os("FLASHLINK_WIN_PLAYER")
            .map(PathBuf::from)
            .or_else(|| {
                env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("flashlink-player.exe")))
                    .filter(|p| p.is_file())
            })
            .unwrap_or(beside_engine)
    } else {
        beside_engine
    };
    if let Some(hash) = option_env!("FLASHLINK_PLAYER_EXE_SHA256") {
        if hash_file(&path)? != hash {
            return Err(io::Error::other("Windows 播放器组件校验失败"));
        }
    } else if !path.is_file() {
        return Err(io::Error::other(
            "缺少 Windows 播放器组件 flashlink-player.exe",
        ));
    }
    Ok(path)
}

// Both downloads carry the same UI immediately after the PE. In the single-file
// download the existing engine, notices and PACK-1 footer follow this overlay.
struct UiArchive {
    offset: u64,
    size: u64,
    digest: [u8; 32],
}

impl UiArchive {
    fn open(file: &mut fs::File, end: u64) -> io::Result<Option<Self>> {
        let Some(footer) = end.checked_sub(56) else {
            return Ok(None);
        };
        file.seek(SeekFrom::Start(footer))?;
        let mut header = [0; 56];
        file.read_exact(&mut header)?;
        if &header[40..] != b"FLASHLINK-UI-001" {
            return Ok(None);
        }
        let size = u64::from_le_bytes(header[32..40].try_into().unwrap());
        if size == 0 || size > 256 * 1024 * 1024 || size >= footer {
            return Err(io::Error::other("内置界面长度无效，请重新下载 FlashLink。"));
        }
        Ok(Some(Self {
            offset: footer - size,
            size,
            digest: header[..32].try_into().unwrap(),
        }))
    }
}

fn complete_ui(dir: &Path) -> bool {
    [
        "flashlink_host.exe",
        "flutter_windows.dll",
        "msvcp140.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "data/icudtl.dat",
        "data/app.so",
        "data/flutter_assets/AssetManifest.bin",
    ]
    .iter()
    .all(|name| {
        dir.join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
    })
}

pub fn prepare_ui() -> io::Result<Option<PathBuf>> {
    prepare_ui_at(&appdata()?)
}

pub(crate) fn prepare_ui_at(base: &Path) -> io::Result<Option<PathBuf>> {
    let current = env::current_exe()?;
    let mut file = fs::File::open(&current)?;
    let end = Bundle::open(&current)?.map_or(file.metadata()?.len(), |b| b.zip_offset);
    let Some(ui) = UiArchive::open(&mut file, end)? else {
        if option_env!("FLASHLINK_UI_ZIP_SHA256").is_some() {
            return Err(io::Error::other("缺少内置界面，请重新下载 FlashLink。"));
        }
        return Ok(None);
    };
    let root = base.join("UI");
    fs::create_dir_all(&root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("unpack.lock"))?;
    lock.lock()?;
    let id: String = ui.digest.iter().map(|b| format!("{b:02x}")).collect();
    if option_env!("FLASHLINK_UI_ZIP_SHA256").is_some_and(|digest| digest != id) {
        return Err(io::Error::other(
            "内置界面与主机版本不符，请重新下载 FlashLink。",
        ));
    }
    let installed = root.join(&id);
    let runner = installed.join("flashlink_host.exe");
    if complete_ui(&installed) {
        return Ok(Some(runner));
    }
    let stage = root.join(format!("staging-{}", nonce()?));
    fs::create_dir(&stage)?;
    let result = (|| {
        let zip = stage.join("ui.zip");
        let mut output = fs::File::create_new(&zip)?;
        file.seek(SeekFrom::Start(ui.offset))?;
        let copied = io::copy(&mut file.take(ui.size), &mut output)?;
        drop(output);
        if copied != ui.size || hash_file(&zip)? != id {
            return Err(io::Error::other("内置界面校验失败，请重新下载 FlashLink。"));
        }
        let runtime = stage.join("runtime");
        fs::create_dir(&runtime)?;
        let tar = PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\tar.exe");
        let status = Command::new(tar)
            .current_dir(&stage)
            .args(["-xf", "ui.zip", "-C", "runtime"])
            .creation_flags(0x08000000)
            .status()?;
        if !status.success() || !complete_ui(&runtime) {
            return Err(io::Error::other("无法解压完整的 FlashLink 界面。"));
        }
        if installed.try_exists()? {
            // An interrupted/manual cache edit can leave files missing.
            fs::rename(&installed, stage.join("incomplete"))?;
        }
        fs::rename(runtime, &installed)?;
        Ok(Some(runner))
    })();
    let _ = fs::remove_dir_all(stage);
    result
}

pub fn write_pure_executable(dest: &Path) -> io::Result<()> {
    let current = env::current_exe()?;
    let mut src = fs::File::open(&current)?;
    let end = Bundle::open(&current)?.map_or(src.metadata()?.len(), |b| b.zip_offset);
    let length = UiArchive::open(&mut src, end)?.map_or(end, |ui| ui.offset);
    src.seek(SeekFrom::Start(0))?;
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("目标可执行文件路径无效"))?;
    let temp = parent.join(format!("helper-{}.tmp", nonce()?));
    let write_res = (|| -> io::Result<()> {
        let mut out = fs::File::create_new(&temp)?;
        if io::copy(&mut src.take(length), &mut out)? != length {
            return Err(io::Error::other("复制主机可执行文件不完整"));
        }
        out.sync_all()
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    let mut last_err = None;
    for _ in 0..20 {
        match fs::rename(&temp, dest) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    let _ = fs::remove_file(&temp);
    Err(last_err.unwrap_or_else(|| io::Error::other("替换虚拟屏助手程序失败")))
}

pub(crate) fn product_version(path: &Path) -> Option<(u32, u32)> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let len = GetFileVersionInfoSizeW(path.as_ptr(), ptr::null_mut());
        if len == 0 {
            return None;
        }
        let mut blob = vec![0u32; (len as usize).div_ceil(4)];
        if GetFileVersionInfoW(path.as_ptr(), 0, len, blob.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info = ptr::null_mut();
        let mut size = 0;
        if VerQueryValueW(
            blob.as_ptr().cast(),
            [92u16, 0].as_ptr(),
            &mut info,
            &mut size,
        ) == 0
            || size < size_of::<VS_FIXEDFILEINFO>() as u32
        {
            return None;
        }
        let info = &*info.cast::<VS_FIXEDFILEINFO>();
        Some((info.dwProductVersionMS, info.dwProductVersionLS))
    }
}

pub fn single_file() -> io::Result<bool> {
    Ok(Bundle::open(&env::current_exe()?)?.is_some())
}

pub fn prepare_engine(explicit: Option<&Path>) -> io::Result<Engine> {
    if let Some(path) = explicit {
        let path = std::path::absolute(path)?;
        if !path.is_file() {
            return Err(io::Error::other(format!(
                "找不到指定的串流引擎 {}",
                path.display()
            )));
        }
        let isolated = !EXE_HASH.is_empty() && hash_file(&path)? == EXE_HASH;
        if isolated {
            verify_engine_files(&path)?;
        }
        return Ok(Engine { path, isolated });
    }
    if let Some(path) = unpack_engine(&appdata()?)? {
        return Ok(Engine {
            path,
            isolated: true,
        });
    }
    let current = env::current_exe()?;
    let dir = current
        .parent()
        .ok_or_else(|| io::Error::other("无法定位主机目录"))?;
    let path = dir.join(ENGINE_MEMBER);
    verify_bundled_engine(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("请重新完整解压 FlashLink 便携包：{e}")))?;
    Ok(Engine {
        path,
        isolated: true,
    })
}

fn lock_runtime(base: &Path) -> io::Result<(PathBuf, fs::File)> {
    let root = base.join("Engines");
    fs::create_dir_all(&root)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("unpack.lock"))?;
    lock.lock()?;
    Ok((root, lock))
}

impl Bundle {
    fn extract(&mut self, stage: &Path, member: Option<&str>) -> io::Result<PathBuf> {
        self.file.seek(SeekFrom::Start(self.zip_offset))?;
        let archive = stage.join("engine.zip");
        let mut out = fs::File::create_new(&archive)?;
        let len = io::copy(&mut (&mut self.file).take(self.zip_len), &mut out)?;
        out.flush()?;
        drop(out);
        if len != self.zip_len || hash_file(&archive)? != ZIP_HASH {
            return Err(io::Error::other(
                "FlashLink 串流引擎校验失败，请重新下载 FlashLink。",
            ));
        }
        let unpack = stage.join("runtime");
        fs::create_dir(&unpack)?;
        let tar = PathBuf::from(env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
            .join(r"System32\tar.exe");
        let status = Command::new(tar)
            .current_dir(stage)
            .args(["-xf", "engine.zip", "-C", "runtime"])
            .args(member)
            .creation_flags(0x08000000)
            .status()?;
        if !status.success() {
            return Err(io::Error::other("无法解压或验证 FlashLink 串流引擎。"));
        }
        Ok(unpack)
    }

    // Repair one component without replacing the rest of the active runtime.
    fn cached_member(&mut self, base: &Path, member: &str, hash: &str) -> io::Result<PathBuf> {
        let (root, _lock) = lock_runtime(base)?;
        let installed = root.join("Current").join(member);
        if hash_file(&installed).is_ok_and(|actual| actual == hash) {
            return Ok(installed);
        }
        // A setup or update may have replaced Current since the host started.
        // Never write an older installer into a different build's runtime.
        if member == STREAM_INSTALLER
            && fs::read_to_string(root.join("Current/.zip-sha256"))?.trim() != ZIP_HASH
        {
            return Err(io::Error::other("串流引擎已更新，请重新启动 FlashLink"));
        }
        let stage = root.join(format!("unpack-{}", nonce()?));
        fs::create_dir(&stage)?;
        let result = (|| {
            let file = self.extract(&stage, Some(member))?.join(member);
            if hash_file(&file)? != hash {
                return Err(io::Error::other(format!("内置组件 {member} 校验失败")));
            }
            fs::create_dir_all(installed.parent().unwrap())?;
            fs::rename(file, &installed)?;
            Ok(installed)
        })();
        let _ = fs::remove_dir_all(stage);
        result
    }
}

const PLAYER_MEMBER: &str = "Sunshine/flashlink-player.exe";
const BRIDGE_MEMBER: &str = "Sunshine/wan_bridge.exe";

pub fn prepare_player(explicit: Option<&Path>) -> io::Result<PathBuf> {
    prepare_tool(
        explicit,
        PLAYER_MEMBER,
        option_env!("FLASHLINK_PLAYER_EXE_SHA256"),
        win_player,
    )
}

pub fn prepare_bridge(explicit: Option<&Path>) -> io::Result<PathBuf> {
    // Check the build policy before considering explicit paths or cached files.
    prepare_tool(explicit, BRIDGE_MEMBER, bridge_digest()?, wan_bridge)
}

fn prepare_tool(
    explicit: Option<&Path>,
    member: &str,
    digest: Option<&str>,
    locate: fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    if let Some(path) = explicit {
        return locate(&std::path::absolute(path)?);
    }
    let current = env::current_exe()?;
    if let Some(hash) = digest {
        if let Some(mut bundle) = Bundle::open(&current)? {
            return bundle.cached_member(&appdata()?, member, hash);
        }
    }
    let directory = current
        .parent()
        .ok_or_else(|| io::Error::other("无法定位主机目录"))?;
    locate(&directory.join(ENGINE_MEMBER))
}

// Called only from the interactive host or setup wizard, never by the elevated
// helper. Portable downloads have no recovery archive and must remain read-only.
pub(crate) fn prepare_stream_installer(base: &Path) -> io::Result<()> {
    let hash = MSI_HASH.ok_or_else(|| io::Error::other("缺少系统串流组件"))?;
    prepare_installer_from(&env::current_exe()?, base, hash)
}

fn prepare_installer_from(current: &Path, base: &Path, hash: &str) -> io::Result<()> {
    if let Some(mut bundle) = Bundle::open(current)? {
        bundle.cached_member(base, STREAM_INSTALLER, hash)?;
    } else if hash_file(&current.with_file_name(STREAM_INSTALLER))? != hash {
        return Err(io::Error::other("请重新完整解压 FlashLink 便携包"));
    }
    Ok(())
}

pub(crate) fn unpack_engine(base: &Path) -> io::Result<Option<PathBuf>> {
    let Some(mut bundle) = Bundle::open(&env::current_exe()?)? else {
        return Ok(None);
    };
    let (root, _lock) = lock_runtime(base)?;
    // Keep a stable path across upgrades (matching Application/FlashLink.exe) so existing
    // Windows Firewall rules for the streaming engine survive updates instead of being
    // invalidated by a new hash-named directory.
    let installed = root.join("Current");
    let exe = installed.join(ENGINE_MEMBER);
    let marker = installed.join(".zip-sha256");
    let application = base.join("Application");
    fs::create_dir_all(&application)?;
    let notices = application.join("OpenSourceNotices.txt");
    bundle
        .file
        .seek(SeekFrom::Start(bundle.zip_offset + bundle.zip_len))?;
    let mut text = Vec::with_capacity(bundle.notice_len as usize);
    (&mut bundle.file)
        .take(bundle.notice_len)
        .read_to_end(&mut text)?;
    fs::write(notices, text)?;
    if fs::read_to_string(&marker).is_ok_and(|saved| saved.trim() == ZIP_HASH)
        && verify_embedded_runtime(&exe).is_ok()
    {
        return Ok(Some(exe));
    }
    let token = nonce()?;
    let stage = root.join(format!("unpack-{token}"));
    fs::create_dir(&stage)?;
    let result = (|| {
        let unpack = bundle.extract(&stage, None)?;
        verify_embedded_runtime(&unpack.join(ENGINE_MEMBER))?;
        fs::write(unpack.join(".zip-sha256"), ZIP_HASH)?;
        if installed.try_exists()? {
            let previous = root.join(format!("previous-runtime-{token}"));
            fs::rename(&installed, &previous)?;
            if let Err(error) = fs::rename(&unpack, &installed) {
                fs::rename(&previous, &installed).map_err(|restore_error| {
                    io::Error::other(format!(
                        "替换引擎失败：{error}。原引擎保存在 {}，恢复失败：{restore_error}",
                        previous.display()
                    ))
                })?;
                return Err(error);
            }
            let _ = fs::remove_dir_all(&previous);
        } else {
            fs::rename(unpack, &installed)?;
        }
        Ok(Some(exe))
    })();
    let _ = fs::remove_dir_all(stage);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "no-legacy-bridge")]
    #[test]
    fn no_bridge_build_ignores_leftovers_even_with_an_explicit_engine() {
        let root = env::temp_dir().join(format!("flashlink-no-bridge-{}", nonce().unwrap()));
        let engine = root.join(ENGINE_MEMBER);
        fs::create_dir_all(engine.parent().unwrap()).unwrap();
        fs::write(root.join(BRIDGE_MEMBER), b"old bridge").unwrap();
        for result in [
            wan_bridge(&engine),
            prepare_bridge(Some(&engine)),
            prepare_bridge(None),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
        }
        let mut command = Command::new(root.join(BRIDGE_MEMBER));
        assert_eq!(
            spawn_bridge(&mut command).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_bridge_must_still_match_its_digest_at_launch() {
        let root = env::temp_dir().join(format!("flashlink-bridge-{}", nonce().unwrap()));
        let path = root.join(BRIDGE_MEMBER);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"expected").unwrap();
        let digest = hash_file(&path).unwrap();
        let image = checked_bridge(&path, &digest).unwrap();
        assert!(fs::write(&path, b"replaced").is_err());
        assert!(fs::remove_file(&path).is_err());
        drop(image);
        fs::write(&path, b"replaced").unwrap();
        assert!(checked_bridge(&path, &digest).is_err());
        fs::remove_file(&path).unwrap();
        assert!(checked_bridge(&path, &digest).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn single_file_lan_reuses_only_the_verified_player_without_a_bridge() {
        let base = env::temp_dir().join(format!("flashlink-lan-{}", nonce().unwrap()));
        let current = base.join("Engines/Current");
        let player = current.join(PLAYER_MEMBER);
        fs::create_dir_all(player.parent().unwrap()).unwrap();
        fs::write(&player, b"cached player").unwrap();
        let digest = hash_file(&player).unwrap();
        // An unusable overlay makes any accidental full unpack fail.
        let overlay = base.join("package.exe");
        fs::write(&overlay, b"invalid").unwrap();
        let mut bundle = Bundle {
            file: fs::File::open(overlay).unwrap(),
            zip_offset: 0,
            zip_len: 7,
            notice_len: 0,
        };
        assert_eq!(
            bundle.cached_member(&base, PLAYER_MEMBER, &digest).unwrap(),
            player
        );
        assert!(!current.join(BRIDGE_MEMBER).exists());
        assert!(bundle
            .cached_member(&base, BRIDGE_MEMBER, "missing")
            .is_err());
        fs::write(&player, b"modified").unwrap();
        assert!(bundle.cached_member(&base, PLAYER_MEMBER, &digest).is_err());
        drop(bundle);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn portable_installer_is_verified_without_writing_to_either_runtime() {
        let root = env::temp_dir().join(format!("flashlink-msi-{}", nonce().unwrap()));
        let current = root.join("FlashLink.exe");
        let installer = root.join(STREAM_INSTALLER);
        let base = root.join("user");
        fs::create_dir_all(installer.parent().unwrap()).unwrap();
        fs::write(&current, b"portable host").unwrap();
        fs::write(&installer, b"correct").unwrap();
        let hash = hash_file(&installer).unwrap();
        prepare_installer_from(&current, &base, &hash).unwrap();
        fs::write(&installer, b"damaged").unwrap();
        assert!(prepare_installer_from(&current, &base, &hash).is_err());
        assert_eq!(fs::read(&installer).unwrap(), b"damaged");
        fs::remove_file(&installer).unwrap();
        assert!(prepare_installer_from(&current, &base, &hash).is_err());
        assert!(!installer.exists() && !base.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_accepts_only_intact_assets_without_a_web_console() {
        let dir = env::temp_dir().join(format!("flashlink-assets-{}", nonce().unwrap()));
        fs::create_dir_all(dir.join("assets/shaders/directx/include")).unwrap();
        let names = [
            "flashlink-engine.json",
            "assets/apps.json",
            "assets/desktop.png",
            "assets/shaders/directx/include/common.hlsl",
        ];
        let mut files = BTreeMap::new();
        for name in names {
            let path = dir.join(name);
            fs::write(&path, name).unwrap();
            files.insert(name.to_owned(), hash_file(&path).unwrap());
        }
        let manifest = serde_json::to_string(&files).unwrap();
        verify_assets(&dir, &manifest).unwrap();
        assert!(verify_assets(&dir, "{}").is_err());
        files.remove("flashlink-engine.json");
        assert!(verify_assets(&dir, &serde_json::to_string(&files).unwrap()).is_err());

        for name in names {
            let path = dir.join(name);
            fs::write(&path, "modified").unwrap();
            assert!(verify_assets(&dir, &manifest).is_err());
            fs::remove_file(&path).unwrap();
            assert!(verify_assets(&dir, &manifest).is_err());
            fs::write(path, name).unwrap();
        }
        verify_assets(&dir, &manifest).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn static_runtime_rejects_unlisted_dlls_but_allows_portable_upgrade_files() {
        let dir = env::temp_dir().join(format!("flashlink-runtime-{}", nonce().unwrap()));
        fs::create_dir_all(dir.join("assets/web")).unwrap();
        fs::write(dir.join("sunshine.exe"), b"portable launcher").unwrap();
        verify_libraries(&dir, "{}").unwrap();
        fs::create_dir(dir.join("tools")).unwrap();
        for name in ["zlib1.dll", "tools/unexpected.DlL"] {
            let path = dir.join(name);
            fs::write(&path, "leftover").unwrap();
            assert!(verify_libraries(&dir, "{}").is_err());
            fs::remove_file(path).unwrap();
        }
        verify_libraries(&dir, "{}").unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runtime_checks_every_packaged_library_on_reuse() {
        let dir = env::temp_dir().join(format!("flashlink-dll-check-{}", nonce().unwrap()));
        fs::create_dir_all(dir.join("tools")).unwrap();
        fs::write(dir.join("zlib1.dll"), b"primary library").unwrap();
        let extra = dir.join("tools/extra.dll");
        fs::write(&extra, b"second library").unwrap();
        let manifest = serde_json::json!({
            "zlib1.dll": hash_file(&dir.join("zlib1.dll")).unwrap(),
            "tools/extra.dll": hash_file(&extra).unwrap()
        })
        .to_string();

        verify_libraries(&dir, &manifest).unwrap();
        fs::write(&extra, b"edited library").unwrap();
        assert!(verify_libraries(&dir, &manifest).is_err());
        fs::remove_file(&extra).unwrap();
        assert!(verify_libraries(&dir, &manifest).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
