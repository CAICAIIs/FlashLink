//! Only this installer creates a protected device record. The shared driver
//! store may already contain the very same INF, even with no device present.
use super::*;
use crate::{privacy_vdd_protocol, privacy_vdd_service as helper};
use std::os::windows::fs::MetadataExt;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_EXISTS, ERROR_INF_IN_USE_BY_DEVICES},
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
};

const RECORD: &str = "device.json";
const BUNDLED_INF: &[u8] = include_bytes!("../assets/mttvdd/MttVDD.inf");

#[derive(serde::Serialize, serde::Deserialize)]
struct DeviceRecord {
    instance: String,
    package: Option<String>,
}

pub(super) fn validate_dir(dir: &Path) -> io::Result<()> {
    if dir.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("虚拟屏组件目录指向其他位置，已停止操作"));
    }
    Ok(())
}

fn oem_name(name: &str) -> bool {
    name.strip_prefix("oem")
        .and_then(|s| s.strip_suffix(".inf"))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
}

pub(super) fn record_new_device(inf: &Path, instance: &str) -> io::Result<()> {
    let mut destination = [0u16; 260];
    let path: Vec<_> = inf.as_os_str().encode_wide().chain([0]).collect();
    // NOOVERWRITE distinguishes our newly published package from a previously
    // installed copy. Windows still verifies the catalog and ranks the driver.
    let published = unsafe {
        SetupCopyOEMInfW(
            path.as_ptr(),
            ptr::null(),
            SPOST_PATH,
            SP_COPY_NOOVERWRITE,
            destination.as_mut_ptr(),
            destination.len() as u32,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    let package = if published == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(ERROR_FILE_EXISTS as i32) {
            return Err(err);
        }
        None
    } else {
        let len = destination
            .iter()
            .position(|v| *v == 0)
            .unwrap_or(destination.len());
        let path = PathBuf::from(std::ffi::OsString::from_wide(&destination[..len]));
        path.file_name()
            .and_then(|name| name.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|name| oem_name(name))
    };
    let record = DeviceRecord {
        instance: instance.into(),
        package,
    };
    write_component(&inf.with_file_name(RECORD), &serde_json::to_vec(&record)?)
}

fn owned_device(ids: &[String], record: Option<&DeviceRecord>, legacy: bool) -> Option<usize> {
    if let Some(record) = record {
        return ids
            .iter()
            .position(|id| id.eq_ignore_ascii_case(&record.instance));
    }
    // Older releases only recorded the protected VDDPATH and the bundled INF.
    (ids.len() == 1 && legacy).then_some(0)
}

/// False means another device needs the package. Do not force driver removal.
fn remove_package(name: &str) -> io::Result<bool> {
    if !oem_name(name) {
        return Err(io::Error::other("虚拟屏驱动包名称无效，已停止清理。"));
    }
    let path = known_folder(&FOLDERID_Windows)?.join("INF").join(name);
    if !path.try_exists()? {
        return Ok(true);
    }
    if fs::read(path)? != BUNDLED_INF {
        return Ok(false);
    }
    if unsafe { SetupUninstallOEMInfW(wide(name).as_ptr(), 0, ptr::null()) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_INF_IN_USE_BY_DEVICES as i32) {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(true)
}

fn remove_device(dir: &Path) -> io::Result<(bool, bool)> {
    let set = DeviceSet(unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_DISPLAY,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT,
        )
    });
    if set.0 == -1 {
        return Err(io::Error::last_os_error());
    }
    let mut nodes = Vec::new();
    let mut ids = Vec::new();
    for index in 0.. {
        let mut dev = node();
        if unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut dev) } == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) {
                break;
            }
            return Err(err);
        }
        if helper::is_mttvdd_node(set.0, &dev)? {
            ids.push(helper::device_instance_id(set.0, &dev)?);
            nodes.push(dev);
        }
    }
    let record: Option<DeviceRecord> = match fs::read(dir.join(RECORD)) {
        Ok(data) => Some(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let legacy = fs::read(dir.join("MttVDD.inf")).is_ok_and(|bytes| bytes == BUNDLED_INF);
    let mut reboot = 0;
    if let Some(index) = owned_device(&ids, record.as_ref(), legacy) {
        if unsafe { DiUninstallDevice(ptr::null_mut(), set.0, &nodes[index], 0, &mut reboot) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        nodes.remove(index);
    }
    let mut shared = !nodes.is_empty();
    if let Some(name) = record.and_then(|record| record.package) {
        shared |= !remove_package(&name)?;
    }
    Ok((reboot != 0, shared))
}

pub(crate) fn uninstall() -> io::Result<(bool, String)> {
    let dir = component_dir()?;
    let lock = dir.try_exists()?.then(|| setup_lock(&dir)).transpose()?;
    helper::ensure_idle()?;
    let managed = uses_directory(&dir);
    if managed
        && helper::mttvdd_device_enabled()?
        && !crate::privacy_display::Topology::active()
            .map_err(io::Error::other)?
            .has_physical_output()
    {
        return Err(io::Error::other(
            "未检测到已恢复的实体屏，已停止卸载防窥组件。",
        ));
    }
    helper::remove_service(privacy_vdd_protocol::SERVICE_NAME)?;
    if lock.is_none() && !managed {
        return Ok((false, String::new()));
    }
    let mut reboot = false;
    if managed {
        helper::ensure_idle()?;
        let (restart, shared) = remove_device(&dir)?;
        reboot = restart;
        if shared {
            return Ok((
                reboot,
                "保留其他设备仍在使用或无法确认归属的虚拟屏驱动和配置。".into(),
            ));
        }
        let key = wide(r"SOFTWARE\MikeTheTech\VirtualDisplayDriver");
        for result in unsafe {
            [
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, wide(RESTART_KEY).as_ptr()),
                RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), wide("VDDPATH").as_ptr()),
            ]
        } {
            if !matches!(result, 0 | ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
        }
    }
    drop(lock);
    for name in [
        "MttVDD.inf",
        "MttVDD.dll",
        "mttvdd.cat",
        "LICENSE",
        "vdd_settings.xml",
        "setup.lock",
        RECORD,
        privacy_vdd_protocol::HELPER_EXE_NAME,
    ] {
        match fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    match fs::remove_dir(&dir) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
        result => result?,
    }
    Ok((reboot, String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_recorded_device_or_a_unique_legacy_install_can_be_removed() {
        let devices = vec![
            r"ROOT\DISPLAY\0001".to_owned(),
            r"ROOT\DISPLAY\0002".to_owned(),
        ];
        let record = DeviceRecord {
            instance: r"root\display\0002".into(),
            package: None,
        };
        assert_eq!(owned_device(&devices, None, true), None);
        assert_eq!(owned_device(&devices, Some(&record), false), Some(1));
        assert_eq!(owned_device(&devices[..1], Some(&record), true), None);
        assert_eq!(owned_device(&devices[..1], None, true), Some(0));
        assert_eq!(owned_device(&devices[..1], None, false), None);
        assert_eq!(owned_device(&[], None, true), None);
    }

    #[test]
    fn only_a_published_oem_filename_can_be_passed_to_setupapi() {
        assert!(oem_name("oem42.inf"));
        for invalid in [
            "oem.inf",
            "oem1.dll",
            "MttVDD.inf",
            "oem../other.inf",
            r"C:\oem1.inf",
        ] {
            assert!(!oem_name(invalid));
        }
    }
}
