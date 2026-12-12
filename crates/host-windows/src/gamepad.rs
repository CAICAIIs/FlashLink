//! Detects the ViGEmBus virtual gamepad driver and installs the pinned official release on request.
//!
//! Sunshine can only present a client gamepad to Windows through a virtual gamepad driver. ViGEmBus is
//! the only driver that needs no license, so the host keeps `controller` enabled exactly while that
//! driver is running. Detection is read-only. Setup and in-app driver repair run the
//! official signed installer elevated, only after its pinned SHA-256 matches. The elevated step
//! verifies the installer again inside an administrator-only directory and starts it from there,
//! so nothing can swap the file between the check and the run.
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*,
    Foundation::{
        LocalFree, ERROR_CANCELLED, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS_REBOOT_REQUIRED, HWND,
        WAIT_OBJECT_0,
    },
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::CreateDirectoryW,
    System::{
        Com::{
            CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
            COINIT_DISABLE_OLE1DDE,
        },
        Registry::*,
        Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
    },
    UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};

/// Official ViGEmBus release. The project is archived, so this URL and digest are pinned together:
/// a download that no longer matches is never executed.
pub const INSTALLER_URL: &str =
    "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe";
pub const INSTALLER_SHA256: &str =
    "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a";
pub const INSTALLER_SIZE: u64 = 6_278_576;
const INSTALLER_NAME: &str = "ViGEmBus_1.22.0_x64_x86_arm64.exe";
/// Advanced Installer bootstrapper: no UI, never restart, and keep a log for diagnosis.
const INSTALLER_ARGUMENTS: &[&str] = &["/quiet", "/norestart", "/log"];
const NO_WINDOW: u32 = 0x08000000;
const STARTUP_GRACE: Duration = Duration::from_secs(10);

/// Whether Windows can currently attach a virtual gamepad for a streamed client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The bus device is running: Sunshine may forward client gamepads.
    Ready,
    /// No ViGEmBus device node exists on this machine.
    Missing,
    /// The device node exists and Windows is still starting it.
    Starting,
    /// The device node exists and Windows asks for a restart first.
    RestartRequired,
    /// The device node exists but Windows reports a problem code.
    Problem(u32),
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn device_status(flags: u32, problem: u32) -> State {
    if flags & DN_HAS_PROBLEM != 0 {
        return match problem {
            CM_PROB_NEED_RESTART => State::RestartRequired,
            code => State::Problem(code),
        };
    }
    if flags & DN_STARTED != 0 {
        State::Ready
    } else {
        State::Starting
    }
}

/// The bus is a root-enumerated device whose hardware ID names ViGEmBus. The prefix differs between
/// releases, so match the driver name only.
fn is_vigem_id(id: &str) -> bool {
    id.to_ascii_lowercase().contains("vigembus")
}

struct DeviceSet(HDEVINFO);
impl Drop for DeviceSet {
    fn drop(&mut self) {
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn node() -> SP_DEVINFO_DATA {
    SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as _,
        ..Default::default()
    }
}

/// Rank the states of several matching device nodes; a running node always wins.
fn combine(states: impl IntoIterator<Item = State>) -> State {
    let mut best = State::Missing;
    let rank = |state: State| match state {
        State::Ready => 4,
        State::RestartRequired => 3,
        State::Problem(_) => 2,
        State::Starting => 1,
        State::Missing => 0,
    };
    for state in states {
        if rank(state) > rank(best) {
            best = state;
        }
    }
    best
}

fn device() -> io::Result<State> {
    unsafe {
        let set = DeviceSet(SetupDiGetClassDevsW(
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        ));
        if set.0 == -1 {
            return Err(io::Error::last_os_error());
        }
        let mut found = Vec::new();
        for i in 0.. {
            let mut dev = node();
            if SetupDiEnumDeviceInfo(set.0, i, &mut dev) == 0 {
                let e = io::Error::last_os_error();
                return if e.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) {
                    Ok(combine(found))
                } else {
                    Err(e)
                };
            }
            let mut ids = [0u16; 2048];
            let mut size = 0;
            if SetupDiGetDeviceRegistryPropertyW(
                set.0,
                &dev,
                SPDRP_HARDWAREID,
                ptr::null_mut(),
                ids.as_mut_ptr().cast(),
                size_of_val(&ids) as _,
                &mut size,
            ) == 0
            {
                continue;
            }
            let matches = ids[..size as usize / 2]
                .split(|v| *v == 0)
                .any(|s| is_vigem_id(&String::from_utf16_lossy(s)));
            if !matches {
                continue;
            }
            let (mut flags, mut problem) = (0, 0);
            let result = CM_Get_DevNode_Status(&mut flags, &mut problem, dev.DevInst, 0);
            if result == CR_NO_SUCH_DEVNODE {
                continue;
            }
            if result != CR_SUCCESS {
                return Err(io::Error::other(format!("读取手柄驱动状态失败 ({result})")));
            }
            found.push(device_status(flags, problem));
        }
        unreachable!()
    }
}

/// Current driver state. Reading it never changes the machine.
pub fn detect() -> io::Result<State> {
    device()
}

/// Windows memory integrity (HVCI) blocks some kernel drivers. ViGEmBus is a known offender, so the
/// host warns instead of pretending the driver is risk free.
pub fn memory_integrity() -> bool {
    let key = wide(
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
    );
    let value = wide("Enabled");
    unsafe {
        let mut data = 0u32;
        let mut size = size_of::<u32>() as u32;
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        ) == 0
            && data == 1
    }
}

fn verified(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    if !matches!(file.metadata().map(|m| m.len()), Ok(len) if len == INSTALLER_SIZE) {
        return false;
    }
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher).is_ok()
        && format!("{:x}", hasher.finalize()) == INSTALLER_SHA256
}

/// Download the pinned installer into the host state directory, reusing an already verified copy.
fn download(directory: &Path) -> Result<PathBuf, String> {
    let dir = directory.join("gamepad");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建手柄驱动目录：{e}"))?;
    let target = dir.join(INSTALLER_NAME);
    if verified(&target) {
        return Ok(target);
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| format!("无法准备下载：{e}"))?;
    let temp = dir.join(format!(
        "installer-{:032x}.tmp",
        u128::from_le_bytes(random)
    ));
    let result = (|| -> io::Result<()> {
        let mut file = fs::File::create_new(&temp)?;
        let count = crate::host_update::fetch(INSTALLER_URL, INSTALLER_SIZE, &mut file)?;
        drop(file);
        if count != INSTALLER_SIZE || !verified(&temp) {
            return Err(io::Error::other("下载不完整或 SHA-256 校验失败"));
        }
        fs::rename(&temp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| format!("{e}。已取消安装，请检查网络或 Windows 代理设置后重试。"))?;
    Ok(target)
}

/// Exit codes the elevated copy of this executable uses for its own failures, so they cannot be
/// mistaken for the installer's own exit code.
const PROTECTED_VERIFY_FAILED: u32 = 57005;
const PROTECTED_SETUP_FAILED: u32 = 57006;

/// The elevated entry point. The downloaded installer and the name of the directory to create
/// arrive as ordinary command line arguments, so no path ever becomes script source.
pub const INSTALL_ARGUMENT: &str = "--install-gamepad-driver";

/// The directory the installer is copied into, verified in and started from. Only SYSTEM and the
/// administrators may touch it, so content that has not been verified yet is never readable by
/// another account.
const PROTECTED_OWNER: &str = "O:BA";
const PROTECTED_DACL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Once the installer copy is gone, the directory and the log left in it open up for reading, so
/// the user can open the log path the host reports.
const LOG_READABLE_DACL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
const LOG_NAME: &str = "install.log";

/// ProgramData is the one directory every account may create children in while only
/// administrators can rewrite them, so a brand new directory below it cannot be swapped in.
fn program_data() -> io::Result<PathBuf> {
    unsafe {
        let mut path = ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, ptr::null_mut(), &mut path) < 0
            || path.is_null()
        {
            return Err(io::Error::other("无法定位 ProgramData 目录"));
        }
        let mut len = 0;
        while *path.add(len) != 0 {
            len += 1;
        }
        let owned = OsString::from_wide(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Ok(owned.into())
    }
}

/// A directory name no other account can guess, so nothing can be planted in its place.
fn fresh_dir_name() -> io::Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(format!(
        "FlashLink-gamepad-{:032x}",
        u128::from_le_bytes(random)
    ))
}

/// The elevated copy only accepts the exact directory name shape it generates itself.
fn is_fresh_dir_name(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.strip_prefix("FlashLink-gamepad-")
            .is_some_and(|suffix| {
                suffix.len() == 32
                    && suffix
                        .bytes()
                        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            })
    })
}

/// Creates `dir` with the owner and the access list of `descriptor` applied in the very same
/// call, so the directory never exists with the permissions it would inherit from its parent. A
/// descriptor without an access list is refused, because Windows would then hand the directory
/// the caller's default list. The owner travels inside the descriptor, so nothing has to decide
/// separately whether to apply it.
fn create_directory_with(dir: &Path, descriptor: &str) -> io::Result<()> {
    use windows_sys::Win32::Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        GetSecurityDescriptorDacl, ACL,
    };
    let text = wide(descriptor);
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let mut parsed = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut parsed,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut dacl: *mut ACL = ptr::null_mut();
        let (mut has_dacl, mut dacl_defaulted) = (0, 0);
        GetSecurityDescriptorDacl(parsed, &mut has_dacl, &mut dacl, &mut dacl_defaulted);
        if has_dacl == 0 || dacl.is_null() {
            LocalFree(parsed);
            return Err(io::Error::other("受保护目录的访问列表无效"));
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: parsed,
            bInheritHandle: 0,
        };
        let created = CreateDirectoryW(path.as_ptr(), &attributes);
        let error = io::Error::last_os_error();
        LocalFree(parsed);
        if created == 0 {
            return Err(error);
        }
        Ok(())
    }
}

/// Creates the directory the installer is verified and started from. Both the owner and the
/// complete access list are part of the creation call, so no other account can write into it even
/// for a moment. A token that may not assign the Administrators group as owner fails the whole
/// creation: the elevated copy never falls back to a weaker descriptor.
fn create_protected_directory(dir: &Path) -> io::Result<()> {
    create_directory_with(dir, &format!("{PROTECTED_OWNER}{PROTECTED_DACL}"))
}

/// Copies at most the pinned installer size into the staging directory, so a source that changed
/// between the two opens can never push more than the verified amount of content in there.
fn copy_pinned(input: fs::File, output: &mut fs::File) -> io::Result<u64> {
    io::copy(&mut io::Read::take(input, INSTALLER_SIZE), output)
}

/// Replaces the access list of `path` with the complete list in `descriptor`. Only the list is
/// replaced; the owner stays the one the path already has, so nothing here has to decide about an
/// owner.
fn replace_access_list(path: &Path, descriptor: &str) -> io::Result<()> {
    use windows_sys::Win32::Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };
    let text = wide(descriptor);
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let mut parsed = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut parsed,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut dacl: *mut ACL = ptr::null_mut();
        let (mut has_dacl, mut dacl_defaulted) = (0, 0);
        GetSecurityDescriptorDacl(parsed, &mut has_dacl, &mut dacl, &mut dacl_defaulted);
        if has_dacl == 0 || dacl.is_null() {
            LocalFree(parsed);
            return Err(io::Error::other("日志目录的访问列表无效"));
        }
        let code = SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        );
        LocalFree(parsed);
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        Ok(())
    }
}

/// Opens the directory and the install log left in it for reading. Replacing the list of the
/// directory does not reach a file that already exists, so the log needs its own list.
fn open_log_for_reading(dir: &Path) {
    let _ = replace_access_list(dir, LOG_READABLE_DACL);
    let _ = replace_access_list(&dir.join(LOG_NAME), LOG_READABLE_DACL);
}

/// Lets the elevated copy name an owner other than itself. An administrator token already allows
/// this for the Administrators group; the privilege removes any doubt.
fn enable_take_ownership() {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LUID},
        Security::{
            AdjustTokenPrivileges, LookupPrivilegeValueA, LUID_AND_ATTRIBUTES,
            SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let name = c"SeTakeOwnershipPrivilege";
    unsafe {
        let mut token = ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return;
        }
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        if LookupPrivilegeValueA(ptr::null(), name.as_ptr().cast(), &mut luid) != 0 {
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            AdjustTokenPrivileges(token, 0, &privileges, 0, ptr::null_mut(), ptr::null_mut());
        }
        CloseHandle(token);
    }
}

enum Failure {
    Setup,
    Verify,
}

/// Runs inside the elevated copy of this executable and returns the installer's exit code, or one
/// of the `PROTECTED_*` codes when it could not prepare or verify the copy.
pub fn install_elevated(source: &OsStr, dir_name: &OsStr) -> u32 {
    match install_in_protected_directory(source, dir_name) {
        Ok(code) => code,
        Err(Failure::Verify) => PROTECTED_VERIFY_FAILED,
        Err(Failure::Setup) => PROTECTED_SETUP_FAILED,
    }
}

/// Creates a brand new directory below ProgramData with its final owner and access list, copies
/// the downloaded installer into it, verifies that copy and starts it from there, so nothing can
/// swap the file between the check and the run. The directory stays closed to every other account
/// for the whole copy and verification, and only opens up for reading once the copy is gone and
/// just the install log is left. An elevated process must never delete what it did not create, so
/// both the directory and the copy are only removed when this run made them.
fn install_in_protected_directory(source: &OsStr, dir_name: &OsStr) -> Result<u32, Failure> {
    if !is_fresh_dir_name(dir_name) {
        return Err(Failure::Setup);
    }
    let dir = program_data().map_err(|_| Failure::Setup)?.join(dir_name);
    let copy = dir.join(INSTALLER_NAME);
    // A directory that already exists belongs to someone else, and so does everything in it, so
    // the creation either succeeds as a whole or nothing below is touched at all.
    enable_take_ownership();
    create_protected_directory(&dir).map_err(|_| Failure::Setup)?;
    let mut copy_created = false;
    let outcome = (|| {
        let input = fs::File::open(source).map_err(|_| Failure::Setup)?;
        let mut output = fs::File::create_new(&copy).map_err(|_| Failure::Setup)?;
        copy_created = true;
        let copied = copy_pinned(input, &mut output).map_err(|_| Failure::Setup)?;
        drop(output);
        if copied != INSTALLER_SIZE || !verified(&copy) {
            return Err(Failure::Verify);
        }
        run_verified(&copy, &dir).map_err(|_| Failure::Setup)
    })();
    // The log stays for diagnosis; the installer itself must not outlive the run. Only once the
    // copy is really gone may the directory open up, so nothing unverified is ever readable.
    if copy_created && fs::remove_file(&copy).is_ok() {
        open_log_for_reading(&dir);
    }
    if outcome.is_err() {
        let _ = fs::remove_dir(&dir);
    }
    outcome
}

fn run_verified(installer: &Path, dir: &Path) -> io::Result<u32> {
    Command::new(installer)
        .args(INSTALLER_ARGUMENTS)
        .arg(dir.join(LOG_NAME))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .status()
        .map(|status| status.code().unwrap_or(PROTECTED_SETUP_FAILED as i32) as u32)
}

/// The setup wizard already holds an administrator token. Download directly into
/// a fresh protected directory and never write to a caller-controlled cache.
pub(crate) fn provision() -> Result<State, String> {
    match detect().map_err(|e| format!("无法检查虚拟手柄驱动：{e}"))? {
        state @ (State::Ready | State::RestartRequired) => return Ok(state),
        _ => {}
    }
    let dir = program_data()
        .and_then(|path| fresh_dir_name().map(|name| path.join(name)))
        .map_err(|e| format!("无法准备手柄驱动目录：{e}"))?;
    create_protected_directory(&dir).map_err(|e| format!("无法保护手柄驱动目录：{e}"))?;
    let result = (|| {
        let installer = download(&dir)?;
        let code =
            run_verified(&installer, &dir).map_err(|e| format!("无法启动手柄驱动安装程序：{e}"))?;
        confirm_install(code)
    })();
    // Only files created under the private, newly-created staging directory.
    let _ = fs::remove_dir_all(dir);
    result
}

/// CommandLineToArgvW quoting for one argument, keeping every UTF-16 code unit of a path intact.
fn quote_arg(arg: &OsStr, out: &mut Vec<u16>) {
    let (quote, backslash) = (b'"' as u16, b'\\' as u16);
    out.push(quote);
    let mut slashes = 0usize;
    for unit in arg.encode_wide() {
        if unit == backslash {
            slashes += 1;
            continue;
        }
        let escaped = unit == quote;
        out.extend(std::iter::repeat_n(
            backslash,
            if escaped { slashes * 2 + 1 } else { slashes },
        ));
        out.push(unit);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n(backslash, slashes * 2));
    out.push(quote);
}

/// Verify the installer inside an administrator-only directory and run it elevated from there.
/// Returns the installer's exit code, or one of this executable's own failure codes.
fn launch(installer: &Path, dir_name: &str, window: HWND) -> io::Result<u32> {
    let exe = env::current_exe()?;
    let file: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let verb = wide("runas");
    // Both values travel as arguments of a fixed operation, never as source of a script.
    let mut parameter: Vec<u16> = INSTALL_ARGUMENT.encode_utf16().collect();
    parameter.push(b' ' as u16);
    quote_arg(installer.as_os_str(), &mut parameter);
    parameter.push(b' ' as u16);
    quote_arg(OsStr::new(dir_name), &mut parameter);
    parameter.push(0);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as _,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: window,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: parameter.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    unsafe {
        let hr = CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
        );
        if hr < 0 {
            return Err(io::Error::other(format!(
                "无法初始化 Windows 授权窗口 (0x{:08X})",
                hr as u32
            )));
        }
        let result = ShellExecuteExW(&mut info);
        let error = io::Error::last_os_error();
        CoUninitialize();
        if result == 0 {
            return Err(error);
        }
        if info.hProcess.is_null() {
            return Err(io::Error::other("无法获取手柄驱动安装进程"));
        }
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        let mut code = 0;
        if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}

/// Turn the installer's exit code and the resulting driver state into the host's answer. Only a
/// running device counts as success; a reboot request is reported as such instead of as a failure.
fn outcome(code: u32, state: State) -> Result<State, String> {
    if code == ERROR_SUCCESS_REBOOT_REQUIRED {
        return Ok(State::RestartRequired);
    }
    if code != 0 && matches!(state, State::Ready | State::RestartRequired) {
        return Err(format!("虚拟手柄安装程序返回错误（退出码 {code}）。"));
    }
    match state {
        State::Ready => Ok(State::Ready),
        State::RestartRequired => Ok(State::RestartRequired),
        State::Missing => Err(format!(
            "安装程序已结束（退出码 {code}），但未检测到虚拟手柄驱动。"
        )),
        State::Starting => Err(format!(
            "安装程序已结束（退出码 {code}），虚拟手柄驱动仍在启动，请稍后重试。"
        )),
        State::Problem(problem) => Err(format!(
            "安装程序已结束（退出码 {code}），虚拟手柄驱动状态异常（问题代码 {problem}）。"
        )),
    }
}

/// Install the pinned driver on explicit user request and report what Windows ended up with.
pub fn install(directory: &Path, window: HWND) -> Result<State, String> {
    if detect().map_err(|e| format!("无法检查虚拟手柄驱动：{e}"))? == State::Ready {
        return Ok(State::Ready);
    }
    let installer = download(directory)?;
    let dir_name = fresh_dir_name().map_err(|e| format!("无法准备受保护目录：{e}"))?;
    let log = program_data()
        .map_err(|e| format!("无法准备受保护目录：{e}"))?
        .join(&dir_name)
        .join(LOG_NAME);
    let code = launch(&installer, &dir_name, window).map_err(|e| {
        if e.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            "已取消管理员授权，未安装虚拟手柄驱动。".to_owned()
        } else {
            format!("无法启动手柄驱动安装程序：{e}")
        }
    })?;
    if code == PROTECTED_VERIFY_FAILED {
        return Err(format!(
            "安装包在受保护目录中未通过校验，已取消安装。日志：{}",
            log.display()
        ));
    }
    if code == PROTECTED_SETUP_FAILED {
        return Err(format!(
            "无法在受保护目录中准备手柄驱动安装程序。日志：{}",
            log.display()
        ));
    }
    confirm_install(code).map_err(|error| format!("{error}日志：{}", log.display()))
}

fn confirm_install(code: u32) -> Result<State, String> {
    if code == ERROR_SUCCESS_REBOOT_REQUIRED {
        return Ok(State::RestartRequired);
    }
    // The bus device can take a moment to appear after the installer returns.
    let deadline = Instant::now() + STARTUP_GRACE;
    loop {
        let state = detect().map_err(|e| format!("无法复查虚拟手柄驱动状态：{e}"))?;
        if code != 0
            || !matches!(state, State::Missing | State::Starting)
            || Instant::now() >= deadline
        {
            return outcome(code, state);
        }
        thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_device_is_the_only_ready_state() {
        assert_eq!(device_status(DN_STARTED, 0), State::Ready);
        assert_eq!(device_status(0, 0), State::Starting);
        assert_eq!(
            device_status(DN_STARTED | DN_HAS_PROBLEM, CM_PROB_NEED_RESTART),
            State::RestartRequired
        );
        assert_eq!(
            device_status(DN_STARTED | DN_HAS_PROBLEM, CM_PROB_DISABLED),
            State::Problem(CM_PROB_DISABLED)
        );
        // A stale problem code must not mask a device that started cleanly.
        assert_eq!(device_status(DN_STARTED, CM_PROB_DISABLED), State::Ready);
    }

    #[test]
    fn hardware_ids_match_every_vigembus_release() {
        assert!(is_vigem_id(r"Nefarius\ViGEmBus\Gen1"));
        assert!(is_vigem_id(r"Root\ViGEmBus"));
        assert!(is_vigem_id("nefarius\\vigembus\\gen1"));
        assert!(!is_vigem_id(r"Root\MttVDD"));
        assert!(!is_vigem_id(r"USB\VID_045E&PID_028E"));
        assert!(!is_vigem_id(""));
    }

    #[test]
    fn a_running_node_wins_over_stale_ones() {
        assert_eq!(combine([State::Problem(43), State::Ready]), State::Ready);
        assert_eq!(
            combine([State::Starting, State::RestartRequired]),
            State::RestartRequired
        );
        assert_eq!(
            combine([State::Missing, State::Problem(22)]),
            State::Problem(22)
        );
        assert_eq!(combine([]), State::Missing);
    }

    #[test]
    fn only_a_running_driver_or_a_reboot_request_counts_as_installed() {
        assert_eq!(outcome(0, State::Ready), Ok(State::Ready));
        assert_eq!(outcome(3010, State::Ready), Ok(State::RestartRequired));
        assert!(outcome(1603, State::Ready).unwrap_err().contains("1603"));
        assert_eq!(outcome(3010, State::Missing), Ok(State::RestartRequired));
        assert_eq!(
            outcome(3010, State::RestartRequired),
            Ok(State::RestartRequired)
        );
        for state in [State::Missing, State::Starting, State::Problem(43)] {
            let error = outcome(1, state).unwrap_err();
            assert!(error.contains("退出码 1"), "{error}");
        }
    }

    #[test]
    fn the_pinned_installer_is_a_github_release_with_a_full_digest() {
        assert_eq!(INSTALLER_SHA256.len(), 64);
        assert!(INSTALLER_SHA256
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));
        assert!(INSTALLER_URL.starts_with(
            "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_"
        ));
        assert!(INSTALLER_URL.ends_with(INSTALLER_NAME));
        assert!(INSTALLER_SIZE > 1_000_000);
    }

    /// Read-only smoke test: reports what this machine actually has, without asserting a state.
    #[test]
    fn detection_answers_on_this_machine() {
        let state = detect().expect("enumerate devices");
        println!(
            "ViGEmBus: {state:?}, memory integrity: {}",
            memory_integrity()
        );
    }

    #[test]
    fn the_installer_path_reaches_the_elevated_process_as_an_argument() {
        let path = OsStr::new(r"C:\Users\O’Connor\state\gamepad\ViGEmBus_1.22.0_x64_x86_arm64.exe");
        let mut command: Vec<u16> = INSTALL_ARGUMENT.encode_utf16().collect();
        command.push(b' ' as u16);
        quote_arg(path, &mut command);
        command.push(0);
        unsafe {
            let mut count = 0;
            let argv = CommandLineToArgvW(command.as_ptr(), &mut count);
            assert!(!argv.is_null(), "the elevated command line must parse");
            let args: Vec<OsString> = (0..count as usize)
                .map(|i| {
                    let arg = *argv.add(i);
                    let mut len = 0;
                    while *arg.add(len) != 0 {
                        len += 1;
                    }
                    OsString::from_wide(std::slice::from_raw_parts(arg, len))
                })
                .collect();
            LocalFree(argv.cast());
            assert_eq!(
                args,
                vec![OsString::from(INSTALL_ARGUMENT), path.to_owned()]
            );
        }
    }

    #[test]
    fn command_line_quoting_follows_the_windows_rules() {
        let quoted = |arg: &str| {
            let mut out = Vec::new();
            quote_arg(OsStr::new(arg), &mut out);
            String::from_utf16(&out).unwrap()
        };
        assert_eq!(quoted(r"C:\state folder\"), "\"C:\\state folder\\\\\"");
        assert_eq!(quoted("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn only_a_fresh_directory_name_below_program_data_is_accepted() {
        let name = fresh_dir_name().unwrap();
        assert!(is_fresh_dir_name(OsStr::new(&name)), "{name}");
        assert_ne!(name, fresh_dir_name().unwrap());
        for rejected in [
            "FlashLink-gamepad-",
            "FlashLink-gamepad-..\\..\\Windows",
            "gamepad",
            "FlashLink-gamepad-0000000000000000000000000000000",
        ] {
            assert!(!is_fresh_dir_name(OsStr::new(rejected)), "{rejected}");
        }
        assert!(!is_fresh_dir_name(OsStr::new(&format!(
            "FlashLink-gamepad-{}",
            "A".repeat(32)
        ))));
    }

    #[test]
    fn the_staging_directory_is_closed_to_everyone_but_system_and_administrators() {
        assert_eq!(PROTECTED_OWNER, "O:BA");
        fn grants(list: &str) -> Vec<&str> {
            list.strip_prefix("D:P")
                .expect("inheritance must be removed")
                .split('(')
                .filter(|entry| !entry.is_empty())
                .collect()
        }
        // Content that has not been verified yet must not be readable by another account.
        assert_eq!(
            grants(PROTECTED_DACL),
            ["A;OICI;FA;;;SY)", "A;OICI;FA;;;BA)"]
        );
        // Only the log the host points at opens up afterwards, and only for reading.
        assert_eq!(
            grants(LOG_READABLE_DACL),
            [
                "A;OICI;FA;;;SY)",
                "A;OICI;FA;;;BA)",
                "A;OICI;0x1200a9;;;BU)",
            ]
        );
        for bit in [0x2u32, 0x4, 0x10, 0x100, 0x10000, 0x40000, 0x80000] {
            assert_eq!(0x1200a9 & bit, 0, "users must not get {bit:#x}");
        }
    }

    #[test]
    fn the_copy_into_the_staging_directory_stops_at_the_pinned_size() {
        let dir = env::temp_dir().join(format!("flashlink-gamepad-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // A source that grew between the two opens must not reach the staging directory past the
        // size the host pinned.
        let source = dir.join("source.bin");
        fs::write(&source, vec![0x5Au8; INSTALLER_SIZE as usize + 4096]).unwrap();
        let mut output = fs::File::create(dir.join("copy.bin")).unwrap();
        let copied = copy_pinned(fs::File::open(&source).unwrap(), &mut output).unwrap();
        drop(output);
        assert_eq!(copied, INSTALLER_SIZE);
        assert_eq!(
            fs::metadata(dir.join("copy.bin")).unwrap().len(),
            INSTALLER_SIZE
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// The owner and the access entries Windows actually stored on `dir`, read back from disk.
    fn read_security(dir: &Path) -> (String, Vec<(u32, String)>, bool) {
        use windows_sys::Win32::Security::{
            AclSizeInformation,
            Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT},
            GetAce, GetAclInformation, GetSecurityDescriptorControl, ACCESS_ALLOWED_ACE, ACL,
            ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION, INHERITED_ACE,
            OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED,
        };
        // ACCESS_ALLOWED_ACE_TYPE, which windows-sys does not export.
        const ACCESS_ALLOWED: u8 = 0;
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let mut descriptor = ptr::null_mut();
            let mut owner: PSID = ptr::null_mut();
            let mut dacl: *mut ACL = ptr::null_mut();
            assert_eq!(
                GetNamedSecurityInfoW(
                    path.as_ptr(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    ptr::null_mut(),
                    &mut dacl,
                    ptr::null_mut(),
                    &mut descriptor,
                ),
                0
            );
            assert!(!owner.is_null());
            assert!(!dacl.is_null());
            let sid_text = |sid: PSID| {
                let mut text: *mut u16 = ptr::null_mut();
                assert_ne!(ConvertSidToStringSidW(sid, &mut text), 0);
                let mut len = 0;
                while *text.add(len) != 0 {
                    len += 1;
                }
                let owned = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
                LocalFree(text.cast());
                owned
            };
            let owner = sid_text(owner);
            let (mut control, mut revision) = (0u16, 0u32);
            assert_ne!(
                GetSecurityDescriptorControl(descriptor, &mut control, &mut revision),
                0
            );
            let mut size = ACL_SIZE_INFORMATION::default();
            assert_ne!(
                GetAclInformation(
                    dacl,
                    (&mut size as *mut ACL_SIZE_INFORMATION).cast(),
                    size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                ),
                0
            );
            let mut entries = Vec::new();
            for index in 0..size.AceCount {
                let mut ace: *mut core::ffi::c_void = ptr::null_mut();
                assert_ne!(GetAce(dacl, index, &mut ace), 0);
                let ace = &*(ace as *const ACCESS_ALLOWED_ACE);
                assert_eq!(ace.Header.AceType, ACCESS_ALLOWED);
                // An inherited entry would mean the list of the parent survived the creation.
                assert_eq!(ace.Header.AceFlags & INHERITED_ACE as u8, 0);
                let entry_sid: PSID = (&ace.SidStart as *const u32).cast_mut().cast();
                entries.push((ace.Mask, sid_text(entry_sid)));
            }
            LocalFree(descriptor);
            (owner, entries, control & SE_DACL_PROTECTED != 0)
        }
    }

    #[test]
    fn a_new_directory_is_created_with_its_final_owner_and_access_list() {
        use windows_sys::Win32::Foundation::ERROR_INVALID_OWNER;
        let dir = env::temp_dir().join(format!("flashlink-gamepad-acl-{}", std::process::id()));
        let _ = fs::remove_dir(&dir);
        // An administrator may name the Administrators group as owner. A filtered token may not,
        // and then the creation has to fail outright instead of leaving a directory behind that
        // still carries the inherited list of its parent.
        let owned = match create_protected_directory(&dir) {
            Ok(()) => true,
            Err(e) => {
                assert_eq!(e.raw_os_error(), Some(ERROR_INVALID_OWNER as i32), "{e}");
                assert!(
                    !dir.exists(),
                    "a refused creation must leave nothing behind"
                );
                create_directory_with(&dir, PROTECTED_DACL).expect("access list alone");
                false
            }
        };
        let (owner, mut entries, protected) = read_security(&dir);
        println!("protected directory: owner {owner}, named administrators: {owned}, entries {entries:?}");
        if owned {
            assert_eq!(
                owner, "S-1-5-32-544",
                "the administrators must own the directory"
            );
        }
        entries.sort();
        assert_eq!(
            entries,
            vec![
                (0x1F01FF, "S-1-5-18".to_owned()),
                (0x1F01FF, "S-1-5-32-544".to_owned()),
            ],
            "no ordinary account may read the staging directory"
        );
        assert!(protected, "the inherited list of the parent must be gone");
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn the_install_log_opens_up_for_reading_after_the_run() {
        // A closed directory cannot even be written to by a standard user, so the log is created
        // first and the closed list is applied afterwards, exactly as the staging run leaves it.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("flashlink-gamepad-log-{stamp}"));
        fs::create_dir(&dir).unwrap();
        let log = dir.join(LOG_NAME);
        fs::write(&log, b"log").unwrap();
        replace_access_list(&dir, PROTECTED_DACL).unwrap();
        replace_access_list(&log, PROTECTED_DACL).unwrap();
        assert_eq!(read_security(&log).1.len(), 2);
        open_log_for_reading(&dir);
        let (_, entries, protected) = read_security(&dir);
        assert!(protected);
        assert_eq!(entries.len(), 3);
        // Replacing the list of the directory does not reach a file that already exists, so the
        // log has to be readable on its own.
        let (_, log_entries, _) = read_security(&log);
        assert!(
            log_entries
                .iter()
                .any(|(mask, sid)| *mask == 0x1200A9 && sid == "S-1-5-32-545"),
            "{log_entries:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
