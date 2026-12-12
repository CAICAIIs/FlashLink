//! Per-user install state. Never run package extraction or user-directory cleanup
//! inside the elevated component helper.
use super::Choices;
use crate::{bundle, gui::desktop_menu, host_update, setup_components, stream_runtime};
use std::{
    env, fs, io,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::{
        Registry::*,
        Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    },
    UI::WindowsAndMessaging::*,
};

const RECORD: &str = ".flashlink-install.json";
pub(super) const HOST: &str = "Application/FlashLink.exe";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FlashLink";

pub(super) fn registered() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * 2) as u32;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(UNINSTALL).as_ptr(),
            wide("InstallLocation").as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 || bytes < 4 {
        return None;
    }
    let root = PathBuf::from(String::from_utf16(&buffer[..bytes as usize / 2 - 1]).ok()?);
    (root.is_absolute() && root.join(RECORD).is_file()).then_some(root)
}

pub(super) fn refresh_version(root: &Path) -> io::Result<()> {
    if registered().as_deref() != Some(root) {
        return Ok(());
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let value = wide(flashlink_update::WINDOWS_VERSION);
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(UNINSTALL).as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

pub(super) fn saved(root: &Path) -> Option<Choices> {
    serde_json::from_slice(&fs::read(root.join(RECORD)).ok()?).ok()
}

// Reject junctions even when they are nested below a valid install. Root deletion
// is always non-recursive. Never accept a drive, UNC share or device namespace.
pub(super) fn validate(root: &Path) -> io::Result<()> {
    let mut parts = root.components();
    let invalid = || {
        io::Error::other("请选择本地磁盘上的独立文件夹，路径不能包含 #、=、相对路径或特殊设备名。")
    };
    if !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || parts.next() != Some(Component::RootDir)
        || root.file_name().is_none()
    {
        return Err(invalid());
    }
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        let name = name.to_str().ok_or_else(invalid)?;
        let base = name.split('.').next().unwrap().to_ascii_uppercase();
        if name.ends_with([' ', '.'])
            || name.contains(['#', '=', '<', '>', ':', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
            || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.len() == 4
                && (base.starts_with("COM") || base.starts_with("LPT"))
                && base.as_bytes()[3].is_ascii_digit())
        {
            return Err(invalid());
        }
    }
    for path in root.ancestors() {
        regular(path)?;
    }
    for name in [
        "Application",
        "DemoHost",
        "Engines",
        "Engines/Current",
        "Updates",
        "UI",
        RECORD,
        HOST,
    ] {
        regular(&root.join(name))?;
    }
    Ok(())
}

fn regular(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => Err(io::Error::other(
            format!("路径包含重解析点，请选择其他目录：{}", path.display()),
        )),
        Ok(_) => Ok(()),
    }
}

pub(super) fn retained_profile(root: &Path) -> bool {
    root.join("DemoHost/flashlink-demo.conf").is_file()
        || root.join("DemoHost/flashlink-cert.pem").is_file()
}

pub(super) fn check_target(root: &Path, known: bool) -> io::Result<()> {
    validate(root)?;
    if known || !root.try_exists()? {
        return Ok(());
    }
    // A first installation can be interrupted while extracting the UI or
    // engine, before the verified executable has been put into place.
    if saved(root).is_some() {
        return Ok(());
    }
    let retained = retained_profile(root);
    let default_root = bundle::default_root().is_ok_and(|path| root == path);
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        // The desktop client shares the default parent. It is never part
        // of the host installation or its cleanup.
        if (retained || default_root) && (name == "Client" || name == "theme_accent.txt") {
            continue;
        }
        if retained && name == "DemoHost" {
            continue;
        }
        // The portable build also caches its verified UI and updates in
        // LocalAppData. Permit those when migrating a known profile.
        if retained && default_root && (name == "UI" || name == "Updates") {
            continue;
        }
        return Err(io::Error::other(
            "该文件夹已有其他文件，请新建一个空文件夹安装 FlashLink。",
        ));
    }
    Ok(())
}

fn user_action(mode: &str, root: &Path, choices: &Choices) -> io::Result<()> {
    let flag = |b| if b { "1" } else { "0" };
    let output = host_update::powershell(include_str!("../../assets/setup-user.ps1"))?
        .env("FLASHLINK_SETUP_ROOT", root)
        .env("FLASHLINK_SETUP_MODE", mode)
        .env("FLASHLINK_SETUP_VERSION", flashlink_update::WINDOWS_VERSION)
        .env("FLASHLINK_SETUP_DESKTOP", flag(choices.desktop))
        .env("FLASHLINK_SETUP_MENU", flag(choices.menu))
        .env("FLASHLINK_SETUP_TRAY", flag(choices.tray))
        .current_dir(env::temp_dir())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Windows 集成失败（{}）{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

// Ask the existing tray loop to stop, including its UI, guard and job-owned
// processes. Match the full image path even when a second portable host exists.
pub(super) fn notify_host(exe: &Path, exit: bool) -> io::Result<bool> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let class = "FlashLinkHostWindow\0".encode_utf16().collect::<Vec<_>>();
    let mut window = ptr::null_mut();
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        unsafe {
            window = FindWindowExW(ptr::null_mut(), window, class.as_ptr(), ptr::null());
            if window.is_null() {
                break;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                continue;
            }
            let _process = OwnedHandle::from_raw_handle(raw);
            let mut path = vec![0u16; 32768];
            let mut size = path.len() as u32;
            if QueryFullProcessImageNameW(raw, 0, path.as_mut_ptr(), &mut size) == 0 {
                continue;
            }
            let image = PathBuf::from(String::from_utf16_lossy(&path[..size as usize]));
            if image != exe && !same_file(&image, exe) {
                continue;
            }
            if !exit {
                return Ok(PostMessageW(window, WM_COMMAND, desktop_menu::OPEN, 0) != 0);
            }
            PostMessageW(window, WM_COMMAND, desktop_menu::EXIT, 0);
            while IsWindow(window) != 0 {
                if Instant::now() >= until {
                    return Err(io::Error::other("主机仍在使用，请从系统托盘退出后重试。"));
                }
                thread::sleep(Duration::from_millis(100));
            }
            window = ptr::null_mut();
        }
    }
    Ok(false)
}

pub(super) fn same_file(left: &Path, right: &Path) -> bool {
    fs::canonicalize(left).is_ok_and(|a| fs::canonicalize(right).is_ok_and(|b| a == b))
}

pub(super) fn stop(root: &Path, choices: &Choices) -> io::Result<()> {
    let dir = root.join("Application");
    if dir.is_dir() {
        let _lock = host_update::reserve_install(&dir)?;
        if dir.join(".flashlink-update.pending").try_exists()? {
            return Err(io::Error::other("请先重新打开主机，完成上次更新的恢复。"));
        }
    } else if !root.join("DemoHost").is_dir() {
        return Ok(());
    }
    let profile = root.join("DemoHost");
    let _guard = setup_components::restore(&profile).map_err(io::Error::other)?;
    notify_host(&root.join(HOST), true)?;
    user_action("stop", root, choices)?;
    if profile.join(crate::privacy::MARKER).try_exists()? {
        return Err(io::Error::other(
            "显示恢复尚未完成，已暂停操作。请先在主机上恢复实体屏。",
        ));
    }
    Ok(())
}

fn write_record(root: &Path, choices: &Choices) -> io::Result<()> {
    let record = root.join(format!(".flashlink-settings-{}.tmp", bundle::nonce()?));
    let result = (|| {
        use std::io::Write;
        let mut temp = fs::File::create_new(&record)?;
        temp.write_all(&serde_json::to_vec(choices)?)?;
        temp.sync_all()?;
        drop(temp);
        fs::rename(&record, root.join(RECORD))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&record);
    }
    result
}

pub(super) fn deploy(root: &Path, choices: &Choices) -> io::Result<()> {
    // Make a fresh destination recognizable on retry. For upgrades, keep the
    // previous settings intact until the replacement has succeeded.
    fs::create_dir_all(root)?;
    if !root.join(HOST).try_exists()? && saved(root).is_none() {
        write_record(root, choices)?;
    }
    let dir = root.join("Application");
    fs::create_dir_all(&dir)?;
    let _lock = host_update::reserve_install(&dir)?;
    if dir.join(".flashlink-update.pending").try_exists()? {
        return Err(io::Error::other(
            "上次更新尚未完成，请先打开原程序恢复更新。",
        ));
    }
    let exe = root.join(HOST);
    let package = env::current_exe()?;
    let stage = dir.join(format!("setup-{}.exe", bundle::nonce()?));
    let result = (|| {
        fs::copy(&package, &stage)?;
        if bundle::hash_file(&stage)? != bundle::hash_file(&package)? {
            return Err(io::Error::other("主程序复制校验失败"));
        }
        bundle::prepare_ui_at(root)?.ok_or_else(|| io::Error::other("缺少主机界面"))?;
        bundle::unpack_engine(root)?.ok_or_else(|| io::Error::other("缺少内置引擎"))?;
        let profile = root.join("DemoHost");
        if !profile.try_exists()? {
            // Custom locations may normally inherit read access for other accounts.
            // Keep pairing keys, logs and WAN settings private.
            let (_, sid) = stream_runtime::caller(std::process::id())?;
            stream_runtime::protected_dir(
                &profile,
                &format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})"),
            )?;
        }
        stream_runtime::remember_setup(&profile)?;
        fs::rename(&stage, &exe)?;
        write_record(root, choices)?;
        user_action("install", root, choices)
    })();
    let _ = fs::remove_file(stage);
    result
}

pub(super) fn identity(root: &Path) -> io::Result<()> {
    let profile = root.join("DemoHost");
    let cert = profile.join("flashlink-cert.pem");
    let key = profile.join("flashlink-key.pem");
    match (cert.try_exists()?, key.try_exists()?) {
        (true, true) => return Ok(()),
        (false, false) => {}
        _ => {
            return Err(io::Error::other(
                "主机证书或密钥缺失，请从备份恢复配对身份。",
            ))
        }
    }
    let engine = root.join("Engines/Current").join(bundle::ENGINE_MEMBER);
    bundle::verify_bundled_engine(&engine)?;
    let output = Command::new(&engine)
        .current_dir(engine.parent().unwrap())
        .env("FLASHLINK_ENGINE_STATE_DIR", &profile)
        .arg("--flashlink-identity")
        .arg(&profile)
        .creation_flags(0x08000000)
        .output()?;
    if !output.status.success() || !cert.is_file() || !key.is_file() {
        return Err(io::Error::other(format!(
            "生成主机身份失败（{}）{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

fn remove(path: &Path, directory: bool) -> io::Result<()> {
    let result = if directory {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(super) fn cleanup(root: &Path, choices: &Choices) -> io::Result<()> {
    validate(root)?;
    if saved(root).is_none() || registered().as_deref() != Some(root) {
        return Err(io::Error::other("找不到与目录匹配的安装记录，已停止清理。"));
    }
    remove_caches(root, choices.purge)?;
    let dir = root.join("Application");
    for name in ["OpenSourceNotices.txt", "install.lock"] {
        remove(&dir.join(name), false)?;
    }
    // The uninstall entry points remain available until the image can be
    // deleted. If shell integration fails, put back the running package.
    let exe = root.join(HOST);
    remove(&exe, false)?;
    if let Err(error) = user_action("remove", root, choices) {
        fs::copy(env::current_exe()?, exe)?;
        return Err(error);
    }
    remove(&root.join(RECORD), false)?;
    let _ = fs::remove_dir(dir);
    let _ = fs::remove_dir(root);
    Ok(())
}

fn remove_caches(root: &Path, purge: bool) -> io::Result<()> {
    for name in ["UI", "Engines", "Updates"] {
        remove(&root.join(name), true)?;
    }
    if purge {
        remove(&root.join("DemoHost"), true)?;
        remove(&root.join("theme_accent.txt"), false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_install_never_claims_a_drive_shared_or_nonempty_folder() {
        for path in [
            r"C:\",
            r"C:\..\FlashLink",
            r"\\server\share\app",
            r"\\?\C:\Windows",
            r"application",
            r"C:\试#验",
            r"C:\用户=甲",
            r"C:\NUL.txt",
            r"C:\test:stream",
        ] {
            assert!(validate(Path::new(path)).is_err(), "{path}");
        }
        let base = env::current_exe()
            .unwrap()
            .with_file_name(format!("闪连 测试 🚀-{}", bundle::nonce().unwrap()));
        check_target(&base, false).unwrap();
        fs::create_dir(&base).unwrap();
        check_target(&base, false).unwrap();
        fs::write(base.join("保留.txt"), b"keep").unwrap();
        assert!(check_target(&base, false).is_err());
        assert!(cleanup(&base, &Choices::default()).is_err());
        assert_eq!(fs::read(base.join("保留.txt")).unwrap(), b"keep");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn reinstall_preserves_pairing_and_deletion_requires_an_explicit_choice() {
        let root = env::current_exe()
            .unwrap()
            .with_file_name(format!("主机 测试-{}", bundle::nonce().unwrap()));
        for name in ["DemoHost", "Updates", "Engines", "UI"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let profile = root.join("DemoHost");
        let cert = profile.join("flashlink-cert.pem");
        let key = profile.join("flashlink-key.pem");
        fs::write(&cert, b"identity").unwrap();
        assert!(identity(&root).is_err());
        fs::write(&key, b"key").unwrap();
        fs::write(profile.join("flashlink-state.json"), b"paired").unwrap();
        identity(&root).unwrap();
        let options = Choices {
            purge: true,
            remove_vigem: true,
            ..Default::default()
        };
        fs::write(root.join(RECORD), serde_json::to_vec(&options).unwrap()).unwrap();
        let saved = saved(&root).unwrap();
        assert!(!saved.purge && !saved.remove_vigem && saved.desktop && saved.menu && !saved.tray);
        fs::remove_file(root.join(RECORD)).unwrap();
        fs::create_dir(root.join("Client")).unwrap();
        fs::write(root.join("Client/settings.json"), b"unchanged").unwrap();
        remove_caches(&root, saved.purge).unwrap();
        assert!(retained_profile(&root));
        check_target(&root, false).unwrap();
        assert_eq!(fs::read(cert).unwrap(), b"identity");
        assert_eq!(
            fs::read(profile.join("flashlink-state.json")).unwrap(),
            b"paired"
        );
        remove_caches(&root, true).unwrap();
        assert!(!retained_profile(&root));
        assert_eq!(
            fs::read(root.join("Client/settings.json")).unwrap(),
            b"unchanged"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_extraction_is_repairable_but_does_not_authorize_uninstall() {
        let root = env::temp_dir().join(format!("中断 重试-{}", bundle::nonce().unwrap()));
        fs::create_dir_all(root.join("UI")).unwrap();
        assert!(check_target(&root, false).is_err());
        write_record(&root, &Choices::default()).unwrap();
        check_target(&root, false).unwrap();
        assert!(cleanup(&root, &Choices::default()).is_err());
        assert!(root.join("UI").is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_update_blocks_maintenance_before_any_shutdown() {
        let root = env::temp_dir().join(format!("更新 安装-{}", bundle::nonce().unwrap()));
        let dir = root.join("Application");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".flashlink-update.pending"), b"rollback").unwrap();
        assert!(stop(&root, &Choices::default()).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
