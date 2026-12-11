//! Safe Rust wrappers over macOS 14.2+ Objective-C++ native bridges.

pub const MIN_MACOS_MAJOR: i32 = 14;
pub const MIN_MACOS_MINOR: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsVersion {
    pub major: i32,
    pub minor: i32,
    pub patch: i32,
}

impl OsVersion {
    pub fn is_supported(self) -> bool {
        (self.major, self.minor) >= (MIN_MACOS_MAJOR, MIN_MACOS_MINOR)
    }
}

impl std::fmt::Display for OsVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

impl Permissions {
    pub fn all_granted(self) -> bool {
        self.screen_recording && self.accessibility
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    extern "C" {
        fn flashlink_mac_os_version(major: *mut i32, minor: *mut i32, patch: *mut i32);
        fn flashlink_mac_screen_recording_granted() -> i32;
        fn flashlink_mac_request_screen_recording() -> i32;
        fn flashlink_mac_accessibility_granted() -> i32;
        fn flashlink_mac_request_accessibility() -> i32;
        fn flashlink_mac_computer_name(buffer: *mut u8, capacity: usize) -> usize;
        fn flashlink_mac_screen_locked() -> i32;
        fn flashlink_mac_prevent_idle_sleep(assertion_id: *mut u32) -> i32;
        fn flashlink_mac_release_sleep_assertion(assertion_id: u32);
    }

    pub fn os_version() -> OsVersion {
        let (mut major, mut minor, mut patch) = (0, 0, 0);
        unsafe {
            flashlink_mac_os_version(&mut major, &mut minor, &mut patch);
        }
        OsVersion {
            major,
            minor,
            patch,
        }
    }

    pub fn permissions() -> Permissions {
        unsafe {
            Permissions {
                screen_recording: flashlink_mac_screen_recording_granted() != 0,
                accessibility: flashlink_mac_accessibility_granted() != 0,
            }
        }
    }

    pub fn request_permissions() -> Permissions {
        unsafe {
            let screen = flashlink_mac_request_screen_recording() != 0;
            let access = flashlink_mac_request_accessibility() != 0;
            Permissions {
                screen_recording: screen,
                accessibility: access,
            }
        }
    }

    pub fn host_display_name() -> String {
        let mut buf = [0u8; 256];
        let len = unsafe { flashlink_mac_computer_name(buf.as_mut_ptr(), buf.len()) };
        String::from_utf8_lossy(&buf[..len]).trim().to_owned()
    }

    /// Returns `Some(true)` if locked/off-console, `Some(false)` if active unlocked GUI session,
    /// `None` if no GUI session dictionary is available.
    pub fn screen_locked() -> Option<bool> {
        match unsafe { flashlink_mac_screen_locked() } {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub struct SleepGuard {
        assertion_id: u32,
    }

    impl SleepGuard {
        pub fn acquire() -> Option<Self> {
            let mut assertion_id = 0;
            let rc = unsafe { flashlink_mac_prevent_idle_sleep(&mut assertion_id) };
            (rc == 0 && assertion_id != 0).then_some(Self { assertion_id })
        }
    }

    impl Drop for SleepGuard {
        fn drop(&mut self) {
            unsafe { flashlink_mac_release_sleep_assertion(self.assertion_id) };
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    host_display_name, os_version, permissions, request_permissions, screen_locked, SleepGuard,
};

#[cfg(target_os = "macos")]
pub fn ensure_supported_os() -> Result<OsVersion, String> {
    let version = os_version();
    if !version.is_supported() {
        return Err(format!(
            "FlashLink macOS 被控端需要 macOS {MIN_MACOS_MAJOR}.{MIN_MACOS_MINOR} 或更高版本（当前为 {version}）。"
        ));
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_macos_14_2_minimum_version() {
        assert!(!OsVersion { major: 13, minor: 6, patch: 0 }.is_supported());
        assert!(!OsVersion { major: 14, minor: 1, patch: 2 }.is_supported());
        assert!(OsVersion { major: 14, minor: 2, patch: 0 }.is_supported());
        assert!(OsVersion { major: 15, minor: 0, patch: 0 }.is_supported());
        assert!(OsVersion { major: 26, minor: 6, patch: 0 }.is_supported());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn queries_native_macos_runtime_safely() {
        let version = os_version();
        assert!(version.major >= 14, "unexpected macOS version: {version}");
        let name = host_display_name();
        assert!(!name.is_empty());
        let _perms = permissions();
        let _locked = screen_locked();
        let _guard = SleepGuard::acquire();
    }
}
