//! The guard runs outside Sunshine's kill-on-close job. Its stdin is a private, inherited pipe;
//! closing the host drops the pipe, even when the GUI is killed before doing normal cleanup.
use super::{
    desktop_icons::{Alignment, DesktopIcons},
    lan::{VirtualSize, VIRTUAL_DESKTOP_TIMEOUT},
    privacy_display::{self, DisplayCheck, Target, Topology},
    privacy_driver, privacy_shutdown,
    privacy_time::{State, Timer},
    privacy_vdd_protocol, privacy_vdd_service,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Write},
    mem::size_of,
    os::windows::{
        io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    ptr,
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, WAIT_OBJECT_0},
    System::{
        RemoteDesktop::*,
        Threading::{
            GetCurrentProcess, GetProcessId, TerminateProcess, WaitForSingleObject,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
        },
    },
};

pub const ENGINE_EXIT: u32 = 0xF104;
pub const MARKER: &str = "privacy-restore.pending";
pub const DEFERRED_MARKER: &str = "privacy-database-restore.pending";
const MANUAL: &str = "privacy-local-restore.request";

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Journal {
    transaction: String,
    targets: Vec<Target>,
    /// `LogonTime` of the Windows session that started this transaction. A completed
    /// shutdown, logoff or reboot always starts a new logon, so a different value proves
    /// the private desktop can no longer be on screen. `None` keeps journals written by
    /// earlier versions protecting exactly as before.
    #[serde(default)]
    logon: Option<i64>,
}
impl Journal {
    fn read_from(dir: &Path, name: &str) -> Result<Self, String> {
        serde_json::from_slice(&fs::read(dir.join(name)).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
    fn read(dir: &Path) -> Result<Self, String> {
        Self::read_from(dir, MARKER)
    }
    fn save_at(&self, dir: &Path, name: &str) -> Result<(), String> {
        let temp = dir.join(format!("privacy-{}-{name}.tmp", self.transaction));
        let _ = fs::remove_file(&temp);
        let mut file = File::create_new(&temp).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        let dest = dir.join(name);
        if dest.exists() {
            fs::remove_file(&dest).map_err(|e| e.to_string())?;
        }
        fs::rename(&temp, &dest).map_err(|e| e.to_string())
    }
    fn save(&self, dir: &Path) -> Result<(), String> {
        self.save_at(dir, MARKER)
    }
    fn restored(&self) -> bool {
        Topology::active()
            .and_then(|s| s.targets())
            .is_ok_and(|s| s == self.targets)
    }
    /// Windows can recall the original targets while leaving icons and
    /// windows reflowed, including when enabling the driver failed halfway.
    /// Only a live guard has a snapshot of that desktop.
    fn finish_if_restored(&self, dir: &Path, icons: Option<&DesktopIcons>) -> Result<bool, String> {
        if !self.restored() {
            return Ok(false);
        }
        if let Some(icons) = icons {
            thread::sleep(Duration::from_millis(500));
            if !self.restored() || privacy_shutdown::ending() {
                return Ok(false);
            }
            icons.finish();
            if !self.restored() {
                return Ok(false);
            }
        }
        self.clear(dir)?;
        Ok(true)
    }
    fn clear(&self, dir: &Path) -> Result<(), String> {
        fs::remove_file(dir.join(MARKER)).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(dir.join(MANUAL));
        record(dir, "restored");
        Ok(())
    }
    fn defer_database_restore(&self, dir: &Path) -> Result<(), String> {
        // Persist the deferred Set-A target layout BEFORE clearing MARKER so a crash
        // between file operations never loses the record needed to clean DB[Set A]
        // when the unplugged external monitor is reconnected later.
        self.save_at(dir, DEFERRED_MARKER)?;
        fs::remove_file(dir.join(MARKER)).map_err(|e| e.to_string())?;
        let _ = fs::remove_file(dir.join(MANUAL));
        record(dir, "restored_deferred");
        Ok(())
    }
}

pub fn record(dir: &Path, event: &str) {
    if let Ok(mut file) = OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join("privacy-events.log"))
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(file, "{secs} {event}");
    }
}
/// UOI_IO checks whether our own desktop receives input, including while Windows
/// is displaying consent on another desktop. The thread owns the borrowed handle.
pub fn input_desktop_restricted() -> bool {
    use windows_sys::Win32::System::{
        StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_IO},
        Threading::GetCurrentThreadId,
    };
    let mut receives_input: i32 = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_IO,
            (&raw mut receives_input).cast(),
            size_of::<i32>() as u32,
            ptr::null_mut(),
        )
    };
    ok != 0 && receives_input == 0 && locked() == Some(false)
}

pub fn locked() -> Option<bool> {
    let mut session = 0;
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 {
        return None;
    }
    let details = session_details(session).ok()?;
    if details.SessionState == WTSDisconnected
        || details.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK
    {
        Some(true)
    } else if details.SessionState == WTSActive
        && details.SessionFlags as u32 == WTS_SESSIONSTATE_UNLOCK
    {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn session_details(session: u32) -> io::Result<WTSINFOEX_LEVEL1_W> {
    unsafe {
        let (mut buffer, mut len) = (ptr::null_mut(), 0);
        if WTSQuerySessionInformationW(
            ptr::null_mut(),
            session,
            WTSSessionInfoEx,
            &mut buffer,
            &mut len,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = if len as usize >= size_of::<WTSINFOEXW>() && !buffer.is_null() {
            let info = &*buffer.cast::<WTSINFOEXW>();
            (info.Level == 1).then(|| info.Data.WTSInfoExLevel1)
        } else {
            None
        };
        WTSFreeMemory(buffer.cast());
        result
            .filter(|d| d.SessionId == session)
            .ok_or_else(|| io::Error::other("无法确认桌面会话"))
    }
}

/// Only a positive `LogonTime` identifies a logon. WTS can report `0` for a session it
/// cannot describe, and the helper service refuses such a session, so an unusable value must
/// never look like a different logon.
fn usable_logon(logon: i64) -> Option<i64> {
    (logon > 0).then_some(logon)
}

/// `LogonTime` of the session this process runs in.
fn current_logon() -> Option<i64> {
    let mut session = 0;
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 {
        return None;
    }
    session_details(session)
        .ok()
        .and_then(|d| usable_logon(d.LogonTime))
}

/// A lock only protects a private desktop that may still be on screen. Windows ending the
/// session, or a new logon after a completed shutdown, logoff or reboot, means nothing
/// private remains: locking then cancels a shutdown and strands a fresh logon on the lock
/// screen. An unidentified owner or session keeps the original protection.
fn needs_lock(owner_logon: Option<i64>, current_logon: Option<i64>, ending: bool) -> bool {
    !ending
        && !matches!((owner_logon, current_logon), (Some(owner), Some(current)) if owner != current)
}

fn restore(
    dir: &Path,
    journal: &Journal,
    original: Option<&Topology>,
    icons: Option<&DesktopIcons>,
    local_override: bool,
) -> Result<(), String> {
    let mut reported = false;
    // One disable request at a time, at a low rate: a helper that was busy or refused once may
    // succeed later, and the journal cannot be retired before the display is off. The reply is
    // awaited off this thread, so a helper that stopped answering cannot delay a shutdown.
    let mut pending: Option<mpsc::Receiver<Option<privacy_vdd_protocol::Response>>> = None;
    let mut next_disable = Instant::now();
    loop {
        if privacy_shutdown::ending() {
            // Windows ended the session while this recovery was already running. Retrying every
            // second until Windows terminates this process would only delay the shutdown.
            restore_for_ending(dir, journal, original, ending_deadline());
            return Ok(());
        }
        // A journal may only be retired once the managed virtual display is confirmed off:
        // Windows switches the layout again when a still-enabled one disappears.
        let off = virtual_display_off();
        if !off {
            if let Some(rx) = &pending {
                match rx.try_recv() {
                    Ok(outcome) => {
                        privacy_display::log_vdd_lease(
                            dir,
                            "disable",
                            "dynamic",
                            disable_status(outcome.as_ref()),
                        );
                        pending = None;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => pending = None,
                }
            }
            if pending.is_none() && Instant::now() >= next_disable {
                pending = Some(request_disable(local_override));
                next_disable = Instant::now() + DISABLE_RETRY;
            }
        } else {
            pending = None;
        }
        let manual = locked() == Some(false)
            && fs::read_to_string(dir.join(MANUAL)).is_ok_and(|s| s == journal.transaction);
        let log_dir = (!reported).then_some(dir);
        if !journal.restored() {
            if let Some(topo) = original {
                let _ = topo.restore(log_dir);
            }
            if !journal.restored() {
                let _ = privacy_display::restore_targets(log_dir, &journal.targets);
            }
            if !journal.restored() && !Topology::active().is_ok_and(|s| s.has_physical_output()) {
                let _ = privacy_display::restore_database(log_dir);
            }
        }
        if off && journal.finish_if_restored(dir, icons)? {
            if reported {
                privacy_display::log_restore_recovered(dir, manual);
            }
            return Ok(());
        }
        if manual && off && Topology::active().is_ok_and(|s| s.has_physical_output()) {
            if reported {
                privacy_display::log_restore_recovered(dir, true);
            }
            return journal.defer_database_restore(dir);
        }
        if !reported {
            record(dir, "restore_pending");
            reported = true;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

/// One budget for everything Windows still lets this process do. Releasing the virtual
/// display waits for the helper's reply, so a helper that stops the display driver slowly
/// must not consume the whole budget and leave the physical restore no chance to start.
const ENDING_BUDGET: Duration = Duration::from_secs(4);

fn ending_deadline() -> Instant {
    Instant::now() + ENDING_BUDGET
}

/// True when no dynamically managed virtual display can still switch this layout: either
/// this host never managed one, or every `Root\MttVDD` device node is confirmed disabled.
/// Windows switches the layout again when a still-enabled virtual display disappears, so a
/// journal may only be retired once this holds.
///
/// The device node state is authoritative here. A display-path query depends on identifying
/// every adapter, so one unrelated monitor whose hardware ID cannot be read would otherwise
/// keep a completed recovery from ever retiring its journal. A state that cannot be read
/// still never counts as off.
fn virtual_display_off() -> bool {
    !privacy_driver::uses_flashlink_directory()
        || privacy_vdd_service::mttvdd_device_enabled().is_ok_and(|enabled| !enabled)
}

/// Wait up to `timeout` for [virtual_display_off].
fn virtual_display_settled(dir: &Path, timeout: Duration) -> bool {
    if !privacy_driver::uses_flashlink_directory() {
        return true;
    }
    let start = Instant::now();
    loop {
        if virtual_display_off() {
            return true;
        }
        if start.elapsed() >= timeout {
            privacy_display::log_vdd_lease(dir, "wait_off", "dynamic", "timeout");
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// How long a normal recovery waits before asking the helper again.
const DISABLE_RETRY: Duration = Duration::from_secs(3);

/// One disable request whose reply is awaited off this thread, so a helper that stopped
/// answering cannot keep this recovery from noticing a shutdown.
fn request_disable(local_override: bool) -> mpsc::Receiver<Option<privacy_vdd_protocol::Response>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(privacy_vdd_service::ensure_disabled_if_managed(
            local_override,
        ));
    });
    rx
}

fn disable_status(outcome: Option<&privacy_vdd_protocol::Response>) -> &'static str {
    match outcome {
        Some(privacy_vdd_protocol::Response::Ok) => "ok",
        Some(privacy_vdd_protocol::Response::Busy) => "busy",
        Some(privacy_vdd_protocol::Response::Unmanaged) => "unmanaged",
        Some(privacy_vdd_protocol::Response::Err(_)) => "err",
        Some(privacy_vdd_protocol::Response::Ready(_)) => "err",
        None => "no_reply",
    }
}

/// Ask the helper to disable the managed virtual display and wait for its reply off this
/// thread: a helper that stops answering while Windows ends this session must not keep this
/// recovery from noticing the shutdown and restoring what it can. Returns the helper's
/// answer, or `None` when it did not answer before the session started ending.
fn ensure_disabled_until_ending(
    dir: &Path,
    local_override: bool,
) -> Option<privacy_vdd_protocol::Response> {
    let rx = request_disable(local_override);
    loop {
        if privacy_shutdown::ending() {
            record(dir, "lease_disable_deferred");
            return None;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(outcome) => return outcome,
            // An unknown outcome must keep the journal, exactly like a missing reply.
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Tell the helper that Windows is ending this session, then release the virtual display.
/// Both wait for the helper, so they run off this thread and share the ending budget: a
/// stuck helper leaves the journal for the next logon instead of blocking the shutdown.
fn finish_lease_for_ending(
    dir: &Path,
    lease: Option<privacy_vdd_service::VddLease>,
    deadline: Instant,
) {
    let Some(mut active) = lease else {
        return;
    };
    let log = dir.to_path_buf();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // The notice comes first: a lease lost before its release must never disconnect a
        // session Windows is already closing.
        let ending = active.ending().is_ok();
        privacy_display::log_vdd_lease(
            &log,
            "ending",
            "dynamic",
            if ending { "ok" } else { "err" },
        );
        let status = if active.release().is_ok() {
            "ok"
        } else {
            "err"
        };
        privacy_display::log_vdd_lease(&log, "release", "dynamic", status);
        // Give the device time to disappear before the restore starts: Windows switches the
        // layout again when it does, and only then may the journal be retired.
        let _ = virtual_display_settled(&log, Duration::from_secs(3));
        let _ = tx.send(());
    });
    // Half the budget at most, so a stuck helper still leaves time to restore the display.
    let budget = deadline.saturating_duration_since(Instant::now()) / 2;
    if rx.recv_timeout(budget).is_err() {
        record(dir, "lease_release_deferred");
    }
}

/// Windows is ending this session: never lock, never terminate the engine and never retry
/// until Windows gives up. Restore what can be restored before `deadline` and leave any
/// remainder to the next logon, which recovers it without locking.
///
/// The journal is retired only while the managed virtual display is confirmed off and the
/// active layout matches it. Windows switches the layout again when a still-enabled virtual
/// display disappears, so a release that never completed keeps the journal for the next
/// logon instead of retiring it on a layout that is about to change.
fn restore_for_ending(
    dir: &Path,
    journal: &Journal,
    original: Option<&Topology>,
    deadline: Instant,
) {
    loop {
        if virtual_display_off() && journal.restored() {
            let _ = journal.clear(dir);
            return;
        }
        if !journal.restored() {
            if let Some(topo) = original {
                let _ = topo.restore(Some(dir));
            }
            if !journal.restored() {
                let _ = privacy_display::restore_targets(Some(dir), &journal.targets);
            }
            if virtual_display_off() && journal.restored() {
                let _ = journal.clear(dir);
                return;
            }
        }
        if Instant::now() >= deadline {
            record(dir, "restore_deferred_to_next_logon");
            return;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn restore_while_connected(
    dir: &Path,
    journal: &Journal,
    original: &Topology,
    icons: &DesktopIcons,
) -> Result<bool, String> {
    let deadline = Instant::now() + Duration::from_secs(14);
    // On multi-monitor hosts, hand off through primary-only first so Sunshine drops MttVDD
    // (or any transient secondary screen during HDMI wake-up) and locks onto the original
    // primary display before secondary displays are re-attached.
    if original.path_count() > 1 {
        let handoff_deadline = Instant::now() + Duration::from_secs(9);
        let mut primary_stable_since: Option<Instant> = None;
        let mut next_write = Instant::now();
        while Instant::now() < handoff_deadline
            && !privacy_shutdown::ending()
            && locked() == Some(false)
        {
            if Topology::active().is_ok_and(|now| original.matches_primary_only(&now)) {
                let since = *primary_stable_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(1800) {
                    break;
                }
            } else {
                primary_stable_since = None;
                if Instant::now() >= next_write {
                    if original.restore_primary_only(Some(dir)).is_ok() {
                        // Allow HDMI/DP link training to complete without spamming mode sets.
                        next_write = Instant::now() + Duration::from_millis(1500);
                    } else {
                        let _ = privacy_display::restore_targets(Some(dir), &journal.targets);
                        next_write = Instant::now() + Duration::from_millis(750);
                    }
                }
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    let mut next_write = Instant::now();
    while Instant::now() < deadline && !privacy_shutdown::ending() && locked() == Some(false) {
        if journal.finish_if_restored(dir, Some(icons))? {
            return Ok(true);
        }
        if Instant::now() >= next_write {
            if original.restore(Some(dir)).is_ok() {
                next_write = Instant::now() + Duration::from_millis(1500);
            } else {
                let _ = privacy_display::restore_targets(Some(dir), &journal.targets);
                if !journal.restored() && !Topology::active().is_ok_and(|s| s.has_physical_output())
                {
                    let _ = privacy_display::restore_database(Some(dir));
                }
                next_write = Instant::now() + Duration::from_millis(750);
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
    Ok(false)
}

// The host opens the engine once. Only the newly spawned guard receives a
// non-inheritable handle for that exact process, even if its PID is later reused.
fn grant_engine(engine: BorrowedHandle<'_>, guard: &Child) -> io::Result<usize> {
    let mut granted = ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            engine.as_raw_handle(),
            guard.as_raw_handle(),
            &mut granted,
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            0,
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // The value belongs to the child process and must never be closed in the parent.
    Ok(granted as usize)
}

fn receive_engine(pid: u32, reader: &mut impl BufRead) -> Result<OwnedHandle, String> {
    let mut line = String::new();
    std::io::Read::take(reader, 64)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let value: usize = line
        .strip_suffix('\n')
        .and_then(|s| s.strip_prefix("engine "))
        .and_then(|s| s.parse().ok())
        .filter(|n| *n != 0 && *n <= isize::MAX as usize)
        .ok_or("未收到串流引擎句柄")?;
    let raw = value as std::os::windows::io::RawHandle;
    if pid == 0 || pid == std::process::id() || unsafe { GetProcessId(raw) } != pid {
        return Err("串流引擎句柄与本次进程不匹配。".into());
    }
    // Only take Rust ownership of a handle created here. The OS closes the
    // incoming grant when this single-session guard exits.
    let mut owned = ptr::null_mut();
    let process = unsafe { GetCurrentProcess() };
    if unsafe {
        DuplicateHandle(
            process,
            raw,
            process,
            &mut owned,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(owned) })
}
fn stop_engine(engine: &OwnedHandle) {
    unsafe {
        TerminateProcess(engine.as_raw_handle(), ENGINE_EXIT);
    }
}
fn report(s: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{s}");
    let _ = out.flush();
}

// LockWorkStation queues the lock asynchronously. Removing the VDD can light up the
// physical display immediately, so wait for WTS confirmation while still holding its lease.
fn lock_before_restore(dir: &Path, journal: &Journal) -> bool {
    let mut retry = Instant::now();
    let current = current_logon();
    record(dir, "guard_waiting_for_lock");
    loop {
        let state = locked();
        if state == Some(true) {
            record(dir, "guard_lock_confirmed");
            return false;
        }
        // Windows is ending this session, or the session that started this transaction is
        // already gone. LockWorkStation would cancel a shutdown and leave the PC running
        // behind the lock screen, so restore without locking. Only a confirmed unlocked
        // desktop may take the visible local recovery.
        if !needs_lock(journal.logon, current, privacy_shutdown::ending()) {
            record(dir, "guard_restore_without_lock");
            return state == Some(false);
        }
        if state == Some(false)
            && fs::read_to_string(dir.join(MANUAL)).is_ok_and(|id| id == journal.transaction)
        {
            record(dir, "guard_local_restore_confirmed");
            return true;
        }
        if Instant::now() >= retry {
            unsafe { windows_sys::Win32::System::Shutdown::LockWorkStation() };
            retry = Instant::now() + Duration::from_secs(2);
        }
        thread::sleep(Duration::from_millis(150));
    }
}

// A shared deadline also correlates replies on the private pipe. Requests are
// serialized by the host, but a timed-out reply can arrive during a later call.
fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[derive(Clone, Copy)]
struct Resize {
    expires: u128,
    size: VirtualSize,
}

impl Resize {
    fn parse(line: &str) -> Option<Self> {
        let (expires, pixels) = line.strip_prefix("resize ")?.split_once(' ')?;
        Some(Self {
            expires: expires.parse().ok()?,
            size: VirtualSize::parse(pixels)?,
        })
    }

    fn current(&self, confirmed_at: u128, now: u128) -> bool {
        self.expires
            .checked_sub(VIRTUAL_DESKTOP_TIMEOUT.as_millis())
            .is_some_and(|received| {
                confirmed_at <= received && received <= now && now < self.expires
            })
    }

    fn reply(&self, ok: bool) {
        report(&format!("resized {} {ok}", self.expires));
    }
}

enum Control {
    Beat(Instant),
    Resize(Resize),
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardIntent {
    Continue,
    Restore,
    Lock,
}

fn pending_controls(rx: &mpsc::Receiver<Control>, latest: &mut Instant) -> GuardIntent {
    loop {
        match rx.try_recv() {
            Ok(Control::Beat(t)) => *latest = t,
            Ok(Control::Resize(request)) => request.reply(false),
            Ok(Control::End) => return GuardIntent::Restore,
            Err(mpsc::TryRecvError::Empty) => return GuardIntent::Continue,
            Err(mpsc::TryRecvError::Disconnected) => return GuardIntent::Lock,
        }
    }
}

fn release_vdd_lease(dir: &Path, lease: &mut Option<privacy_vdd_service::VddLease>) {
    let Some(active) = lease.take() else {
        return;
    };
    let status = if active.release().is_ok() {
        "ok"
    } else {
        "err"
    };
    privacy_display::log_vdd_lease(dir, "release", "dynamic", status);
    let _ = virtual_display_settled(dir, Duration::from_secs(3));
}

pub fn run(dir: &Path, engine: Option<u32>) -> Result<(), String> {
    let engine = engine
        .map(|pid| receive_engine(pid, &mut io::stdin().lock()))
        .transpose()?;
    let guard_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("privacy-guard.lock"))
        .map_err(|e| e.to_string())?;
    guard_lock
        .try_lock()
        .map_err(|_| "隐私恢复进程已在运行".to_string())?;
    let marker = dir.join(MARKER);
    if marker.try_exists().map_err(|e| e.to_string())? {
        let journal = Journal::read(dir)?;
        // The service keeps the virtual output on an abandoned lease until this
        // login is locked, or its local user explicitly requests visible recovery.
        let local_override = lock_before_restore(dir, &journal);
        let answered = ensure_disabled_until_ending(dir, local_override);
        let vdd_settled = answered.is_some()
            && !privacy_shutdown::ending()
            && virtual_display_settled(dir, Duration::from_secs(2));
        if journal.restored() && vdd_settled {
            return journal.clear(dir);
        }
        if privacy_shutdown::ending() {
            // Windows is ending this session: restore once and leave the remainder to the
            // next logon instead of retrying until Windows terminates this process.
            restore_for_ending(dir, &journal, None, ending_deadline());
            return Ok(());
        }
        return restore(dir, &journal, None, None, local_override);
    }
    let Some(engine) = engine else {
        return Ok(());
    };
    if locked() != Some(false) {
        return Err("请在当前已解锁的 Windows 桌面开启隐私。".into());
    }
    let original = Topology::active()?;
    // Capture the physical pixels and DPI before enabling MttVDD can change the primary.
    let desktop = original.privacy_desktop()?;
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|e| e.to_string())?;
    let journal = Journal {
        transaction: id.iter().map(|b| format!("{b:02x}")).collect(),
        targets: original.targets()?,
        logon: current_logon(),
    };
    // Capture desktop icons and window layout BEFORE enabling dynamic MttVDD,
    // because enabling MttVDD can immediately load a saved virtual-only Set-A layout.
    let icons = DesktopIcons::capture()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            match line {
                Ok(s) if s == "beat" => {
                    if tx.send(Control::Beat(Instant::now())).is_err() {
                        break;
                    }
                }
                Ok(s) if s == "end" => {
                    let _ = tx.send(Control::End);
                    break;
                }
                Ok(s) if s == "ending" => {
                    // The host saw Windows end this session. Never lock afterwards.
                    privacy_shutdown::mark_ending();
                    break;
                }
                Ok(s) if s.starts_with("resize ") => {
                    if let Some(request) = Resize::parse(&s) {
                        if tx.send(Control::Resize(request)).is_err() {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    });
    // Never touch displays if the parent lost its paired stream while preparing this plan.
    let Control::Beat(mut latest) = rx
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| "串流已中断，请重新连接。".to_string())?
    else {
        return Err("已取消切换".into());
    };
    match pending_controls(&rx, &mut latest) {
        GuardIntent::Continue => (),
        GuardIntent::Restore => return Err("已取消切换".into()),
        GuardIntent::Lock => return Err("主机已退出".into()),
    }
    if latest.elapsed() >= super::privacy_time::STALE {
        return Err("连接中断，请重新连接后开启隐私。".into());
    }
    if privacy_shutdown::ending() {
        // Windows ended the session before any display changed.
        return Ok(());
    }
    journal.save(dir)?;
    let mut vdd_lease = match privacy_vdd_service::VddLease::try_acquire() {
        Ok(lease) => {
            privacy_display::log_vdd_lease(
                dir,
                "acquire",
                if lease.is_some() {
                    "dynamic"
                } else {
                    "static_fallback"
                },
                "ok",
            );
            lease
        }
        Err(e) => {
            privacy_display::log_vdd_lease(dir, "acquire", "dynamic", "err");
            // A lost helper reply can follow a successful device-enable. Keep the
            // journal for recovery unless Windows confirms the original targets.
            journal.finish_if_restored(dir, Some(&icons))?;
            return Err(e);
        }
    };
    let dynamic_vdd = vdd_lease.is_some();
    // Windows is ending this session: never lock and never retry until Windows gives up.
    // Release the virtual display, restore what can be restored, and leave the remainder
    // to the next logon.
    let ending = |lease: &mut Option<privacy_vdd_service::VddLease>| -> Result<(), String> {
        record(dir, "guard_session_ending");
        let deadline = ending_deadline();
        finish_lease_for_ending(dir, lease.take(), deadline);
        restore_for_ending(dir, &journal, Some(&original), deadline);
        Ok(())
    };
    let recover_locked = |lease: &mut Option<privacy_vdd_service::VddLease>| -> Result<(), String> {
        if privacy_shutdown::ending() {
            return ending(lease);
        }
        stop_engine(&engine);
        report("RECOVERING");
        lock_before_restore(dir, &journal);
        // Waiting for the lock confirmation can overlap the start of a shutdown.
        if privacy_shutdown::ending() {
            return ending(lease);
        }
        release_vdd_lease(dir, lease);
        restore(dir, &journal, Some(&original), Some(&icons), false)?;
        if !privacy_shutdown::ending() {
            report("RESTORED");
        }
        Ok(())
    };
    let rollback = |vdd_lease: &mut Option<privacy_vdd_service::VddLease>,
                    intent: GuardIntent,
                    e: String|
     -> Result<(), String> {
        // Enabling the VDD can immediately recall a saved private topology, even
        // when preparing or validating the new plan itself fails.
        if intent == GuardIntent::Lock {
            recover_locked(vdd_lease)?;
            return Err(e);
        }
        release_vdd_lease(dir, vdd_lease);
        if journal.finish_if_restored(dir, Some(&icons))? {
            return Err(e);
        }
        if !restore_while_connected(dir, &journal, &original, &icons)? {
            stop_engine(&engine);
            restore(dir, &journal, Some(&original), Some(&icons), false)?;
        }
        Err(e)
    };
    let current_intent = |latest: &mut Instant| match pending_controls(&rx, latest) {
        GuardIntent::Continue
            if latest.elapsed() >= super::privacy_time::STALE || locked() != Some(false) =>
        {
            GuardIntent::Lock
        }
        intent => intent,
    };
    let ready = if dynamic_vdd {
        privacy_display::wait_for_mttvdd_state(dir, true, Duration::from_secs(8))
    } else {
        Ok(())
    };
    let intent = current_intent(&mut latest);
    if let Err(e) = ready {
        return rollback(&mut vdd_lease, intent, e);
    }
    if intent != GuardIntent::Continue {
        return rollback(&mut vdd_lease, intent, "防窥切换已中止。".into());
    }
    let mut plan = match Topology::virtual_only_plan(dir, desktop).and_then(|mut plan| {
        plan.activate(dir)?;
        Ok(plan)
    }) {
        Ok(plan) => plan,
        Err(e) => return rollback(&mut vdd_lease, current_intent(&mut latest), e),
    };
    let started = Instant::now();
    // Display setup can take several seconds. The last controller heartbeat, not a
    // completed Windows mode set, starts the reconnect deadline.
    let mut timer = Timer::new(latest);
    let mut last = State::Playing;
    let mut repair = super::privacy_time::DisplayRepair::default();
    let mut alignment = Alignment::default();
    let mut display_failed = true;
    if plan.still_private(dir, DisplayCheck::Initial) {
        let mut confirming_display = false;
        display_failed = false;
        alignment.update(&icons, plan.desktop_pixels());
        record(dir, "private");
        let mut confirmed_at = unix_ms();
        report("PRIVATE");
        loop {
            let poll = if started.elapsed() < Duration::from_secs(35) {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(250)
            };
            let received = rx.recv_timeout(poll);
            if privacy_shutdown::ending() {
                break;
            }
            if matches!(received, Err(mpsc::RecvTimeoutError::Disconnected)) {
                record(dir, "guard_pipe_closed");
                break;
            }
            let now = Instant::now();
            if locked() != Some(false) {
                record(dir, "guard_desktop_unavailable");
                break;
            }
            if unsafe { WaitForSingleObject(engine.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
                record(dir, "guard_engine_exited");
                break;
            }
            if matches!(received, Ok(Control::End))
                || fs::read_to_string(dir.join(MANUAL)).is_ok_and(|id| id == journal.transaction)
            {
                // END is issued only by the local user or a verified running viewer.
                // The final heartbeat can already be old when its TLS request arrives.
                release_vdd_lease(dir, &mut vdd_lease);
                if restore_while_connected(dir, &journal, &original, &icons)? {
                    report("VISIBLE");
                    return Ok(());
                }
                break;
            }
            if let Ok(Control::Beat(ts)) = received {
                latest = ts;
            }
            let state = timer.tick(
                now,
                matches!(received, Ok(Control::Beat(ts)) if now.duration_since(ts) < Duration::from_secs(1)),
            );
            // Only the guard writes CCD. A resize cannot race our hotplug repair,
            // lease release or restoration, and is never itself a heartbeat.
            if let Ok(Control::Resize(request)) = received {
                let allowed = || {
                    request.current(confirmed_at, unix_ms())
                        && latest.elapsed() < super::privacy_time::STALE
                        && !privacy_shutdown::ending()
                        && locked() == Some(false)
                        && unsafe { WaitForSingleObject(engine.as_raw_handle(), 0) }
                            == windows_sys::Win32::Foundation::WAIT_TIMEOUT
                };
                let ok = if state == State::Playing && !confirming_display && allowed() {
                    plan.resize(dir, request.size, allowed)
                } else {
                    false
                };
                request.reply(ok);
            }
            if !plan.still_private(dir, DisplayCheck::Monitoring) {
                if !confirming_display {
                    report("CONFIRMING");
                    confirming_display = true;
                }
                if state != State::Playing {
                    record(dir, "guard_display_without_lease");
                    break;
                }
                if !repair.can_repair(now) {
                    display_failed = true;
                    record(dir, "guard_display_timeout");
                    break;
                }
                match plan.reapply_if_known_displays(
                    dir,
                    &journal.targets,
                    privacy_vdd_protocol::reapply_persistence(dynamic_vdd),
                ) {
                    Ok(true) => {
                        repair.reapplied(Instant::now());
                        record(dir, "display_reapplied");
                    }
                    Ok(false) => repair.verified(),
                    Err(reason) => {
                        display_failed = true;
                        privacy_display::log_repair_error(dir, &reason);
                        record(dir, "guard_display_changed");
                        break;
                    }
                }
                alignment = Alignment::default();
            } else {
                if confirming_display {
                    confirmed_at = unix_ms();
                    report(if state == State::Playing {
                        "PRIVATE"
                    } else {
                        "GRACE"
                    });
                    confirming_display = false;
                }
                repair.verified();
                alignment.update(&icons, plan.desktop_pixels());
            }
            if state == State::Expired {
                record(dir, "guard_lease_expired");
                break;
            }
            if state != last {
                confirmed_at = unix_ms();
                record(
                    dir,
                    if state == State::Playing {
                        "resumed"
                    } else {
                        "lost"
                    },
                );
                report(if confirming_display {
                    "CONFIRMING"
                } else if state == State::Playing {
                    "PRIVATE"
                } else {
                    "GRACE"
                });
                last = state;
            }
        }
    } else {
        record(dir, "guard_display_changed");
    }
    if privacy_shutdown::ending() {
        return ending(&mut vdd_lease);
    }
    if display_failed && current_intent(&mut latest) != GuardIntent::Lock {
        report("DISPLAY_UNSTABLE");
        release_vdd_lease(dir, &mut vdd_lease);
        if restore_while_connected(dir, &journal, &original, &icons)? {
            report("VISIBLE_FALLBACK");
            return Ok(());
        }
    }
    recover_locked(&mut vdd_lease)
}

pub struct Guard {
    pub last: Instant,
    pub messages: mpsc::Receiver<String>,
    resized: mpsc::Receiver<(u128, bool)>,
    child: Child,
    reader: Option<thread::JoinHandle<()>>,
    pipe: Option<ChildStdin>,
}
impl Guard {
    pub fn start(dir: &Path, engine: BorrowedHandle<'_>, beat: Instant) -> Result<Self, String> {
        let host = std::env::current_exe().map_err(|e| e.to_string())?;
        Self::start_with_host(&host, dir, engine, beat)
    }

    fn start_with_host(
        host: &Path,
        dir: &Path,
        engine: BorrowedHandle<'_>,
        beat: Instant,
    ) -> Result<Self, String> {
        let pid = unsafe { GetProcessId(engine.as_raw_handle()) };
        if pid == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut child = Command::new(host)
            .arg("--privacy-guard")
            .arg(dir)
            .arg(pid.to_string())
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut pipe = child.stdin.take().unwrap();
        if let Err(error) =
            grant_engine(engine, &child).and_then(|handle| writeln!(pipe, "engine {handle}\nbeat"))
        {
            // Dropping stdin ends a guard that did not receive the complete handshake.
            // A guard already recovering an abandoned display must finish independently.
            return Err(format!("无法将串流引擎交给防窥守护进程：{error}"));
        }
        let out = child.stdout.take().unwrap();
        let (tx, messages) = mpsc::channel();
        let (resize_tx, resized) = mpsc::channel();
        let reader = thread::spawn(move || {
            for s in io::BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(result) = s.strip_prefix("resized ") {
                    if let Some((id, ok)) = result.split_once(' ') {
                        if let Ok(id) = id.parse() {
                            let _ = resize_tx.send((id, ok == "true"));
                        }
                    }
                    continue;
                }
                if tx.send(s).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            last: beat,
            messages,
            resized,
            reader: Some(reader),
            child,
            pipe: Some(pipe),
        })
    }
    pub fn beat(&mut self, ts: Instant) {
        if ts > self.last && ts.elapsed() < Duration::from_secs(2) {
            if let Some(pipe) = self.pipe.as_mut() {
                let _ = writeln!(pipe, "beat");
            }
            self.last = ts;
        }
    }
    pub fn ending(&self) -> bool {
        self.pipe.is_none()
    }
    pub fn resize(&mut self, size: VirtualSize, deadline: Instant) -> bool {
        let Some(pipe) = self.pipe.as_mut() else {
            return false;
        };
        let expires = unix_ms()
            + deadline
                .saturating_duration_since(Instant::now())
                .as_millis();
        let (width, height) = size.pixels();
        if Instant::now() >= deadline
            || privacy_shutdown::ending()
            || writeln!(pipe, "resize {expires} {width} {height}").is_err()
        {
            return false;
        }
        while let Ok((id, ok)) = self
            .resized
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if id == expires {
                return ok && Instant::now() < deadline;
            }
        }
        false
    }
    pub fn finish(&mut self, dir: &Path, reason: &str) {
        if self.pipe.is_some() {
            record(dir, reason);
            self.pipe.take();
        }
    }
    pub fn end_by_user(&mut self, dir: &Path) {
        if let Some(mut pipe) = self.pipe.take() {
            record(dir, "guard_user_end");
            let _ = writeln!(pipe, "end");
        }
    }
    /// Windows is ending this session: tell the guard to stop protecting the desktop before
    /// its pipe closes, so it never locks the workstation in the middle of a shutdown.
    pub fn end_for_shutdown(&mut self, dir: &Path) {
        if let Some(mut pipe) = self.pipe.take() {
            record(dir, "guard_session_ending");
            let _ = writeln!(pipe, "ending");
        }
    }
    pub fn exited(&mut self) -> bool {
        if self.child.try_wait().is_ok_and(|v| v.is_some()) {
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
            true
        } else {
            false
        }
    }
}
/// Existing guards own the same lock across the display change and all restoration retries.
/// If that guard died, start one replacement and let the supervisor observe its exit status.
pub fn recover_if_abandoned(dir: &Path) -> Result<Option<Child>, String> {
    // Windows is ending this session: never start a recovery process it will terminate.
    if privacy_shutdown::ending() {
        return Ok(None);
    }
    if !dir.join(MARKER).try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("privacy-guard.lock"))
        .map_err(|e| e.to_string())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(e)) => return Err(e.to_string()),
    }
    if !dir.join(MARKER).try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    Journal::read(dir).map_err(|e| format!("无法读取隐私恢复记录：{e}"))?;
    drop(lock);
    Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg("--privacy-recover")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map(Some)
        .map_err(|e| e.to_string())
}

/// If a previous manual restore completed on a reduced monitor set (e.g. external monitor
/// unplugged), its full pre-privacy layout is retained in `DEFERRED_MARKER` because Windows
/// still stores virtual-only for the original monitor set (Set A). Once all original targets
/// become available again on an unlocked desktop, automatically restore and persist the original
/// layout back to the CCD database and clear the deferred marker.
///
/// Returns `true` when a `SetDisplayConfig` write was attempted so the caller can pace retries.
pub fn reconcile_deferred_restore(dir: &Path) -> bool {
    if !dir.join(DEFERRED_MARKER).try_exists().unwrap_or(false) {
        return false;
    }
    if dir.join(MARKER).try_exists().unwrap_or(false) || locked() != Some(false) {
        return false;
    }
    let Ok(deferred) = Journal::read_from(dir, DEFERRED_MARKER) else {
        return false;
    };
    if !privacy_display::all_targets_available(&deferred.targets) {
        return false;
    }
    // An active layout can be transient. Only retire the journal after a full
    // persistent write succeeds and Windows reports the expected targets.
    if matches!(
        privacy_display::restore_targets(Some(dir), &deferred.targets),
        Ok(true)
    ) && deferred.restored()
        && fs::remove_file(dir.join(DEFERRED_MARKER)).is_ok()
    {
        record(dir, "deferred_database_restored");
    }
    true
}

pub fn request_local_restore(dir: &Path) -> Result<(), String> {
    if locked() != Some(false) {
        return Err("请先在电脑本机解锁。".into());
    }
    let journal = Journal::read(dir).map_err(|_| "没有待恢复的隐私会话。".to_string())?;
    fs::write(dir.join(MANUAL), journal.transaction).map_err(|e| e.to_string())?;
    // The service supervisor owns recovery startup. A running guard sees this journal token
    // on its next poll; no parallel process should contend for its transaction.
    Ok(())
}

/// Setup must never stop the guard or remove its files while it is restoring.
/// Hold the same lock until the host is gone to prevent a new private session.
pub(crate) fn restore_for_setup(dir: &Path) -> Result<Option<File>, String> {
    let exists = |path: &Path| path.try_exists().map_err(|e| e.to_string());
    if !exists(dir)? {
        return Ok(None);
    }
    let pending = dir.join(MARKER);
    let deferred = dir.join(DEFERRED_MARKER);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("privacy-guard.lock"))
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(35);
    let mut requested = false;
    let mut child = None;
    loop {
        if exists(&pending)? {
            if !requested {
                request_local_restore(dir)?;
                requested = true;
            }
            if child.is_none() {
                child = recover_if_abandoned(dir)?;
            }
        } else {
            match lock.try_lock() {
                Ok(()) if exists(&pending)? => lock.unlock().map_err(|e| e.to_string())?,
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) => {}
                Err(fs::TryLockError::Error(e)) => return Err(e.to_string()),
            }
        }
        if Instant::now() >= deadline {
            return Err("防窥会话尚未结束。请在主机关闭防窥并确认实体屏恢复后重试。".into());
        }
        thread::sleep(Duration::from_millis(200));
    }
    let deferred_restore = exists(&deferred)?;
    if deferred_restore {
        reconcile_deferred_restore(dir);
        if exists(&deferred)? {
            return Err("原显示布局尚未恢复。请连接之前的显示器并解锁电脑后重试。".into());
        }
    }
    if (requested || deferred_restore) && !Topology::active()?.has_physical_output() {
        return Err("未检测到已恢复的实体屏，请先恢复本机显示。".into());
    }
    Ok(Some(lock))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercise the packaged guard and installed helper, with a disposable
    /// child standing in for the stream engine. Never give the guard a handle
    /// to an existing user process. A fresh directory isolates its journal.
    #[test]
    #[ignore = "interactive Windows test, temporarily turns off physical displays"]
    fn reported_layout_after_dynamic_privacy() -> Result<(), String> {
        use std::os::windows::io::AsHandle;
        assert_eq!(
            std::env::var("FLASHLINK_INTERACTIVE_TEST").as_deref(),
            Ok("yes")
        );
        let host = std::env::var_os("FLASHLINK_TEST_HOST").expect("path to built FlashLink.exe");
        let resize = std::env::var("FLASHLINK_TEST_RESIZE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| VirtualSize::parse(&s).expect("width height"));
        assert!(privacy_vdd_service::is_ready());
        assert_eq!(locked(), Some(false));
        assert_eq!(Topology::privacy_target_available()?, Some(false));
        let original = Topology::active()?;
        assert!(original.primary_is_physical());
        let targets = original.targets()?;
        let icons = DesktopIcons::capture()?;
        let dir = std::env::temp_dir().join(format!(
            "flashlink-guard-{}-{}",
            std::process::id(),
            unix_ms()
        ));
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        println!(
            "Log folder {dir:?}, physical {:?}",
            original.primary_resolution()
        );
        let mut engine = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "privacy::tests::guard_receives_only_its_engine_process",
            ])
            .env("FLASHLINK_GUARD_TEST_ROLE", "engine")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut guard =
            Guard::start_with_host(Path::new(&host), &dir, engine.as_handle(), Instant::now())?;
        // Keep every fallible check inside the closure. Send an explicit End
        // and wait for visible recovery even if entry or resizing failed.
        let check = (|| -> Result<(), String> {
            let started = Instant::now();
            loop {
                guard.beat(Instant::now());
                match guard.messages.recv_timeout(Duration::from_millis(200)) {
                    Ok(s) if s == "PRIVATE" => break,
                    Err(mpsc::RecvTimeoutError::Timeout)
                        if started.elapsed() < Duration::from_secs(20) =>
                    {
                        ()
                    }
                    message => return Err(format!("privacy did not start: {message:?}")),
                }
            }
            for step in std::iter::once(None).chain(resize.map(Some)) {
                if let Some(size) = step {
                    guard.beat(Instant::now());
                    if !guard.resize(size, Instant::now() + VIRTUAL_DESKTOP_TIMEOUT) {
                        return Err("resize not confirmed".into());
                    }
                }
                for _ in 0..17 {
                    guard.beat(Instant::now());
                    thread::sleep(Duration::from_millis(200));
                }
                let current = Topology::active()?;
                let expected = step.map(|s| s.pixels()).or(original.primary_resolution());
                let report = icons.compare(false)?;
                println!("Private {:?}, {report:?}", current.primary_resolution());
                if current.path_count() != 1
                    || current.primary_is_physical()
                    || current.primary_resolution() != expected
                    || report.maximized_changed != 0
                    || (step.is_none() && (report.icons_moved != 0 || report.windows_moved != 0))
                {
                    return Err("unexpected private desktop".into());
                }
            }
            Ok(())
        })();
        guard.end_by_user(&dir);
        let visible = guard.messages.recv_timeout(Duration::from_secs(28));
        drop(engine.stdin.take());
        let _ = engine.wait();
        thread::sleep(Duration::from_millis(500));
        let report = icons.compare(true)?;
        println!("Restored {report:?}, guard {visible:?}");
        // Even on test failure, put the local desktop back before asserting.
        if (report.windows_moved != 0 || report.icons_moved != 0)
            && Topology::active()?.targets()? == targets
        {
            icons.finish();
            println!("After independent restore: {:?}", icons.compare(true)?);
        }
        assert_eq!(Topology::active()?.targets()?, targets);
        assert_eq!(Topology::privacy_target_available()?, Some(false));
        assert!(!dir.join(MARKER).exists());
        assert_eq!(report.icons, report.icons_expected);
        assert_eq!(report.icons_moved, 0);
        assert_eq!(report.windows, report.windows_expected);
        assert_eq!(report.maximized_changed, 0);
        assert_eq!(report.windows_moved, 0);
        check?;
        assert_eq!(visible.as_deref(), Ok("VISIBLE"));
        Ok(())
    }

    #[test]
    fn virtual_mode_requests_cannot_outlive_the_confirmed_private_desktop() {
        let start = 5000;
        let expires = start + VIRTUAL_DESKTOP_TIMEOUT.as_millis();
        let request = Resize::parse(&format!("resize {expires} 2400 1080")).unwrap();
        assert!(request.current(start, start + 20));
        assert!(!request.current(start + 1, start + 20));
        assert!(!request.current(start, expires));
        assert!(!request.current(start - 1, start - 1));
        assert!(Resize::parse("resize 123 3840 2560").is_none());
        assert!(Resize::parse("resize 123 2400 1080 1").is_none());
    }

    #[test]
    fn guard_receives_only_its_engine_process() {
        use std::os::windows::io::AsHandle;
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
        const MODE: &str = "FLASHLINK_GUARD_TEST_ROLE";
        match std::env::var(MODE).as_deref() {
            Ok("engine") => {
                io::stdin().lock().read_line(&mut String::new()).unwrap();
                return;
            }
            Ok("guard") => {
                let pid = std::env::var("FLASHLINK_GUARD_TEST_PID")
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut input = io::stdin().lock();
                assert!(receive_engine(0, &mut input).is_err());
                let handle = receive_engine(pid, &mut input).unwrap();
                let mut flags = 0;
                assert_ne!(
                    unsafe { GetHandleInformation(handle.as_raw_handle(), &mut flags) },
                    0
                );
                assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
                stop_engine(&handle);
                assert_eq!(
                    unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) },
                    WAIT_OBJECT_0
                );
                return;
            }
            _ => (),
        }
        let launch = |role: &str| {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                "privacy::tests::guard_receives_only_its_engine_process",
            ])
            .env(MODE, role)
            .stdin(Stdio::piped());
            cmd
        };
        let mut engine = launch("engine").spawn().unwrap();
        let mut guard = launch("guard")
            .env("FLASHLINK_GUARD_TEST_PID", engine.id().to_string())
            .spawn()
            .unwrap();
        let value = grant_engine(engine.as_handle(), &guard).unwrap();
        writeln!(
            guard.stdin.take().unwrap(),
            "engine {value}\nengine {value}"
        )
        .unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(guard.as_raw_handle(), 10000) },
            WAIT_OBJECT_0
        );
        assert!(guard.wait().unwrap().success());
        assert_eq!(engine.wait().unwrap().code(), Some(ENGINE_EXIT as i32));
    }

    #[test]
    fn only_an_explicit_visible_exit_overrides_a_closed_guard_pipe() {
        let mut latest = Instant::now();
        let (tx, rx) = mpsc::channel();
        let beat = latest + Duration::from_millis(1);
        tx.send(Control::Beat(beat)).unwrap();
        assert_eq!(pending_controls(&rx, &mut latest), GuardIntent::Continue);
        assert_eq!(latest, beat);
        drop(tx);
        assert_eq!(pending_controls(&rx, &mut latest), GuardIntent::Lock);

        let (tx, rx) = mpsc::channel();
        tx.send(Control::End).unwrap();
        drop(tx);
        assert_eq!(pending_controls(&rx, &mut latest), GuardIntent::Restore);
    }

    #[test]
    fn a_lock_only_protects_a_desktop_that_can_still_be_on_screen() {
        // Windows is ending the session: never lock, whatever the session state is.
        assert!(!needs_lock(Some(7), Some(7), true));
        assert!(!needs_lock(None, None, true));
        // A completed shutdown, logoff or reboot always starts a new logon.
        assert!(!needs_lock(Some(7), Some(8), false));
        // The same session, and any journal or session that cannot be identified, keep the
        // original protection for a client disconnect or an abnormal host exit.
        assert!(needs_lock(Some(7), Some(7), false));
        assert!(needs_lock(None, Some(7), false));
        assert!(needs_lock(Some(7), None, false));
        assert!(needs_lock(None, None, false));
    }

    #[test]
    fn an_unusable_logon_time_never_looks_like_a_new_session() {
        assert_eq!(usable_logon(0), None);
        assert_eq!(usable_logon(-1), None);
        assert_eq!(usable_logon(7), Some(7));
        // An unidentified session keeps the original lock protection on both sides.
        assert!(needs_lock(Some(7), usable_logon(0), false));
        assert!(needs_lock(usable_logon(0), Some(7), false));
    }

    #[test]
    fn journals_without_a_recorded_session_keep_protecting() {
        let legacy: Journal =
            serde_json::from_slice(br#"{"transaction":"abc123","targets":[]}"#).unwrap();
        assert_eq!(legacy.logon, None);
        assert!(needs_lock(legacy.logon, Some(7), false));
    }

    #[test]
    fn manual_restore_defers_original_set_until_reconnected_and_clears_active_marker() {
        let dir =
            std::env::temp_dir().join(format!("flashlink-deferred-restore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let legacy_json = br#"{"transaction":"abc123","targets":[{"identity":"a","x":-2560,"y":0,"width":2560,"height":1600,"rotation":1},{"identity":"b","x":0,"y":0,"width":3840,"height":2160,"rotation":1}]}"#;
        let journal: Journal = serde_json::from_slice(legacy_json).unwrap();
        journal.save(&dir).unwrap();
        fs::write(dir.join(MANUAL), &journal.transaction).unwrap();
        assert!(dir.join(MARKER).exists());

        journal.defer_database_restore(&dir).unwrap();
        assert!(!dir.join(MARKER).exists());
        assert!(!dir.join(MANUAL).exists());
        assert!(dir.join(DEFERRED_MARKER).exists());
        assert_eq!(Journal::read_from(&dir, DEFERRED_MARKER).unwrap(), journal);

        // Clearing the active transaction alone does not confirm a database write.
        journal.save(&dir).unwrap();
        journal.clear(&dir).unwrap();
        assert!(!dir.join(MARKER).exists());
        assert!(dir.join(DEFERRED_MARKER).exists());

        let events = fs::read_to_string(dir.join("privacy-events.log")).unwrap();
        assert!(events.contains("restored_deferred"));
        assert!(
            events.contains("restored\n")
                || events.ends_with("restored\r\n")
                || events.ends_with("restored")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
