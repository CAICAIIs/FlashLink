use crate::{
    bundle,
    management::{Api, Credentials},
    privacy_driver,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::{
    fs, io,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_CANCELLED, ERROR_SUCCESS_REBOOT_REQUIRED, HANDLE},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, ImpersonateLoggedOnUser, RevertToSelf, TokenUser,
        DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_DUPLICATE, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT},
    System::{
        Registry::{RegGetValueW, RegSetKeyValueW, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_SZ},
        RemoteDesktop::ProcessIdToSessionId,
        Services::*,
        Threading::{
            GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken, TerminateProcess,
            WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        },
    },
};

pub const SETUP_ARGUMENT: &str = "--prepare-stream-runtime";
pub const PAIR_ARGUMENT: &str = "--approve-stream-pair";
const INSTALLER: &str = "tools/flashlink-stream-runtime.msi";
const MSI_HASH: Option<&str> = option_env!("FLASHLINK_STREAM_RUNTIME_SHA256");
const RUNNER_HASH: Option<&str> = option_env!("FLASHLINK_STREAM_RUNNER_SHA256");
const REGISTRY: &str = r"SOFTWARE\FlashLink\Stream";
const ACCESS: &str = "host-access";
const ROSTER_CHECKPOINT: &str = "stream-roster-sha256";

fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn runtime_root() -> io::Result<PathBuf> {
    Ok(privacy_driver::program_files()?.join("FlashLink Stream"))
}

fn owner_record() -> io::Result<String> {
    let mut data = [0u16; 256];
    let mut len = size_of_val(&data) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(REGISTRY).as_ptr(),
            wide("OwnerSid").as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(String::from_utf16_lossy(
        &data[..data.iter().position(|c| *c == 0).unwrap_or(data.len())],
    ))
}

fn sid(process: HANDLE) -> io::Result<String> {
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut data = [0usize; 40];
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            &mut len,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut raw = ptr::null_mut();
        if ConvertSidToStringSidW((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let len = (0..).find(|&i| *raw.add(i) == 0).unwrap();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
        LocalFree(raw.cast());
        Ok(sid)
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);
impl Descriptor {
    fn new(sddl: &str) -> io::Result<Self> {
        let mut desc = ptr::null_mut();
        let success = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut desc,
                ptr::null_mut(),
            )
        };
        if success == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(desc))
    }
}
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn protected_dir(path: &Path, sddl: &str) -> io::Result<()> {
    let desc = Descriptor::new(sddl)?;
    let attrs = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
        nLength: size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: desc.0,
        bInheritHandle: 0,
    };
    if unsafe { CreateDirectoryW(wide(path).as_ptr(), &attrs) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct Service(SC_HANDLE);
impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn open_service(access: u32) -> io::Result<Service> {
    unsafe {
        let scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(io::Error::last_os_error());
        }
        let scm = Service(scm);
        let service = OpenServiceW(scm.0, wide("FlashLinkStream").as_ptr(), access);
        if service.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Service(service))
    }
}

impl Service {
    fn stop(&self) {
        let mut status = SERVICE_STATUS::default();
        unsafe {
            ControlService(self.0, SERVICE_CONTROL_STOP, &mut status);
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if unsafe { QueryServiceStatus(self.0, &mut status) } == 0
                || status.dwCurrentState == SERVICE_STOPPED
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn install_package(source: &Path, root: &Path, digest: &str) -> io::Result<()> {
    let system = privacy_driver::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_System)?;
    let staged = root
        .parent()
        .ok_or_else(|| io::Error::other("系统组件目录无效"))?
        .join(format!("FlashLink-{}.msi", bundle::nonce()?));
    let result = (|| {
        let mut output = fs::File::create_new(&staged)?;
        std::io::copy(&mut fs::File::open(source)?, &mut output)?;
        output.sync_all()?;
        drop(output);
        if bundle::hash_file(&staged)? != digest {
            return Err(io::Error::other("系统串流组件校验失败"));
        }
        let mut installer = Command::new(system.join("msiexec.exe"));
        installer
            .args(["/i"])
            .arg(&staged)
            .args(["/qn", "/norestart", "REINSTALLMODE=amus"])
            .current_dir(&system)
            .creation_flags(0x08000000);
        if let Some(product) = option_env!("FLASHLINK_STREAM_RUNTIME_PRODUCT") {
            #[link(name = "msi")]
            unsafe extern "system" {
                fn MsiQueryProductStateW(product: *const u16) -> i32;
            }
            // An equal, installed ProductCode is a repair of this build.
            if unsafe { MsiQueryProductStateW(wide(product).as_ptr()) } == 5 {
                installer.arg("REINSTALL=ALL");
            }
        }
        let status = installer.status()?;
        match status.code() {
            Some(0) => Ok(()),
            Some(code) if code == ERROR_SUCCESS_REBOOT_REQUIRED as i32 => {
                Err(io::Error::from_raw_os_error(code))
            }
            _ => Err(io::Error::other(format!("Windows Installer {status}"))),
        }
    })();
    let _ = fs::remove_file(staged);
    result
}

fn verify_installation(root: &Path) -> io::Result<()> {
    if root.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || RUNNER_HASH.is_none_or(|digest| {
            bundle::hash_file(&root.join("tools/sunshinesvc.exe"))
                .ok()
                .as_deref()
                != Some(digest)
        })
        || fs::read(root.join("machine-stream.conf"))?
            != include_bytes!("../assets/machine-stream.conf")
    {
        return Err(io::Error::other("系统串流组件版本不匹配"));
    }
    bundle::verify_bundled_engine(&root.join("sunshine.exe"))
}

pub fn install(pid: u32) -> io::Result<()> {
    let digest = MSI_HASH.ok_or_else(|| io::Error::other("缺少系统串流组件"))?;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let owner = sid(process.as_raw_handle())?;
    let mut session = 0;
    let mut own_session = 0;
    if owner != sid(unsafe { GetCurrentProcess() })?
        || unsafe { ProcessIdToSessionId(pid, &mut session) } == 0
        || unsafe { ProcessIdToSessionId(std::process::id(), &mut own_session) } == 0
        || session == 0
        || session != own_session
        || owner_record().is_ok_and(|registered| registered != owner)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "请使用主机所属的 Windows 帐户准备系统串流组件",
        ));
    }
    let root = runtime_root()?;
    let profile =
        crate::service::profile_dir(&crate::Options::default()).map_err(io::Error::other)?;
    if verify_installation(&root).is_err() {
        let portable = std::env::current_exe()?
            .with_file_name("Sunshine")
            .join(INSTALLER);
        let extracted = profile
            .with_file_name("Engines")
            .join("Current/Sunshine")
            .join(INSTALLER);
        let source = if portable.is_file() {
            portable
        } else {
            extracted
        };
        install_package(&source, &root, digest)?;
        verify_installation(&root)?;
    }
    let directory = root.join("flashlink-config");
    let registry_owner = owner_record().ok();
    if !directory.try_exists()? {
        let stage = root.join(format!("enroll-{}", bundle::nonce()?));
        protected_dir(&stage, &format!("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;GRGX;;;OW)(A;OICI;GRGX;;;{owner})"))?;
        let result = (|| {
            let (cert, key, state) = read_profile(process.as_raw_handle(), &profile)?;
            let _: serde_json::Value = serde_json::from_slice(&state)?;
            fs::write(stage.join("host.pem"), cert)?;
            fs::write(stage.join("host.key"), key)?;
            fs::write(stage.join("state.json"), state)?;
            let credentials =
                Credentials::create(&stage.join("auth.json")).map_err(io::Error::other)?;
            fs::write(stage.join(ACCESS), credentials.authorization)?;
            let enrollment = stage.join("enrollment");
            protected_dir(
                &enrollment,
                "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)",
            )?;
            fs::write(
                enrollment.join("token"),
                format!(
                    "{}{}{}",
                    bundle::nonce()?,
                    bundle::nonce()?,
                    &bundle::nonce()?[..16]
                ),
            )?;
            fs::rename(&stage, &directory)
        })();
        if let Err(error) = result {
            let _ = fs::remove_dir_all(stage);
            return Err(error);
        }
    } else if registry_owner.as_deref() != Some(owner.as_str()) {
        return Err(io::Error::other("系统串流目录尚未关联到当前 Windows 帐户"));
    }
    let service = open_service(SERVICE_ALL_ACCESS)?;
    let service_acl =
        Descriptor::new(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;LCRPWP;;;{owner})"))?;
    let value = wide(&owner);
    let code = unsafe {
        RegSetKeyValueW(
            HKEY_LOCAL_MACHINE,
            wide(REGISTRY).as_ptr(),
            wide("OwnerSid").as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value.as_slice()) as u32,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    unsafe {
        if SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, service_acl.0) == 0
            || ChangeServiceConfigW(
                service.0,
                SERVICE_NO_CHANGE,
                SERVICE_DEMAND_START,
                SERVICE_NO_CHANGE,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn read_profile(process: HANDLE, profile: &Path) -> io::Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    // Open the source as the caller. The elevated process writes only the fixed
    // files in the new, administrator-owned directory.
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    if unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let source = (|| {
        let cert = fs::read(profile.join("flashlink-cert.pem"))?;
        let key = fs::read(profile.join("flashlink-key.pem"))?;
        let state = match fs::read(profile.join("flashlink-state.json")) {
            Ok(state) => state,
            Err(e) if e.kind() == io::ErrorKind::NotFound => b"{}".to_vec(),
            Err(e) => return Err(e),
        };
        Ok((cert, key, state))
    })();
    if unsafe { RevertToSelf() } == 0 {
        std::process::abort();
    }
    source
}

pub fn approve_pair(base: u16, id: &str, pin: &str, name: &str) -> Result<bool, String> {
    let name = URL_SAFE_NO_PAD.encode(name);
    let argument = format!("{PAIR_ARGUMENT} {base} {id} {pin} {name}");
    privacy_driver::launch_elevated(ptr::null_mut(), &argument)
        .map(|code| code == 0)
        .map_err(|e| e.to_string())
}

pub fn enrollment(args: Vec<std::ffi::OsString>) -> Result<(), String> {
    let [base, id, pin, name]: [_; 4] = args.try_into().map_err(|_| "配对参数无效")?;
    let base = base
        .to_str()
        .and_then(|base| base.parse::<u16>().ok())
        .filter(|base| (1032..=65514).contains(base))
        .ok_or("串流端口无效")?;
    let id = id
        .to_str()
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("配对编号无效")?;
    let pin = pin
        .to_str()
        .filter(|pin| pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("PIN 无效")?;
    let name = URL_SAFE_NO_PAD
        .decode(name.to_str().ok_or("设备名称无效")?)
        .map_err(|e| e.to_string())?;
    let name = std::str::from_utf8(&name).map_err(|e| e.to_string())?;
    let runtime = Runtime::find().ok_or("系统串流组件不可用")?;
    let mut api = runtime.api(base)?;
    api.secure_desktop_process()?;
    let token =
        fs::read_to_string(runtime.dir.join("enrollment/token")).map_err(|e| e.to_string())?;
    api.allow_machine_enrollment(token)?;
    if api.respond(id, Some((pin, name)))? {
        Ok(())
    } else {
        Err("设备配对未完成".into())
    }
}

pub struct Runtime {
    pub exe: PathBuf,
    pub dir: PathBuf,
}

impl Runtime {
    pub fn find() -> Option<Self> {
        let root = runtime_root().ok()?;
        if owner_record().ok()? != sid(unsafe { GetCurrentProcess() }).ok()? {
            return None;
        }
        verify_installation(&root).ok()?;
        Some(Self {
            dir: root.join("flashlink-config"),
            exe: root.join("sunshine.exe"),
        })
    }

    pub fn prepare(engine: &Path, profile: &Path) -> Option<Self> {
        if MSI_HASH.is_none() || !engine.with_file_name(INSTALLER).is_file() {
            return None;
        }
        if let Some(runtime) = Self::find() {
            return Some(runtime);
        }
        let attempted = profile.join("stream-runtime-setup");
        // The updater needs a readiness acknowledgement while staging a new
        // version. A request for local consent can wait until the next launch.
        if std::env::var_os("FLASHLINK_UPDATE_BOOT").is_some()
            || fs::read_to_string(&attempted).ok().as_deref() == MSI_HASH
            || !profile.join("flashlink-cert.pem").is_file()
        {
            return None;
        }
        let command = format!("{SETUP_ARGUMENT} {}", std::process::id());
        match privacy_driver::launch_elevated(ptr::null_mut(), &command) {
            Ok(0) => Self::find(),
            Err(error) if error.raw_os_error() == Some(ERROR_CANCELLED as i32) => {
                let _ = fs::write(attempted, MSI_HASH.unwrap_or_default());
                None
            }
            _ => None,
        }
    }

    pub fn start(&self, base: u16, gamepad: bool) -> Result<Lease, String> {
        let service = open_service(SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS)
            .map_err(|e| e.to_string())?;
        let pid = wide(std::process::id().to_string());
        let port = wide(base.to_string());
        let gamepad = wide(if gamepad { "1" } else { "0" });
        let args = [pid.as_ptr(), port.as_ptr(), gamepad.as_ptr()];
        if unsafe { StartServiceW(service.0, args.len() as u32, args.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Lease(service))
    }

    pub fn api(&self, base: u16) -> Result<Api, String> {
        let authorization = fs::read_to_string(self.dir.join(ACCESS)).map_err(|e| e.to_string())?;
        Api::new(
            base,
            &self.dir.join("manager.pem"),
            Credentials { authorization },
        )
    }

    pub fn matches_profile(&self, profile: &Path) -> bool {
        let path = profile.join("flashlink-state.json");
        let current = match bundle::hash_file(&path) {
            Ok(hash) => hash,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        };
        bundle::hash_file(&self.dir.join("state.json"))
            .ok()
            .as_deref()
            == Some(&current)
            || fs::read_to_string(profile.join(ROSTER_CHECKPOINT))
                .ok()
                .as_deref()
                == Some(&current)
    }

    pub fn mirror_roster(&self, profile: &Path) {
        let result = (|| -> io::Result<()> {
            use sha2::{Digest, Sha256};
            let data = fs::read(self.dir.join("state.json"))?;
            let hash = format!("{:x}", Sha256::digest(&data));
            let temporary = profile.join(format!("stream-roster-{}.tmp", bundle::nonce()?));
            fs::write(&temporary, data)?;
            if let Err(error) = fs::rename(&temporary, profile.join("flashlink-state.json")) {
                let _ = fs::remove_file(temporary);
                return Err(error);
            }
            fs::write(profile.join(ROSTER_CHECKPOINT), hash)
        })();
        if let Err(error) = result {
            crate::privacy::record(profile, &format!("stream_roster_sync_failed {error}"));
        }
    }
}

pub struct Lease(Service);
impl Lease {
    pub fn stopped(&self) -> io::Result<bool> {
        let mut status = SERVICE_STATUS::default();
        if unsafe { QueryServiceStatus(self.0 .0, &mut status) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status.dwCurrentState == SERVICE_STOPPED)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub fn process(pid: u32) -> io::Result<OwnedHandle> {
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub fn exit_status(process: &OwnedHandle) -> io::Result<Option<std::process::ExitStatus>> {
    use std::os::windows::process::ExitStatusExt;
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        windows_sys::Win32::Foundation::WAIT_TIMEOUT => Ok(None),
        windows_sys::Win32::Foundation::WAIT_OBJECT_0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(std::process::ExitStatus::from_raw(code)))
        }
        _ => Err(io::Error::last_os_error()),
    }
}

pub fn kill(process: &OwnedHandle) -> io::Result<()> {
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } == 0
        && exit_status(process)?.is_none()
    {
        return Err(io::Error::last_os_error());
    }
    if unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) } != 0 {
        return Err(io::Error::other("等待系统串流引擎退出超时"));
    }
    Ok(())
}
