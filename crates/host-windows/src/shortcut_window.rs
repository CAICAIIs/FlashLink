//! The phone explicitly requests one shortcut. Only receive ordinary key messages
//! while this visible, non-modal recording strip has keyboard focus.
use crate::shortcut_capture::CaptureEvent;
use std::{
    cell::Cell,
    os::windows::ffi::OsStrExt,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                GetDpiForSystem, SetThreadDpiAwarenessContext,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            Input::KeyboardAndMouse::{
                GetCapture, GetFocus, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus,
            },
            WindowsAndMessaging::*,
        },
    },
};

// 150 x 40 visible pixels, plus 8 on each side for the translucent shadow.
const WIDTH: i32 = 166;
const HEIGHT: i32 = 56;
const ACTIVATION_GRACE: Duration = Duration::from_millis(450);

// Keep the allowlist aligned with FlashLinkCustomKeys.catalog(). There
// is no WM_CHAR/Unicode translation, including for the OEM punctuation keys.
fn supported(vk: u8) -> bool {
    matches!(vk, b'A'..=b'Z' | b'0'..=b'9' | 0x60..=0x6b | 0x6d..=0x7b
        | 0x08 | 0x09 | 0x0c | 0x0d | 0x13 | 0x14 | 0x1b | 0x20..=0x28
        | 0x2c..=0x2e | 0x5d | 0x90 | 0x91 | 0xba..=0xc0 | 0xdb..=0xde)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Approval,
    Listening(u8),
    Unsupported,
    Complete(u8, u8),
}

impl Phase {
    fn key(self, vk: u8, down: bool, repeat: bool) -> Self {
        if self == Self::Unsupported && down && !repeat {
            return Self::Listening(0).key(vk, down, repeat);
        }
        let Self::Listening(held) = self else {
            return self;
        };
        let bit = match vk {
            0x10 | 0xa0 | 0xa1 => 1,
            0x11 | 0xa2 | 0xa3 => 2,
            0x12 | 0xa4 | 0xa5 => 4,
            0x5b | 0x5c => 8,
            _ => 0,
        };
        match (down, repeat) {
            (false, _) if held & bit != 0 => Self::Complete(0, held),
            (true, false) if bit != 0 => Self::Listening(held | bit),
            (true, false) if supported(vk) => Self::Complete(vk, held),
            (true, false) => Self::Unsupported,
            _ => self,
        }
    }

    #[cfg(test)]
    fn selected(self) -> Option<(u8, u8)> {
        match self {
            Self::Complete(vk, modifiers) => Some((vk, modifiers)),
            _ => None,
        }
    }
}

struct Request {
    cancel: Arc<AtomicBool>,
    output: Sender<CaptureEvent>,
    phase: Cell<Phase>,
    pressed: Cell<Option<bool>>,
    dpi: i32,
    font: Vec<u16>,
    activation: Cell<Instant>,
}

extern "C" {
    fn flashlink_shortcut_badge(
        hwnd: HWND,
        width: i32,
        height: i32,
        path: *const u16,
        title: *const u16,
        state: i32,
    ) -> i32;
}

fn font_path() -> Vec<u16> {
    // The verified Flutter bundle is already unpacked by the host. DirectWrite
    // falls back to the Windows system font for development or headless builds.
    let Some(digest) = option_env!("FLASHLINK_UI_ZIP_SHA256") else {
        return vec![0];
    };
    let Ok(base) = crate::bundle::appdata() else {
        return vec![0];
    };
    base.join("UI")
        .join(digest)
        .join("data/flutter_assets/packages/flashlink/fonts/IBMPlexSansSC-SemiBold.otf")
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect()
}

impl Request {
    fn new(cancel: Arc<AtomicBool>, dpi: i32, output: Sender<CaptureEvent>) -> Self {
        Self {
            cancel,
            dpi,
            output,
            phase: Cell::new(Phase::Waiting),
            pressed: Cell::new(None),
            font: font_path(),
            activation: Cell::new(Instant::now()),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn px(&self, n: i32) -> i32 {
        (n * self.dpi + 48) / 96
    }

    // The two action targets only exist if Windows declined to give us focus.
    fn approval_button(&self, lp: LPARAM) -> Option<bool> {
        let x = lp as i16 as i32;
        let y = (lp >> 16) as i16 as i32;
        if (self.px(8)..self.px(48)).contains(&y) && (self.px(8)..self.px(158)).contains(&x) {
            Some(x >= self.px(68))
        } else {
            None
        }
    }

    unsafe fn paint(&self, hwnd: HWND, phase: Phase) -> bool {
        let (title, state) = match phase {
            Phase::Waiting => (w!("正在准备录制"), 0),
            Phase::Listening(_) => (w!("正在录制按键"), 0),
            Phase::Unsupported => (w!("请换一个按键"), 0),
            Phase::Complete(..) => (w!("等待手机确认"), 1),
            Phase::Approval => (w!("允许录制"), 2),
        };
        flashlink_shortcut_badge(
            hwnd,
            self.px(WIDTH),
            self.px(HEIGHT),
            self.font.as_ptr(),
            title,
            state,
        ) != 0
    }

    unsafe fn transition(&self, hwnd: HWND, next: Phase) {
        let old = self.phase.get();
        if next == old || self.cancelled() {
            return;
        }
        // Modifier changes do not change the label. Draw only on visible state changes.
        if !matches!((old, next), (Phase::Listening(_), Phase::Listening(_)))
            && !self.paint(hwnd, next)
        {
            let _ = self.output.send(CaptureEvent::Unavailable);
            DestroyWindow(hwnd);
            return;
        }
        self.phase.set(next);
        let event = match next {
            Phase::Approval => CaptureEvent::Approval,
            Phase::Listening(_) if matches!(old, Phase::Waiting | Phase::Approval) => {
                CaptureEvent::Ready
            }
            Phase::Complete(vk, mask) => CaptureEvent::Chord(vk, mask),
            _ => return,
        };
        if self.output.send(event).is_err() {
            DestroyWindow(hwnd);
        }
    }

    unsafe fn activate(&self, hwnd: HWND) {
        if has_focus(hwnd) {
            self.transition(hwnd, Phase::Listening(0));
        } else if self.activation.get().elapsed() >= ACTIVATION_GRACE {
            // Foreground activation is asynchronous. Keep a non-modal approval
            // action on screen if Windows leaves the previous application active.
            self.transition(hwnd, Phase::Approval);
        }
    }
}

unsafe fn has_focus(hwnd: HWND) -> bool {
    IsWindowVisible(hwnd) != 0 && GetForegroundWindow() == hwnd && GetFocus() == hwnd
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The dedicated UI thread owns this request until after DestroyWindow.
    let Some(request) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Request).as_ref() else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    let phase = request.phase.get();
    match msg {
        WM_DESTROY => PostQuitMessage(0),
        WM_KILLFOCUS | WM_ACTIVATE if msg == WM_KILLFOCUS || wp as u32 & 0xffff == WA_INACTIVE => {
            request.pressed.set(None);
            if !matches!(phase, Phase::Waiting | Phase::Approval) {
                request.cancel.store(true, Ordering::Release);
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        WM_LBUTTONDOWN if phase == Phase::Approval => {
            request.pressed.set(request.approval_button(lp));
            SetCapture(hwnd);
        }
        WM_LBUTTONUP if phase == Phase::Approval => {
            let down = request.pressed.take();
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            if down == request.approval_button(lp) {
                match down {
                    Some(true) => {
                        SetFocus(hwnd);
                        if has_focus(hwnd) {
                            request.transition(hwnd, Phase::Listening(0));
                        }
                    }
                    Some(false) => {
                        DestroyWindow(hwnd);
                    }
                    None => {}
                }
            }
        }
        WM_CAPTURECHANGED => request.pressed.set(None),
        WM_TIMER => {
            if request.cancelled() {
                DestroyWindow(hwnd);
            } else if phase == Phase::Waiting {
                request.activate(hwnd);
            } else if phase != Phase::Approval && !has_focus(hwnd) {
                DestroyWindow(hwnd);
            }
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if wp <= 255 && has_focus(hwnd) && !request.cancelled() {
                // An activation may complete between timer messages. Only the
                // explicit allow button can leave the approval state.
                if phase == Phase::Waiting {
                    request.activate(hwnd);
                }
                let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                let next = request.phase.get().key(wp as u8, down, lp & (1 << 30) != 0);
                request.transition(hwnd, next);
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

pub(crate) fn capture(cancel: Arc<AtomicBool>, output: Sender<CaptureEvent>) {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    unsafe {
        // This thread is created for one badge only. Render at physical display
        // resolution instead of stretching a 96-DPI bitmap on scaled monitors.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let request = Request::new(cancel, (GetDpiForSystem() as i32).max(96), output);
        let instance = GetModuleHandleW(ptr::null());
        let class = w!("FlashLinkShortcutWindow");
        if request.cancelled() {
            return;
        }
        if !*REGISTERED.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                lpszClassName: class,
                ..Default::default()
            }) != 0
        }) {
            let _ = request.output.send(CaptureEvent::Unavailable);
            return;
        }
        let (width, height) = (request.px(WIDTH), request.px(HEIGHT));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class,
            w!("FlashLink · 录制手机快捷键"),
            WS_POPUP,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            request.px(8),
            width,
            height,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            let _ = request.output.send(CaptureEvent::Unavailable);
            return;
        }
        let data = ptr::from_ref(&request) as isize;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, data);
        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == data
            && SetTimer(hwnd, 1, 80, None) != 0
            && request.paint(hwnd, Phase::Waiting)
        {
            request.activation.set(Instant::now());
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetActiveWindow(hwnd);
            SetFocus(hwnd);
            request.activate(hwnd);
            let mut msg = MSG::default();
            while !request.cancelled() && GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        } else {
            let _ = request.output.send(CaptureEvent::Unavailable);
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_and_first_chord_only() {
        assert_eq!(Phase::Waiting.key(b'A', true, false), Phase::Waiting);
        let start = Phase::Listening(0);
        assert_eq!(start.key(0x11, false, false), start);
        assert_eq!(start.key(b'K', true, true), start);
        let held = start.key(0x11, true, false).key(0x12, true, false);
        assert_eq!(held.selected(), None);
        let combo = held.key(b'K', true, false);
        assert_eq!(combo.selected(), Some((b'K', 6)));
        assert_eq!(combo.key(b'X', true, false), combo);
        assert_eq!(combo.key(0x11, false, false), combo);
    }

    #[test]
    fn modifiers_only_and_unsupported_keys() {
        let alt = Phase::Listening(0).key(0x12, true, false);
        assert_eq!(alt.key(0x12, false, false).selected(), Some((0, 4)));
        let both = alt.key(0x11, true, false);
        assert_eq!(both.key(0x12, false, false).selected(), Some((0, 6)));
        assert_eq!(
            both.key(0x7c, true, false)
                .key(0x11, false, false)
                .selected(),
            None
        );
        for vk in [0, 0x10, 0x11, 0x12, 0x5b, 0x6c, 0x7c, 0xe7, 0xff] {
            assert!(!supported(vk));
        }
    }

    #[test]
    fn approval_does_not_capture_a_key_before_the_user_allows_it() {
        assert_eq!(Phase::Approval.key(0x12, true, false), Phase::Approval);
        assert_eq!(Phase::Approval.key(b'A', true, false), Phase::Approval);
    }
}
