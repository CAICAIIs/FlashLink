//! Windows shutdown and logoff awareness shared by the host window, the privacy
//! guard and the `FlashLinkVddHelper` service.
//!
//! Protecting a private desktop means locking the workstation or disconnecting its
//! WTS session. Windows does the same while it ends a session, so a guard that keeps
//! protecting while Windows is shutting down cancels the shutdown and leaves the PC
//! powered on behind the lock screen. Every privacy path must consult [ending] before
//! it locks or disconnects anything.
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};

static ENDING: AtomicBool = AtomicBool::new(false);

/// Records that Windows told this process the session is ending.
/// `WM_QUERYENDSESSION`, `WM_ENDSESSION` and `SERVICE_CONTROL_SHUTDOWN` can arrive
/// before `SM_SHUTTINGDOWN` becomes observable, so keep the early notice.
pub fn mark_ending() {
    ENDING.store(true, Ordering::Release);
}

/// True while Windows is ending this session or the whole system.
pub fn ending() -> bool {
    ENDING.load(Ordering::Acquire) || unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}
