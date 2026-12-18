//! Machine-wide operations for the Windows setup wizard. The wizard owns UAC.
use crate::{
    bundle, gamepad, host_update, privacy, privacy_driver, privacy_vdd_service, stream_runtime,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    fs, io,
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::Path,
    process::Command,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND,
        ERROR_SUCCESS_REBOOT_REQUIRED,
    },
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::Registry::{RegDeleteKeyW, HKEY_LOCAL_MACHINE},
    UI::Shell::FOLDERID_System,
};

/// The first field is a reboot request. A non-empty success message is a
/// non-blocking advisory for the summary page, never an installation failure.
type Outcome = Result<(bool, String), String>;

pub(crate) fn restore(profile: &Path) -> Result<Option<fs::File>, String> {
    privacy::restore_for_setup(profile)
}

pub(crate) fn has_vigem() -> bool {
    gamepad::detect().is_ok_and(|state| state != gamepad::State::Missing)
        || installed_products(Package::Vigem).is_ok_and(|products| !products.is_empty())
}

pub(crate) fn install(component: &str, root: &Path, pid: u32) -> Outcome {
    match component {
        "vdd" => {
            let status = privacy_driver::provision().map_err(|e| e.to_string())?;
            let reboot = status == privacy_driver::Readiness::RestartRequired
                || privacy_driver::inspect_for_startup()?
                    == privacy_driver::Readiness::RestartRequired;
            let note = if privacy_driver::uses_flashlink_directory() {
                ""
            } else {
                "沿用现有第三方虚拟屏，保留原驱动设置，不接管其服务。"
            };
            Ok((reboot, note.into()))
        }
        "stream" => {
            let msi = root.join("Engines/Current").join(bundle::STREAM_INSTALLER);
            let reboot = stream_runtime::install_at(pid, &root.join("DemoHost"), &msi)
                .map_err(|e| e.to_string())?;
            Ok((reboot, String::new()))
        }
        "vigem" => {
            let state = gamepad::provision()?;
            Ok((state == gamepad::State::RestartRequired, String::new()))
        }
        "firewall" => firewall(Some(root)),
        _ => Err("未知安装组件".into()),
    }
}

pub(crate) fn uninstall(component: &str) -> Outcome {
    let reboot = match component {
        "vdd" => return privacy_driver::uninstall().map_err(|e| e.to_string()),
        "stream" => remove_runtime().map_err(|e| e.to_string())?,
        "vigem" => {
            let reboot = uninstall_package(Package::Vigem).map_err(|e| e.to_string())?;
            if !reboot && gamepad::detect().map_err(|e| e.to_string())? != gamepad::State::Missing {
                return Err(
                    "仍检测到 ViGEmBus 设备，请在 Windows 已安装的应用中卸载对应驱动。".into(),
                );
            }
            reboot
        }
        "firewall" => return firewall(None),
        _ => return Err("未知卸载组件".into()),
    };
    Ok((reboot, String::new()))
}

fn remove_runtime() -> io::Result<bool> {
    stream_runtime::check_owner()?;
    privacy_vdd_service::ensure_idle()?;
    // WiX owns the binaries and stops/removes the service on uninstall. Clean
    // up a stale service too, e.g. after a previously interrupted MSI removal.
    let reboot = uninstall_package(Package::Stream)?;
    privacy_vdd_service::remove_service("FlashLinkStream")?;
    let root = privacy_driver::program_files()?.join("FlashLink Stream");
    if root.try_exists()? {
        if root.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("系统串流目录指向其他位置，已停止清理"));
        }
        // This protected copy is recreated from the user's DemoHost profile at install.
        let config = root.join("flashlink-config");
        if config.try_exists()? {
            fs::remove_dir_all(config)?;
        }
        match fs::remove_dir(&root) {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            result => result?,
        }
    }
    let registry: Vec<_> = r"SOFTWARE\FlashLink\Stream"
        .encode_utf16()
        .chain([0])
        .collect();
    match unsafe { RegDeleteKeyW(HKEY_LOCAL_MACHINE, registry.as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(reboot),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

#[derive(Clone, Copy)]
enum Package {
    Stream,
    Vigem,
}

impl Package {
    fn matches(self, name: &str, publisher: &str) -> bool {
        match self {
            Self::Stream => name == "FlashLink Stream Runtime" && publisher == "FlashLink",
            Self::Vigem => {
                matches!(
                    name,
                    "Nefarius Virtual Gamepad Emulation Bus Driver"
                        | "Virtual Gamepad Emulation Bus Driver"
                        | "ViGEm Bus Driver"
                ) && publisher.starts_with("Nefarius Software Solutions")
            }
        }
    }
}

// Only enumerate machine installs. Never execute an UninstallString from a
// user-controlled registry key. ProductCodes can change even within a release.
fn installed_products(package: Package) -> io::Result<Vec<String>> {
    #[link(name = "msi")]
    unsafe extern "system" {
        fn MsiEnumProductsExW(
            filter: *const u16,
            user: *const u16,
            context: u32,
            index: u32,
            product: *mut u16,
            installed_context: *mut u32,
            sid: *mut u16,
            size: *mut u32,
        ) -> u32;
        fn MsiGetProductInfoExW(
            product: *const u16,
            user: *const u16,
            context: u32,
            property: *const u16,
            value: *mut u16,
            size: *mut u32,
        ) -> u32;
    }
    const MACHINE: u32 = 4;
    let mut products = Vec::new();
    for index in 0.. {
        let mut product = [0u16; 39];
        let code = unsafe {
            MsiEnumProductsExW(
                ptr::null(),
                ptr::null(),
                MACHINE,
                index,
                product.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match code {
            ERROR_NO_MORE_ITEMS => break,
            0 => {}
            _ => return Err(io::Error::from_raw_os_error(code as i32)),
        }
        let property = |name: &str| {
            let field: Vec<_> = name.encode_utf16().chain([0]).collect();
            let mut value = [0u16; 512];
            let mut size = value.len() as u32;
            let code = unsafe {
                MsiGetProductInfoExW(
                    product.as_ptr(),
                    ptr::null(),
                    MACHINE,
                    field.as_ptr(),
                    value.as_mut_ptr(),
                    &mut size,
                )
            };
            if code == 0 {
                String::from_utf16_lossy(&value[..size as usize])
            } else {
                String::new()
            }
        };
        if package.matches(&property("InstalledProductName"), &property("Publisher")) {
            products.push(String::from_utf16_lossy(&product[..38]));
        }
    }
    Ok(products)
}

fn uninstall_package(package: Package) -> io::Result<bool> {
    let system = privacy_driver::known_folder(&FOLDERID_System)?;
    let mut reboot = false;
    for id in installed_products(package)? {
        let status = Command::new(system.join("msiexec.exe"))
            .args(["/x", &id, "/qn", "/norestart"])
            .current_dir(&system)
            .creation_flags(0x08000000)
            .status()?;
        match status.code() {
            Some(0) => {}
            Some(code) if code == ERROR_SUCCESS_REBOOT_REQUIRED as i32 => reboot = true,
            _ => return Err(io::Error::other(format!("Windows Installer {status}"))),
        }
    }
    Ok(reboot)
}

/// Also used by the in-app repair action. Base64 keeps paths, including
/// PowerShell's typographic quotation marks, entirely out of script syntax.
pub(crate) fn firewall_script(gui: &Path, engine: &Path, base: u16) -> String {
    let bases = if crate::AUTOMATIC_PORTS.contains(&base) {
        crate::AUTOMATIC_PORTS
    } else {
        std::slice::from_ref(&base)
    };
    let path = |p: &Path| {
        let data = STANDARD.encode(p.to_string_lossy().replace('/', "\\"));
        format!("[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{data}'))")
    };
    include_str!("../assets/firewall.ps1")
        .replace("__GUI__", &path(gui))
        .replace("__ENGINE__", &path(engine))
        .replace(
            "__BASES__",
            &bases
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(","),
        )
}

// Keep the existing private-LAN rule names, and remove only FlashLink's
// own allow rules. Never touch a block rule or an unrelated application.
const REMOVE_RULES: &str = r#"
$ErrorActionPreference = 'Stop'
$names = @('FlashLink.Nearby.UDP','FlashLink.Approval.TCP','FlashLink.Stream.TCP','FlashLink.Stream.UDP','FlashLink.Service.TCP','FlashLink.Service.UDP')
Get-NetFirewallRule -PolicyStore PersistentStore | Where-Object {
    $_.Name -in $names -and $_.DisplayName -eq $_.Name -and $_.Action -eq 'Allow'
} | Remove-NetFirewallRule
"#;

fn firewall(root: Option<&Path>) -> Outcome {
    let script = if let Some(directory) = root {
        let engine = directory
            .join("Engines/Current")
            .join(bundle::ENGINE_MEMBER);
        firewall_script(
            &directory.join("Application/FlashLink.exe"),
            &engine,
            crate::AUTOMATIC_PORTS[0],
        )
    } else {
        REMOVE_RULES.into()
    };
    let output = host_update::powershell(&format!(
        "$env:PSModulePath = \"$PSHOME\\Modules\"\n{script}"
    ))
    .and_then(|mut cmd| cmd.output())
    .map_err(|e| e.to_string())?;
    match output.status.code() {
        // Current network categories are shown separately and can change
        // while the completion page is open.
        Some(0) => Ok((false, String::new())),
        Some(3) => Err("存在显式阻止规则，请在 Windows 安全中心检查专用网络权限。".into()),
        _ => Err(format!(
            "Windows 防火墙操作失败（{}）{}",
            output.status,
            String::from_utf8_lossy(&output.stdout).trim()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matching_machine_products_are_removed() {
        let name = "Nefarius Virtual Gamepad Emulation Bus Driver";
        assert!(Package::Vigem.matches(name, "Nefarius Software Solutions e.U."));
        assert!(!Package::Vigem.matches("DS4Windows", "Nefarius Software Solutions e.U."));
        assert!(!Package::Stream.matches("Sunshine", "FlashLink"));
        assert!(!Package::Stream.matches("FlashLink Stream Runtime", "Other"));
        assert!(Package::Stream.matches("FlashLink Stream Runtime", "FlashLink"));
    }

    #[test]
    fn msi_machine_product_lookup_is_read_only() {
        for package in [Package::Vigem, Package::Stream] {
            for code in installed_products(package).unwrap() {
                assert!(code.starts_with('{') && code.ends_with('}') && code.len() == 38);
            }
        }
    }

    #[test]
    fn setup_holds_the_display_lock_and_refuses_unreadable_restore_journals() {
        let profile = std::env::temp_dir().join(format!("维护 测试-{}", bundle::nonce().unwrap()));
        assert!(restore(&profile).unwrap().is_none());
        fs::create_dir(&profile).unwrap();
        let guard = restore(&profile).unwrap().unwrap();
        let lock = fs::File::open(profile.join("privacy-guard.lock")).unwrap();
        assert!(matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(guard);
        lock.try_lock().unwrap();
        drop(lock);
        for journal in [privacy::MARKER, privacy::DEFERRED_MARKER] {
            fs::write(profile.join(journal), b"broken").unwrap();
            assert!(restore(&profile).is_err());
            assert_eq!(fs::read(profile.join(journal)).unwrap(), b"broken");
            fs::remove_file(profile.join(journal)).unwrap();
        }
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn firewall_keeps_paths_out_of_powershell_source() {
        let path = Path::new(r"C:\测试 设备 O’Connor's\$(exit 9).exe");
        let script = firewall_script(path, path, 47989);
        assert!(!script.contains("$(exit 9)"));
        assert!(script.contains(&STANDARD.encode(path.to_str().unwrap())));
        assert!(script.contains("@(47989,49000,49100,49200)"));
        assert!(firewall_script(path, path, 50555).contains("@(50555)"));
        assert!(!script.contains("__"));
        assert!(REMOVE_RULES.contains("$_.Action -eq 'Allow'"));
        assert!(script.contains(
            "-Direction Inbound -Profile Private -RemoteAddress LocalSubnet -Action Allow"
        ));
        for name in [
            "FlashLink.Nearby.UDP",
            "FlashLink.Approval.TCP",
            "FlashLink.Stream.TCP",
            "FlashLink.Stream.UDP",
            "FlashLink.Service.TCP",
            "FlashLink.Service.UDP",
        ] {
            assert!(script.contains(name) && REMOVE_RULES.contains(name));
        }
    }
}
