//! Pure, platform-independent protocol and lease state machine for the scoped
//! `FlashLinkVddHelper` service that dynamically enables `Root\MttVDD` only
//! during active privacy sessions.

use super::privacy_display_plan::ApplyPersistence;

pub const SERVICE_NAME: &str = "FlashLinkVddHelper";
pub const SERVICE_DISPLAY_NAME: &str = "FlashLink Virtual Display Helper";
pub const SERVICE_DESCRIPTION: &str =
    "仅在 FlashLink 隐私模式期间动态启用和停用虚拟显示器（Root\\MttVDD）。";
pub const PIPE_NAME: &str = r"\\.\pipe\FlashLinkVddHelper";
pub const HELPER_EXE_NAME: &str = "FlashLinkVddHelper.exe";
#[cfg(test)]
pub const PIPE_RIGHT_READ_DATA: u32 = 0x0000_0001;
#[cfg(test)]
pub const PIPE_RIGHT_WRITE_DATA: u32 = 0x0000_0002;
#[cfg(test)]
pub const PIPE_RIGHT_CREATE_INSTANCE: u32 = 0x0000_0004;
#[cfg(test)]
pub const PIPE_RIGHT_READ_ATTRIBUTES: u32 = 0x0000_0080;
#[cfg(test)]
pub const PIPE_RIGHT_SYNCHRONIZE: u32 = 0x0010_0000;
/// Least-privilege client access mask for synchronous duplex pipe I/O + WaitNamedPipeW.
/// Explicitly omits FILE_CREATE_PIPE_INSTANCE (0x0000_0004) so non-elevated users cannot
/// create competing server instances on the same pipe name.
#[cfg(test)]
pub const CLIENT_PIPE_ACCESS: u32 = PIPE_RIGHT_READ_DATA
    | PIPE_RIGHT_WRITE_DATA
    | PIPE_RIGHT_READ_ATTRIBUTES
    | PIPE_RIGHT_SYNCHRONIZE;
/// Allow LocalSystem (SY) and Built-in Administrators (BA) full pipe access, and
/// Interactive Users (IU) only the specific client I/O mask (`0x00100083`), excluding
/// `FILE_CREATE_PIPE_INSTANCE`.
pub const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100083;;;IU)";
pub const MAX_LINE_BYTES: usize = 128;
/// V3 distinguishes explicit release from loss of the guard process. A new guard
/// uses ACQUIRE_PROTECTED so a helper replacement race cannot select v2 semantics.
/// V4 never disconnects the owner's session while Windows ends it, so an installed V3
/// helper must be replaced before a remote shutdown can complete.
/// V5 accepts ENDING from the verified lease holder, so a lease lost before its release
/// never disconnects a session Windows is already closing.
pub const HELPER_PROTOCOL_VERSION: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Status,
    Acquire,
    AcquireProtected,
    Release,
    Disable,
    RestoreLocal,
    Ending,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    Ready(u32),
    Unmanaged,
    Ok,
    Busy,
    Err(String),
}

pub fn parse_request(line: &str) -> Option<Request> {
    match line.trim() {
        "STATUS" => Some(Request::Status),
        "ACQUIRE" => Some(Request::Acquire),
        "ACQUIRE_PROTECTED" => Some(Request::AcquireProtected),
        "RELEASE" => Some(Request::Release),
        "DISABLE" => Some(Request::Disable),
        "RESTORE_LOCAL" => Some(Request::RestoreLocal),
        "ENDING" => Some(Request::Ending),
        _ => None,
    }
}

pub fn format_request(req: Request) -> &'static str {
    match req {
        Request::Status => "STATUS\n",
        Request::Acquire => "ACQUIRE\n",
        Request::AcquireProtected => "ACQUIRE_PROTECTED\n",
        Request::Release => "RELEASE\n",
        Request::Disable => "DISABLE\n",
        Request::RestoreLocal => "RESTORE_LOCAL\n",
        Request::Ending => "ENDING\n",
    }
}

pub fn parse_response(line: &str) -> Option<Response> {
    let trimmed = line.trim();
    match trimmed {
        "READY" => Some(Response::Ready(1)),
        "UNMANAGED" => Some(Response::Unmanaged),
        "OK" => Some(Response::Ok),
        "BUSY" => Some(Response::Busy),
        _ => {
            if let Some(version) = trimmed.strip_prefix("READY ") {
                let parsed = version.parse::<u32>().ok().filter(|&v| v > 0)?;
                return Some(Response::Ready(parsed));
            }
            trimmed
                .strip_prefix("ERR ")
                .map(|msg| Response::Err(msg.to_string()))
        }
    }
}

pub fn is_helper_current(resp: Option<&Response>) -> bool {
    matches!(resp, Some(Response::Ready(version)) if *version >= HELPER_PROTOCOL_VERSION)
}

pub fn format_response(resp: &Response) -> String {
    match resp {
        Response::Ready(version) => format!("READY {version}\n"),
        Response::Unmanaged => "UNMANAGED\n".to_string(),
        Response::Ok => "OK\n".to_string(),
        Response::Busy => "BUSY\n".to_string(),
        Response::Err(msg) => {
            let clean: String = msg
                .chars()
                .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
                .take(96)
                .collect();
            format!("ERR {clean}\n")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseAction {
    Enable,
    Disable,
    Noop,
}

/// The logon time distinguishes a subsequent user of a recycled WTS session ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseOwner {
    pub session: u32,
    pub logon: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Wait,
    Disconnect,
    Disable,
}

#[derive(Default)]
pub struct RecoveryWatch {
    attempt: Option<(u64, std::time::Instant, bool)>,
}

impl RecoveryWatch {
    pub fn poll(
        &mut self,
        generation: u64,
        now: std::time::Instant,
        hidden: Option<bool>,
    ) -> RecoveryAction {
        if self.attempt.is_none_or(|a| a.0 != generation) {
            self.attempt = Some((generation, now, false));
        }
        let (_, since, requested) = self.attempt.as_mut().unwrap();
        if hidden == Some(true) {
            RecoveryAction::Disable
        } else if hidden == Some(false)
            && !*requested
            && now.duration_since(*since) >= std::time::Duration::from_secs(3)
        {
            // The user's recovery guard normally locks first. If the entire host
            // died, request one disconnect, then await positive WTS confirmation.
            *requested = true;
            RecoveryAction::Disconnect
        } else {
            RecoveryAction::Wait
        }
    }
}

#[derive(Default, Debug)]
pub struct LeaseTracker {
    active_leases: usize,
    owner: Option<LeaseOwner>,
    /// Image path of the process the kernel identified on the lease pipe. A notice arriving
    /// on a separate connection is honoured only from this verified holder.
    holder_image: Option<String>,
    /// Windows is ending the owner's session, confirmed for this lease only. A new lease
    /// starts over, so an earlier notice can never weaken the next owner's protection.
    ending: bool,
    pub generation: u64,
}

impl LeaseTracker {
    pub fn recover(owner: Option<LeaseOwner>) -> Self {
        Self {
            owner,
            ..Self::default()
        }
    }

    pub fn acquire(&mut self, owner: LeaseOwner, image: &str) -> Option<LeaseAction> {
        // An abandoned session retains the display until a verified recovery.
        if self.owner.is_some() && (self.owner != Some(owner) || self.active_leases == 0) {
            return None;
        }
        if self.active_leases > 0 {
            // A second lease may only come from the process that already holds one, and must
            // never replace its identity or drop a session end it already confirmed.
            let same_holder = self
                .holder_image
                .as_deref()
                .is_some_and(|holder| holder.eq_ignore_ascii_case(image));
            if !same_holder {
                return None;
            }
            self.active_leases += 1;
            return Some(LeaseAction::Noop);
        }
        self.owner = Some(owner);
        self.holder_image = Some(image.to_string());
        // A live unlocked desktop taking the first lease proves Windows is not ending this
        // session, even after an earlier owner logged off while this service kept running.
        self.ending = false;
        self.active_leases = 1;
        self.generation = self.generation.wrapping_add(1);
        Some(LeaseAction::Enable)
    }

    pub fn release(&mut self, explicit: bool) -> LeaseAction {
        if self.active_leases == 0 {
            return LeaseAction::Noop;
        }
        self.active_leases -= 1;
        if self.active_leases == 0 && explicit {
            LeaseAction::Disable
        } else {
            LeaseAction::Noop
        }
    }

    pub fn owner(&self) -> Option<LeaseOwner> {
        self.owner
    }

    pub fn pending(&self) -> Option<LeaseOwner> {
        self.owner.filter(|_| self.active_leases == 0)
    }

    /// The lease holder confirmed over the lease pipe itself that Windows is ending its
    /// session. That connection already proves the caller holds this lease.
    pub fn note_lease_ending(&mut self) {
        if self.owner.is_some() {
            self.ending = true;
        }
    }

    /// The kernel announced the owner's own logoff, which ends its desktop.
    pub fn note_session_ending(&mut self, session: u32) {
        if self.owner.is_some_and(|owner| owner.session == session) {
            self.ending = true;
        }
    }

    /// A notice on a separate connection is honoured only from the process that holds the
    /// lease: any other program in the owner's session must not weaken its protection.
    /// Returns whether the notice was accepted.
    pub fn note_ending(&mut self, session: u32, image: &str) -> bool {
        let verified = self.owner.is_some_and(|owner| owner.session == session)
            && self
                .holder_image
                .as_deref()
                .is_some_and(|holder| holder.eq_ignore_ascii_case(image));
        if verified {
            self.ending = true;
        }
        verified
    }

    /// True while Windows is ending the session that owns this lease.
    pub fn ending(&self) -> bool {
        self.ending
    }

    pub fn can_recover(&self, session: u32) -> bool {
        self.active_leases == 0 && self.owner.is_none_or(|owner| owner.session == session)
    }

    pub fn disabled(&mut self) {
        debug_assert_eq!(self.active_leases, 0);
        self.owner = None;
        self.holder_image = None;
        self.ending = false;
    }
}

/// When `Root\MttVDD` is dynamically attached only during privacy mode (`dynamic_vdd == true`),
/// reduced monitor sets containing MttVDD (such as `{Internal, MttVDD}` during external monitor
/// standby HPD drops) never occur outside privacy mode. Persisting the virtual-only layout for
/// those reduced privacy sets prevents repeated Set-B bounces without risking a black laptop
/// screen when the external monitor is unplugged outside privacy mode.
///
/// When `MttVDD` is permanently attached (`dynamic_vdd == false`), reduced-set reapplies MUST
/// remain strictly transient so unplugging the external monitor still loads the laptop panel.
pub fn reapply_persistence(dynamic_vdd: bool) -> ApplyPersistence {
    if dynamic_vdd {
        ApplyPersistence::SaveToDatabase
    } else {
        ApplyPersistence::Transient
    }
}

pub fn service_command_line(exe_path: &str) -> String {
    format!("\"{exe_path}\" --vdd-service")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    NotActive,
}

/// Safely orchestrate replacing an existing helper service binary:
/// 1. When updating an existing service, confirm the service has reached `SERVICE_STOPPED`
///    (or was already inactive) before touching the executable; any stop-wait timeout or
///    status-query error is returned immediately without attempting replacement.
/// 2. If binary replacement fails after stopping an active service, attempt to restart the
///    previous service binary before returning the replacement error.
pub fn apply_service_update<E>(
    has_existing: bool,
    stop_existing: impl FnOnce() -> Result<StopOutcome, E>,
    replace_binary: impl FnOnce() -> Result<(), E>,
    restart_existing: impl FnOnce(),
) -> Result<(), E> {
    let stopped_active = if has_existing {
        stop_existing()? == StopOutcome::Stopped
    } else {
        false
    };
    if let Err(err) = replace_binary() {
        if stopped_active {
            restart_existing();
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_update_aborts_without_replacing_binary_when_stop_times_out() {
        let mut replaced = false;
        let mut restarted = false;
        let result = apply_service_update(
            true,
            || Err("stop timed out"),
            || {
                replaced = true;
                Ok(())
            },
            || {
                restarted = true;
            },
        );
        assert_eq!(result, Err("stop timed out"));
        assert!(!replaced);
        assert!(!restarted);
    }

    #[test]
    fn service_update_restarts_previous_service_when_replace_fails_after_stop() {
        let mut replaced = false;
        let mut restarted = false;
        let result = apply_service_update(
            true,
            || Ok(StopOutcome::Stopped),
            || {
                replaced = true;
                Err("access denied")
            },
            || {
                restarted = true;
            },
        );
        assert_eq!(result, Err("access denied"));
        assert!(replaced);
        assert!(restarted);
    }

    #[test]
    fn service_update_does_not_restart_when_previous_service_was_not_active() {
        let mut restarted = false;
        let result = apply_service_update(
            true,
            || Ok(StopOutcome::NotActive),
            || Err("disk full"),
            || {
                restarted = true;
            },
        );
        assert_eq!(result, Err("disk full"));
        assert!(!restarted);

        let mut fresh_restarted = false;
        let fresh = apply_service_update(
            false,
            || unreachable!("fresh install must not stop a service"),
            || Err("disk full"),
            || {
                fresh_restarted = true;
            },
        );
        assert_eq!(fresh, Err("disk full"));
        assert!(!fresh_restarted);
    }

    #[test]
    fn round_trips_requests_and_responses() {
        for req in [
            Request::Status,
            Request::Acquire,
            Request::AcquireProtected,
            Request::Release,
            Request::Disable,
            Request::RestoreLocal,
            Request::Ending,
        ] {
            assert_eq!(parse_request(format_request(req)), Some(req));
        }
        assert_eq!(parse_request("EXEC calc.exe\n"), None);
        assert_eq!(parse_request(""), None);

        for resp in [
            Response::Ready(HELPER_PROTOCOL_VERSION),
            Response::Unmanaged,
            Response::Ok,
            Response::Busy,
            Response::Err("device busy".into()),
        ] {
            let wire = format_response(&resp);
            assert!(wire.ends_with('\n'));
            assert_eq!(parse_response(&wire), Some(resp));
        }
        let sanitized = format_response(&Response::Err("line1\r\nline2".into()));
        assert_eq!(sanitized, "ERR line1  line2\n");
    }

    #[test]
    fn legacy_unversioned_ready_response_triggers_helper_upgrade() {
        let legacy = parse_response("READY\n");
        assert_eq!(legacy, Some(Response::Ready(1)));
        assert!(!is_helper_current(legacy.as_ref()));
        assert!(!is_helper_current(parse_response("READY 2\n").as_ref()));

        let current = parse_response(&format!("READY {HELPER_PROTOCOL_VERSION}\n"));
        assert_eq!(current, Some(Response::Ready(HELPER_PROTOCOL_VERSION)));
        assert!(is_helper_current(current.as_ref()));

        assert_eq!(parse_response("READY 0\n"), None);
        assert_eq!(parse_response("READY abc\n"), None);
        assert!(!is_helper_current(Some(&Response::Unmanaged)));
        assert!(!is_helper_current(None));
    }

    const IMAGE: &str = r"C:\Program Files\FlashLink\flashlink_host.exe";

    #[test]
    fn lease_tracker_enables_on_first_acquire_and_disables_on_last_release() {
        let mut tracker = LeaseTracker::default();
        let owner = LeaseOwner {
            session: 4,
            logon: 120,
        };
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Noop));
        assert_eq!(tracker.release(false), LeaseAction::Noop);
        assert!(!tracker.can_recover(4));
        assert_eq!(tracker.release(true), LeaseAction::Disable);
        tracker.disabled();
        assert_eq!(tracker.pending(), None);
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        assert_eq!(tracker.release(false), LeaseAction::Noop);
        assert_eq!(tracker.pending(), Some(owner));
        assert!(!tracker.can_recover(5));
        assert_eq!(tracker.acquire(owner, IMAGE), None);
    }

    #[test]
    fn only_the_verified_lease_holder_may_declare_a_session_end() {
        let owner = LeaseOwner {
            session: 4,
            logon: 120,
        };
        let mut tracker = LeaseTracker::default();
        // Without a lease nobody may weaken anyone's protection.
        assert!(!tracker.note_ending(4, IMAGE));
        assert!(!tracker.ending());

        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        // Another program in the owner's own session must not weaken its protection.
        assert!(!tracker.note_ending(4, r"C:\Windows\System32\evil.exe"));
        // Neither may another session running the same image.
        assert!(!tracker.note_ending(5, IMAGE));
        assert!(!tracker.ending());

        // The holder's own host reports the confirmed end, path casing aside.
        assert!(tracker.note_ending(4, &IMAGE.to_lowercase()));
        assert!(tracker.ending());

        // A lease recovered after a service restart cannot identify its holder.
        let mut recovered = LeaseTracker::recover(Some(owner));
        assert!(!recovered.note_ending(4, IMAGE));
        assert!(!recovered.ending());
    }

    #[test]
    fn a_second_lease_never_replaces_the_holder_or_its_confirmed_end() {
        let owner = LeaseOwner {
            session: 4,
            logon: 120,
        };
        let mut tracker = LeaseTracker::default();
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        tracker.note_lease_ending();

        // Another program in the same session must not take over the lease.
        assert_eq!(
            tracker.acquire(owner, r"C:\Windows\System32\evil.exe"),
            None
        );
        assert_eq!(tracker.owner(), Some(owner));
        assert!(tracker.ending());

        // The holder itself may take a second lease without losing its confirmed notice.
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Noop));
        assert!(tracker.ending());
        assert_eq!(tracker.release(true), LeaseAction::Noop);
        assert_eq!(tracker.release(true), LeaseAction::Disable);
    }

    #[test]
    fn an_ending_notice_never_outlives_the_lease_it_was_confirmed_for() {
        let owner = LeaseOwner {
            session: 4,
            logon: 120,
        };
        let mut tracker = LeaseTracker::default();
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        tracker.note_lease_ending();
        assert!(tracker.ending());
        // Another session's logoff must not touch the owner's lease.
        tracker.note_session_ending(9);
        assert!(tracker.ending());

        // A refused lease must keep the current owner and its confirmed notice.
        assert_eq!(
            tracker.acquire(
                LeaseOwner {
                    session: 9,
                    logon: 130
                },
                IMAGE
            ),
            None
        );
        assert_eq!(tracker.owner(), Some(owner));
        assert!(tracker.ending());

        // The next granted lease starts over.
        tracker.release(true);
        tracker.disabled();
        assert!(!tracker.ending());
        assert_eq!(tracker.acquire(owner, IMAGE), Some(LeaseAction::Enable));
        assert!(!tracker.ending());
        tracker.note_session_ending(4);
        assert!(tracker.ending());
    }

    #[test]
    fn persists_reduced_set_reapply_only_when_vdd_is_dynamically_managed() {
        assert_eq!(reapply_persistence(true), ApplyPersistence::SaveToDatabase);
        assert_eq!(reapply_persistence(false), ApplyPersistence::Transient);
    }

    #[test]
    fn lost_guard_waits_for_confirmed_protection_and_never_repeatedly_disconnects() {
        use std::time::{Duration, Instant};
        let mut watch = RecoveryWatch::default();
        let start = Instant::now();
        let later = start + Duration::from_secs(5);
        assert_eq!(watch.poll(1, start, Some(false)), RecoveryAction::Wait);
        assert_eq!(watch.poll(1, later, None), RecoveryAction::Wait);
        assert_eq!(
            watch.poll(1, later, Some(false)),
            RecoveryAction::Disconnect
        );
        assert_eq!(
            watch.poll(1, later + Duration::from_secs(30), Some(false)),
            RecoveryAction::Wait
        );
        assert_eq!(
            watch.poll(1, later + Duration::from_secs(31), Some(true)),
            RecoveryAction::Disable
        );
        assert_eq!(
            watch.poll(2, later + Duration::from_secs(32), Some(false)),
            RecoveryAction::Wait
        );
    }

    #[test]
    fn pipe_sddl_restricts_interactive_users_to_client_access_without_create_instance() {
        assert_eq!(CLIENT_PIPE_ACCESS, 0x0010_0083);
        assert_eq!(CLIENT_PIPE_ACCESS & PIPE_RIGHT_CREATE_INSTANCE, 0);
        let expected_ace = format!("(A;;0x{CLIENT_PIPE_ACCESS:08x};;;IU)");
        assert!(PIPE_SDDL.contains(&expected_ace));
        assert!(!PIPE_SDDL.contains("GW;;;IU)"));
        assert!(!PIPE_SDDL.contains("GA;;;IU)"));
    }

    #[test]
    fn quotes_service_binary_path_with_spaces() {
        assert_eq!(
            service_command_line(
                r"C:\Program Files\FlashLink Virtual Display 25.7.23\FlashLinkVddHelper.exe"
            ),
            "\"C:\\Program Files\\FlashLink Virtual Display 25.7.23\\FlashLinkVddHelper.exe\" --vdd-service"
        );
    }
}
