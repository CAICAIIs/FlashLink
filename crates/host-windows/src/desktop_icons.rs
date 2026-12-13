use std::{
    ffi::c_void,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
    UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
};

extern "C" {
    fn flashlink_snapshot_icons() -> *mut c_void;
    fn flashlink_position_icons(
        snapshot: *const c_void,
        restoring: bool,
        expected_width: u32,
        expected_height: u32,
    );
    #[cfg(test)]
    fn flashlink_compare_layout(
        snapshot: *const c_void,
        current: *const c_void,
        restoring: bool,
        report: &mut LayoutReport,
    ) -> bool;
    fn flashlink_free_icons(snapshot: *mut c_void);
}

struct Snapshot {
    snapshot: *mut c_void,
    dpi: *mut c_void,
    initialized: bool,
}

impl Snapshot {
    pub fn capture() -> Self {
        unsafe {
            let dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let initialized =
                CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
            let snapshot = if initialized {
                flashlink_snapshot_icons()
            } else {
                std::ptr::null_mut()
            };
            Self {
                snapshot,
                dpi,
                initialized,
            }
        }
    }

    fn align(&self, private_pixels: Option<(u32, u32)>) {
        let (width, height) = private_pixels.unwrap_or_default();
        unsafe { flashlink_position_icons(self.snapshot, private_pixels.is_none(), width, height) }
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        unsafe {
            flashlink_free_icons(self.snapshot);
            if self.initialized {
                CoUninitialize();
            }
            if !self.dpi.is_null() {
                SetThreadDpiAwarenessContext(self.dpi);
            }
        }
    }
}

#[cfg(test)]
#[repr(C)]
#[derive(Default, Debug)]
pub struct LayoutReport {
    pub icons_expected: u32,
    pub icons: u32,
    pub icons_moved: u32,
    pub max_icon_delta: u32,
    pub windows_expected: u32,
    pub windows: u32,
    pub windows_moved: u32,
    pub max_window_delta: u32,
    pub maximized_changed: u32,
    pub maximized_delta: u32,
    pub fixed_frame_delta: u32,
    pub normal_frame_delta: u32,
    pub origin_delta: u32,
}

enum Request {
    #[cfg(test)]
    Compare(bool, mpsc::Sender<Option<LayoutReport>>),
    Align((u32, u32)),
    Finish(mpsc::Sender<()>),
}

/// Recheck only after an observed mode change or hotplug repair. Windows
/// and Explorer may independently reflow the desktop after SetDisplayConfig.
#[derive(Default)]
pub struct Alignment {
    pixels: Option<(u32, u32)>,
    passes: [Option<Instant>; 2],
}

impl Alignment {
    fn advance(&mut self, pixels: (u32, u32), now: Instant) -> Option<Request> {
        if self.pixels != Some(pixels) {
            self.pixels = Some(pixels);
            self.passes = [900, 2200].map(|ms| Some(now + Duration::from_millis(ms)));
            return Some(Request::Align(pixels));
        }
        let slot = self
            .passes
            .iter()
            .position(|due| due.is_some_and(|t| now >= t))?;
        self.passes[slot] = None;
        Some(Request::Align(pixels))
    }

    pub fn update(&mut self, icons: &DesktopIcons, pixels: (u32, u32)) {
        if let Some(request) = self.advance(pixels, Instant::now()) {
            let _ = icons.requests.send(request);
        }
    }
}

pub struct DesktopIcons {
    requests: mpsc::Sender<Request>,
}

impl DesktopIcons {
    pub fn capture() -> Result<Self, String> {
        let (requests, work) = mpsc::channel();
        let (ready, captured) = mpsc::sync_channel(0);
        thread::spawn(move || {
            // Explorer can stop answering briefly during a hotplug. Keep its
            // COM apartment off the thread responsible for the stream lease.
            let snapshot = Snapshot::capture();
            if ready.send(!snapshot.snapshot.is_null()).is_err() {
                return;
            }
            for request in work {
                match request {
                    #[cfg(test)]
                    Request::Compare(restoring, reply) => {
                        let current = Snapshot::capture();
                        let mut report = LayoutReport::default();
                        let ok = unsafe {
                            flashlink_compare_layout(
                                snapshot.snapshot,
                                current.snapshot,
                                restoring,
                                &mut report,
                            )
                        };
                        let _ = reply.send(ok.then_some(report));
                    }
                    Request::Align(pixels) => snapshot.align(Some(pixels)),
                    Request::Finish(done) => {
                        snapshot.align(None);
                        let _ = done.send(());
                    }
                }
            }
        });
        match captured.recv_timeout(Duration::from_secs(3)) {
            Ok(true) => Ok(Self { requests }),
            _ => Err("无法在切换前读取 Windows 桌面图标位置，请稍后重试。".into()),
        }
    }

    #[cfg(test)]
    pub fn compare(&self, restoring: bool) -> Result<LayoutReport, String> {
        let (reply, done) = mpsc::channel();
        self.requests
            .send(Request::Compare(restoring, reply))
            .map_err(|e| e.to_string())?;
        done.recv_timeout(Duration::from_secs(3))
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Desktop snapshot unavailable".to_string())
    }

    pub fn finish(&self) {
        // Taskbar, Explorer and app DPI changes can arrive after the physical
        // path has already returned. Reapply the original, never the last pass.
        for delay in [0, 600, 1200] {
            thread::sleep(Duration::from_millis(delay));
            let (reply, done) = mpsc::channel();
            if self.requests.send(Request::Finish(reply)).is_err()
                || done.recv_timeout(Duration::from_secs(2)).is_err()
            {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{POINT, RECT};

    extern "C" {
        fn flashlink_project_window(from: &RECT, to: &RECT, rect: &mut RECT) -> bool;
        fn flashlink_project_icon(
            from: &RECT,
            to: &RECT,
            before: &POINT,
            after: &POINT,
            point: &mut POINT,
        ) -> bool;
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn windows_follow_work_area_including_taskbar_offset_and_portrait() {
        let physical = rect(48, 0, 1968, 1040);
        let private = rect(0, 48, 1080, 1968);
        let mut window = rect(48, 260, 1008, 780);
        assert!(unsafe { flashlink_project_window(&physical, &private, &mut window) });
        assert_eq!(
            (window.left, window.top, window.right, window.bottom),
            (0, 528, 540, 1488)
        );
        assert!(unsafe { flashlink_project_window(&private, &physical, &mut window) });
        assert_eq!(
            (window.left, window.top, window.right, window.bottom),
            (48, 260, 1008, 780)
        );
    }

    #[test]
    fn unchanged_work_area_keeps_exact_pixels_including_frame_overhang() {
        let area = rect(0, 0, 1920, 1040);
        let mut window = rect(-8, -8, 1928, 1048);
        assert!(unsafe { flashlink_project_window(&area, &area, &mut window) });
        assert_eq!(
            (window.left, window.top, window.right, window.bottom),
            (-8, -8, 1928, 1048)
        );
        assert!(!unsafe { flashlink_project_window(&rect(0, 0, 0, 0), &area, &mut window) });
    }

    #[test]
    fn icons_follow_grid_not_resolution_and_overflow_is_not_clamped() {
        let physical = rect(48, 0, 1968, 1040);
        let private = rect(0, 48, 1280, 720);
        let regular = POINT { x: 80, y: 96 };
        let scaled = POINT { x: 120, y: 144 };
        let mut icon = POINT { x: 208, y: 288 };
        assert!(unsafe {
            flashlink_project_icon(&physical, &private, &regular, &scaled, &mut icon)
        });
        assert_eq!((icon.x, icon.y), (240, 480));
        assert!(unsafe {
            flashlink_project_icon(&private, &physical, &scaled, &regular, &mut icon)
        });
        assert_eq!((icon.x, icon.y), (208, 288));
        icon.x = 1808;
        assert!(!unsafe {
            flashlink_project_icon(&physical, &private, &regular, &regular, &mut icon)
        });
    }

    #[test]
    fn real_resizes_restart_alignment_unchanged_modes_do_not() {
        let mut alignment = Alignment::default();
        let first = Instant::now();
        let mode = (1920, 1080);
        let mut step = |ms, size| alignment.advance(size, first + Duration::from_millis(ms));
        assert!(matches!(step(0, mode), Some(Request::Align((1920, 1080)))));
        assert!(step(800, mode).is_none());
        assert!(matches!(step(900, mode), Some(Request::Align(_))));
        assert!(matches!(step(2200, mode), Some(Request::Align(_))));
        assert!(step(3000, mode).is_none());
        assert!(step(5000, mode).is_none());
        assert!(matches!(
            step(5001, (1280, 720)),
            Some(Request::Align((1280, 720)))
        ));
        assert!(matches!(
            step(5200, mode),
            Some(Request::Align((1920, 1080)))
        ));
        assert!(step(6000, mode).is_none());
        assert!(matches!(step(6100, mode), Some(Request::Align(_))));
    }
}
