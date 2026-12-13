use super::{
    service::{self, Action, Event, GamepadControl, PrivacyControl},
    ui_bridge, Options,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::os::windows::process::CommandExt;
use std::{
    cell::{Cell, RefCell},
    io,
    path::{Path, PathBuf},
    ptr,
    sync::mpsc,
    thread,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        CreateFontW, CreatePen, DeleteObject, DrawTextW, Ellipse, FillRect, GetStockObject,
        GetSysColor, GetSysColorBrush, InvalidateRect, LineTo, MoveToEx, RoundRect, SelectObject,
        SetBkColor, SetBkMode, SetDCBrushColor, SetTextColor, UpdateWindow, COLOR_WINDOW,
        COLOR_WINDOWTEXT, DC_BRUSH, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_CENTER, DT_SINGLELINE,
        DT_VCENTER, FW_NORMAL, FW_SEMIBOLD, HDC, NULL_BRUSH, NULL_PEN, PS_SOLID, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
        Input::KeyboardAndMouse::{
            IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_F10,
        },
        WindowsAndMessaging::*,
    },
};

const RETRY: usize = 1001;
#[path = "desktop_menu.rs"]
pub(crate) mod desktop_menu;
const FIREWALL: usize = 1002;
const LOG: usize = 1003;
const LICENSES: usize = 1006;
const YES: usize = 1004;
const NO: usize = 1005;
const GAMEPAD: usize = 1007;
const ENABLE_HOST: usize = 1008;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
enum Input {
    RestoreTray,
    Button(usize),
    Close(HWND),
}
thread_local! {static INPUT:RefCell<Vec<Input>>=const{RefCell::new(Vec::new())};}
thread_local! {static STATE_DIR:RefCell<Option<PathBuf>>=const{RefCell::new(None)};}
thread_local! {static SHELL_RESTARTED:Cell<u32>=const{Cell::new(0)};}
thread_local! {static BUTTON_PROC:Cell<WNDPROC>=const{Cell::new(None)};}
thread_local! {static HOVER_BUTTON:Cell<HWND>=const{Cell::new(ptr::null_mut())};}
thread_local! {static MENU_OPEN:Cell<bool>=const{Cell::new(false)};}

unsafe extern "system" fn button_wndproc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // IsDialogMessageW sends BM_SETSTYLE on focus changes; ignore it so BS_OWNERDRAW stays intact.
        BM_SETSTYLE => {
            InvalidateRect(w, ptr::null(), 0);
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            return CallWindowProcW(BUTTON_PROC.with(Cell::get), w, WM_LBUTTONDOWN, wp, lp);
        }
        WM_MOUSEMOVE => {
            if HOVER_BUTTON.with(Cell::get) != w {
                let previous = HOVER_BUTTON.with(|h| h.replace(w));
                if !previous.is_null() {
                    InvalidateRect(previous, ptr::null(), 0);
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: w,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                InvalidateRect(w, ptr::null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            if HOVER_BUTTON.with(Cell::get) == w {
                HOVER_BUTTON.with(|h| h.set(ptr::null_mut()));
                InvalidateRect(w, ptr::null(), 0);
            }
        }
        WM_SETCURSOR => {
            if IsWindowEnabled(w) != 0 {
                SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND));
                return 1;
            }
        }
        WM_ENABLE | WM_SETFOCUS | WM_KILLFOCUS => {
            let result = CallWindowProcW(BUTTON_PROC.with(Cell::get), w, msg, wp, lp);
            InvalidateRect(w, ptr::null(), 0);
            return result;
        }
        WM_DESTROY => {
            if HOVER_BUTTON.with(Cell::get) == w {
                HOVER_BUTTON.with(|h| h.set(ptr::null_mut()));
            }
        }
        _ => {}
    }
    CallWindowProcW(BUTTON_PROC.with(Cell::get), w, msg, wp, lp)
}

/// `WM_ENDSESSION` also arrives when Restart Manager closes this app alone to replace its
/// files. The user stays logged in then, so the privacy guard must keep protecting the
/// desktop instead of restoring it in plain view.
fn session_is_ending(wparam: WPARAM, lparam: LPARAM) -> bool {
    wparam != 0 && (lparam & ENDSESSION_CLOSEAPP as isize) == 0
}

fn record_session_end(event: &str) {
    STATE_DIR.with(|d| {
        if let Some(dir) = d.borrow().as_deref() {
            super::privacy::record(dir, event);
        }
    });
}

unsafe extern "system" fn wndproc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != 0 && SHELL_RESTARTED.with(Cell::get) == msg {
        INPUT.with(|q| q.borrow_mut().push(Input::RestoreTray));
        return 0;
    }
    match msg {
        WM_ERASEBKGND
            if standard_palette() && GetDlgItem(w, desktop_menu::OPEN as i32).is_null() =>
        {
            paint_window(w, wp as HDC);
            1
        }
        WM_DRAWITEM if standard_palette() => {
            let dis = &*(lp as *const DRAWITEMSTRUCT);
            draw_button(dis);
            1
        }
        WM_CTLCOLORSTATIC if standard_palette() => {
            let id = GetDlgCtrlID(lp as HWND);
            let (background, foreground) = match id {
                RAIL_TITLE => (RAIL, INK),
                RAIL_LABEL => (RAIL, MUTED),
                RAIL_SELECTED => (SELECTION, INK),
                PAGE_TITLE => (PAPER, INK),
                PAGE_SUBTITLE => (PAPER, MUTED),
                PANEL_TITLE => (WHITE, INK),
                PANEL_TEXT => (WHITE, MUTED),
                CODE_LABEL => (SELECTION, BLUE),
                _ => return DefWindowProcW(w, msg, wp, lp),
            };
            let dc = wp as HDC;
            SetBkColor(dc, background);
            SetTextColor(dc, foreground);
            SetDCBrushColor(dc, background);
            GetStockObject(DC_BRUSH) as LRESULT
        }
        WM_SYSKEYDOWN
            if wp == VK_F10 as usize
                && (lp & (1 << 29)) == 0
                && GetWindow(w, GW_OWNER).is_null() =>
        {
            INPUT.with(|q| q.borrow_mut().push(Input::Button(desktop_menu::HOST_MENU)));
            0
        }
        WM_SYSCHAR
            if (wp == 'h' as usize || wp == 'H' as usize) && GetWindow(w, GW_OWNER).is_null() =>
        {
            INPUT.with(|q| q.borrow_mut().push(Input::Button(desktop_menu::HOST_MENU)));
            0
        }
        desktop_menu::TRAY_MESSAGE => {
            let id = match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_KEYUP => desktop_menu::OPEN,
                WM_RBUTTONUP | WM_CONTEXTMENU => desktop_menu::tray_action(w),
                _ => 0,
            };
            if id != 0 {
                INPUT.with(|q| q.borrow_mut().push(Input::Button(id)));
            }
            0
        }
        WM_QUERYENDSESSION => {
            // Never veto a Windows shutdown or logoff. Windows can still cancel it, so the
            // session is only treated as ending once WM_ENDSESSION confirms it.
            record_session_end("host_query_end_session");
            1
        }
        WM_ENDSESSION => {
            if session_is_ending(wp, lp) {
                // The session is ending now: tell the worker and the privacy guard to stop
                // protecting the desktop before Windows tears the session down.
                super::privacy_shutdown::mark_ending();
                record_session_end("host_end_session");
            }
            0
        }
        WM_CLOSE => {
            INPUT.with(|q| q.borrow_mut().push(Input::Close(w)));
            0
        }
        WM_COMMAND => {
            // Control notifications share WM_COMMAND with actual button clicks.
            if lp == 0 || (wp >> 16) == BN_CLICKED as usize {
                INPUT.with(|q| q.borrow_mut().push(Input::Button(wp & 0xffff)));
            }
            0
        }
        _ => unsafe { DefWindowProcW(w, msg, wp, lp) },
    }
}
// Labels remain native STATIC controls, so UI Automation and selection state can be read normally.
const RAIL_TITLE: i32 = 3010;
const RAIL_LABEL: i32 = 3011;
const RAIL_SELECTED: i32 = 3012;
const PAGE_TITLE: i32 = 3013;
const PAGE_SUBTITLE: i32 = 3014;
const PANEL_TITLE: i32 = 3015;
const PANEL_TEXT: i32 = 3016;
const CODE_LABEL: i32 = 3017;
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}
const PAPER: u32 = rgb(247, 249, 251);
const RAIL: u32 = rgb(237, 242, 246);
const RAIL_BORDER: u32 = rgb(221, 229, 237);
const CARD_BORDER: u32 = rgb(224, 231, 239);
const WHITE: u32 = rgb(255, 255, 255);
const BLUE: u32 = rgb(40, 111, 229);
const BLUE_HOVER: u32 = rgb(31, 95, 206);
const BLUE_PRESSED: u32 = rgb(23, 79, 178);
const SELECTION: u32 = rgb(224, 235, 255);
const INK: u32 = rgb(23, 29, 36);
const MUTED: u32 = rgb(75, 89, 103);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Tinted,
    Secondary,
    Sidebar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ButtonColors {
    fill: u32,
    border: u32,
    text: u32,
}

fn button_spec(id: usize) -> (ButtonKind, u32) {
    match id {
        YES => (ButtonKind::Primary, PAPER),
        RETRY | ENABLE_HOST | desktop_menu::PRIVACY => (ButtonKind::Primary, WHITE),
        FIREWALL | GAMEPAD => (ButtonKind::Tinted, WHITE),
        NO | desktop_menu::HOST_MENU => (ButtonKind::Secondary, PAPER),
        desktop_menu::DEVICES | desktop_menu::REPORT | LOG | LICENSES | desktop_menu::UPDATE => {
            (ButtonKind::Sidebar, RAIL)
        }
        _ => (ButtonKind::Secondary, PAPER),
    }
}

fn button_colors(kind: ButtonKind, disabled: bool, pressed: bool, hovered: bool) -> ButtonColors {
    if disabled {
        return match kind {
            ButtonKind::Primary => ButtonColors {
                fill: rgb(230, 236, 242),
                border: rgb(218, 226, 234),
                text: rgb(142, 154, 166),
            },
            ButtonKind::Tinted => ButtonColors {
                fill: rgb(241, 244, 248),
                border: rgb(224, 230, 237),
                text: rgb(148, 159, 171),
            },
            ButtonKind::Secondary => ButtonColors {
                fill: rgb(244, 247, 250),
                border: rgb(226, 232, 238),
                text: rgb(148, 159, 171),
            },
            ButtonKind::Sidebar => ButtonColors {
                fill: rgb(241, 244, 248),
                border: rgb(224, 230, 236),
                text: rgb(148, 159, 171),
            },
        };
    }
    match (kind, pressed, hovered) {
        (ButtonKind::Primary, true, _) => ButtonColors {
            fill: BLUE_PRESSED,
            border: BLUE_PRESSED,
            text: WHITE,
        },
        (ButtonKind::Primary, false, true) => ButtonColors {
            fill: BLUE_HOVER,
            border: BLUE_HOVER,
            text: WHITE,
        },
        (ButtonKind::Primary, false, false) => ButtonColors {
            fill: BLUE,
            border: BLUE,
            text: WHITE,
        },
        (ButtonKind::Tinted, true, _) => ButtonColors {
            fill: rgb(204, 222, 255),
            border: BLUE,
            text: rgb(22, 76, 173),
        },
        (ButtonKind::Tinted, false, true) => ButtonColors {
            fill: rgb(221, 234, 255),
            border: rgb(154, 189, 248),
            text: rgb(28, 92, 203),
        },
        (ButtonKind::Tinted, false, false) => ButtonColors {
            fill: rgb(235, 242, 255),
            border: rgb(191, 212, 251),
            text: BLUE,
        },
        (ButtonKind::Secondary, true, _) => ButtonColors {
            fill: rgb(229, 236, 244),
            border: rgb(148, 171, 197),
            text: INK,
        },
        (ButtonKind::Secondary, false, true) => ButtonColors {
            fill: rgb(242, 246, 250),
            border: rgb(176, 193, 212),
            text: INK,
        },
        (ButtonKind::Secondary, false, false) => ButtonColors {
            fill: WHITE,
            border: rgb(208, 217, 227),
            text: INK,
        },
        (ButtonKind::Sidebar, true, _) => ButtonColors {
            fill: SELECTION,
            border: BLUE,
            text: rgb(25, 86, 194),
        },
        (ButtonKind::Sidebar, false, true) => ButtonColors {
            fill: rgb(243, 247, 255),
            border: rgb(175, 202, 246),
            text: BLUE,
        },
        (ButtonKind::Sidebar, false, false) => ButtonColors {
            fill: WHITE,
            border: rgb(218, 226, 235),
            text: INK,
        },
    }
}

unsafe fn draw_button(dis: &DRAWITEMSTRUCT) {
    let dc = dis.hDC;
    let rect = dis.rcItem;
    let id = dis.CtlID as usize;
    let (kind, parent_bg) = button_spec(id);
    let disabled = (dis.itemState & ODS_DISABLED) != 0;
    let menu_active = id == desktop_menu::HOST_MENU && MENU_OPEN.with(Cell::get);
    let pressed = !disabled && (((dis.itemState & ODS_SELECTED) != 0) || menu_active);
    let hovered = !disabled && HOVER_BUTTON.with(Cell::get) == dis.hwndItem;
    let focused = !disabled && (dis.itemState & ODS_FOCUS) != 0;
    let colors = button_colors(kind, disabled, pressed, hovered);

    let brush = GetStockObject(DC_BRUSH);
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    SetDCBrushColor(dc, parent_bg);
    FillRect(dc, &rect, brush);

    let border_pen = CreatePen(PS_SOLID as i32, 1, colors.border);
    SelectObject(dc, border_pen);
    SetDCBrushColor(dc, colors.fill);
    RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, 12, 12);
    SelectObject(dc, old_pen);
    DeleteObject(border_pen);

    if focused {
        let (focus_color, width, inset, radius) = if kind == ButtonKind::Primary {
            (WHITE, 1, 3, 8)
        } else {
            (BLUE, 2, 1, 10)
        };
        let focus_pen = CreatePen(PS_SOLID as i32, width, focus_color);
        let prev_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let prev_pen = SelectObject(dc, focus_pen);
        RoundRect(
            dc,
            rect.left + inset,
            rect.top + inset,
            rect.right - inset,
            rect.bottom - inset,
            radius,
            radius,
        );
        SelectObject(dc, prev_pen);
        SelectObject(dc, prev_brush);
        DeleteObject(focus_pen);
    }

    let mut buffer = [0u16; 128];
    let len = GetWindowTextW(dis.hwndItem, buffer.as_mut_ptr(), buffer.len() as i32);
    let mut text_rect = rect;
    if id == desktop_menu::HOST_MENU {
        text_rect.right -= 16;
    }
    if pressed {
        text_rect.top += 1;
        text_rect.bottom += 1;
    }
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, colors.text);
    DrawTextW(
        dc,
        buffer.as_ptr(),
        len,
        &mut text_rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    if id == desktop_menu::HOST_MENU {
        let cx = rect.right - 16;
        let cy = (rect.top + rect.bottom) / 2 + if pressed { 1 } else { 0 };
        let chevron_pen = CreatePen(PS_SOLID as i32, 1, MUTED);
        let prev_pen = SelectObject(dc, chevron_pen);
        MoveToEx(dc, cx - 4, cy - 2, ptr::null_mut());
        LineTo(dc, cx, cy + 2);
        LineTo(dc, cx + 5, cy - 3);
        SelectObject(dc, prev_pen);
        DeleteObject(chevron_pen);
    }

    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
}

fn standard_palette() -> bool {
    // Keep the user's system colors in custom and dark/high-contrast color schemes.
    unsafe { GetSysColor(COLOR_WINDOW) == WHITE && GetSysColor(COLOR_WINDOWTEXT) == 0 }
}

unsafe fn tile(dc: HDC, color: u32, rect: (i32, i32, i32, i32), radius: i32) {
    SetDCBrushColor(dc, color);
    let (left, top, right, bottom) = rect;
    RoundRect(dc, left, top, right, bottom, radius, radius);
}

unsafe fn bordered_tile(dc: HDC, fill: u32, border: u32, rect: (i32, i32, i32, i32), radius: i32) {
    let pen = CreatePen(PS_SOLID as i32, 1, border);
    let prev_pen = SelectObject(dc, pen);
    SetDCBrushColor(dc, fill);
    let (left, top, right, bottom) = rect;
    RoundRect(dc, left, top, right, bottom, radius, radius);
    SelectObject(dc, prev_pen);
    DeleteObject(pen);
}

unsafe fn paint_window(window: HWND, dc: HDC) {
    let mut bounds = RECT::default();
    GetClientRect(window, &mut bounds);
    let brush = GetStockObject(DC_BRUSH);
    let old_brush = SelectObject(dc, brush);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    SetDCBrushColor(dc, PAPER);
    FillRect(dc, &bounds, brush);
    if GetWindow(window, GW_OWNER).is_null() {
        tile(dc, RAIL, (0, 0, 180, bounds.bottom), 0);
        tile(dc, RAIL_BORDER, (179, 0, 181, bounds.bottom), 0);
        tile(dc, SELECTION, (8, 115, 172, 158), 12);
        tile(dc, BLUE, (8, 125, 11, 148), 3);
        // A monitor glyph marks the local computer in the device sidebar.
        tile(dc, BLUE, (20, 127, 43, 143), 4);
        tile(dc, WHITE, (22, 129, 41, 140), 2);
        tile(dc, BLUE, (27, 144, 36, 146), 2);
        bordered_tile(
            dc,
            WHITE,
            CARD_BORDER,
            (198, 96, bounds.right - 18, 288),
            16,
        );
        tile(dc, SELECTION, (214, 110, 247, 143), 10);
        SetDCBrushColor(dc, BLUE);
        Ellipse(dc, 225, 121, 236, 132);
        bordered_tile(
            dc,
            WHITE,
            CARD_BORDER,
            (198, 300, bounds.right - 18, 455),
            16,
        );
        bordered_tile(
            dc,
            WHITE,
            CARD_BORDER,
            (198, 467, bounds.right - 18, 606),
            16,
        );
    } else {
        bordered_tile(dc, WHITE, CARD_BORDER, (14, 14, bounds.right - 14, 232), 14);
        tile(dc, SELECTION, (28, 162, bounds.right - 28, 219), 12);
    }
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
}

pub fn notice(s: &str) {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(s).as_ptr(),
            wide("FlashLink").as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

const FIRST_LAUNCH_TITLE: &str = "FlashLink · 首次启动";
const FIRST_LAUNCH_MESSAGE: &str = concat!(
    "点击“确定”后，FlashLink 会校验内置串流引擎。你可以连接其他电脑，也可以允许其他设备连接本机。\r\n\r\n",
    "如果 Windows 防火墙询问是否允许 FlashLink 或 FlashLink 串流引擎（FlashLinkStream.exe）访问网络，",
    "请仅在受信任的专用网络中允许访问，以便局域网内的设备发现这台电脑。\r\n\r\n",
    "首次需要防窥时，请在主机上点击“开启防窥模式”。Windows 可能会请求管理员权限来安装显示驱动和服务。"
);

fn confirm_first_launch(
    directory: &Path,
    update_trial: bool,
    confirm: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    use std::fs;
    use std::io::Write;

    // The old host may have failed before creating a profile. Its updater is waiting
    // for Online/Paused and will roll back a trial blocked on an interactive notice.
    if update_trial || directory.join("flashlink-demo.conf").try_exists()? {
        return Ok(true);
    }
    fs::create_dir_all(directory)?;
    let mut marker = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("first-launch.notice"))?;
    marker.lock()?;
    if marker.metadata()?.len() > 0 {
        return Ok(true);
    }
    if !confirm()? {
        return Ok(false);
    }
    marker.write_all(b"acknowledged\n")?;
    Ok(true)
}

fn explain_first_launch() -> io::Result<bool> {
    let choice = unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(FIRST_LAUNCH_MESSAGE).as_ptr(),
            wide(FIRST_LAUNCH_TITLE).as_ptr(),
            MB_OKCANCEL | MB_ICONINFORMATION | MB_SETFOREGROUND,
        )
    };
    match choice {
        0 => Err(io::Error::last_os_error()),
        IDOK => Ok(true),
        _ => Ok(false),
    }
}
fn window_handle(title: &str, parent: HWND, width: i32, height: i32) -> HWND {
    let style = if parent.is_null() {
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
    } else {
        WS_CAPTION | WS_SYSMENU | WS_POPUP
    };
    unsafe {
        CreateWindowExW(
            0,
            wide("FlashLinkHostWindow").as_ptr(),
            wide(title).as_ptr(),
            style | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            parent,
            ptr::null_mut(),
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        )
    }
}
struct Font(windows_sys::Win32::Graphics::Gdi::HFONT);
impl Font {
    fn new(size: i32, bold: bool) -> Self {
        Self(unsafe {
            CreateFontW(
                -size,
                0,
                0,
                0,
                if bold { FW_SEMIBOLD } else { FW_NORMAL } as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                DEFAULT_QUALITY as u32,
                0,
                wide("Microsoft YaHei UI").as_ptr(),
            )
        })
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}
fn child(
    parent: HWND,
    class: &str,
    title: &str,
    id: usize,
    rect: (i32, i32, i32, i32),
    font: &Font,
) -> HWND {
    let (x, y, w, h) = rect;
    let owner_draw = class == "BUTTON" && standard_palette();
    let style = WS_CHILD
        | WS_VISIBLE
        | if class == "BUTTON" {
            WS_TABSTOP | if owner_draw { BS_OWNERDRAW as u32 } else { 0 }
        } else {
            0
        };
    unsafe {
        let handle = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(title).as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            id as _,
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        if owner_draw && !handle.is_null() {
            let previous = SetWindowLongPtrW(handle, GWLP_WNDPROC, button_wndproc as isize);
            if previous != 0 && BUTTON_PROC.with(Cell::get).is_none() {
                BUTTON_PROC.with(|slot| slot.set(std::mem::transmute::<isize, WNDPROC>(previous)));
            }
        }
        SendMessageW(handle, WM_SETFONT, font.0 as WPARAM, 1);
        handle
    }
}
fn set_text(w: HWND, s: &str) {
    unsafe {
        SetWindowTextW(w, wide(s).as_ptr());
    }
}
fn visible(w: HWND, v: bool) {
    unsafe {
        ShowWindow(w, if v { SW_SHOW } else { SW_HIDE });
    }
}
fn enable(w: HWND, v: bool) {
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(w, v.into());
    }
}
fn privacy_control(window: HWND, button: HWND, control: PrivacyControl) {
    let label = match control {
        PrivacyControl::Install => "准备防窥组件",
        PrivacyControl::Enable => "开启防窥模式",
        PrivacyControl::Disable => "关闭防窥模式",
        PrivacyControl::Busy => "防窥模式",
    };
    let enabled = control != PrivacyControl::Busy;
    set_text(button, label);
    enable(button, enabled);
    desktop_menu::set_privacy(window, label, enabled);
}
fn gamepad_control(button: HWND, control: GamepadControl) {
    let label = match control {
        GamepadControl::Install => "安装手柄驱动",
        GamepadControl::Ready | GamepadControl::Busy => "手柄转发",
    };
    set_text(button, label);
    enable(button, control == GamepadControl::Install);
}
pub(crate) fn start(
    options: Options,
    events: mpsc::Sender<Event>,
) -> (mpsc::Sender<Action>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        if let Err(error) = service::serve(&options, &events, &rx) {
            if let Ok(dir) = service::profile_dir(&options) {
                let _ = crate::profile::Profile::record_host_error(&dir, &error);
            }
            let _ = events.send(Event::Failed(error));
        }
    });
    (tx, worker)
}

pub fn window(options: Options) -> Result<(), String> {
    // Both download formats enter here. Explain Windows prompts before the UI bridge binds
    // a socket or the worker starts the engine and requests driver elevation.
    let dir = service::profile_dir(&options)?;
    STATE_DIR.with(|d| *d.borrow_mut() = Some(dir.clone()));
    if options.sunshine.is_none()
        && crate::setup::installed_root().is_none()
        && !confirm_first_launch(
            &dir,
            std::env::var_os("FLASHLINK_UPDATE_BOOT").is_some(),
            explain_first_launch,
        )
        .map_err(|e| format!("无法准备首次启动：{e}"))?
    {
        return Ok(());
    }
    // Windows scales this logical layout per display; leave bitmap scaling to the OS on high DPI.
    let name = wide("FlashLinkHostWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: unsafe { GetModuleHandleW(ptr::null()) },
        hIcon: desktop_menu::load_app_icon(),
        hCursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) },
        hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
        lpszClassName: name.as_ptr(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let main = window_handle("FlashLink · Windows 主机", ptr::null_mut(), 758, 652);
    if main.is_null() {
        return Err(format!(
            "无法打开 Windows 窗口：{}",
            io::Error::last_os_error()
        ));
    }
    let mut state = ui_bridge::State::for_profile(&dir);
    let initial = state.snapshot();
    if let Some(exe) = ui_bridge::frontend_path() {
        if let Ok((bridge, frontend)) = ui_bridge::Bridge::start(&exe, initial.clone()) {
            return bridge_loop(main, options, state, bridge, frontend, &exe);
        }
    }
    // The native fallback has no controller. A failed panel handshake cannot
    // complete a controller-only update trial, so let the installer roll back.
    if std::env::var_os("FLASHLINK_UPDATE_BOOT").is_some() && !ui_bridge::load_host_enabled(&dir) {
        unsafe { DestroyWindow(main) };
        return Ok(());
    }
    let normal = Font::new(16, false);
    let button_font = Font::new(15, false);
    let button_bold = Font::new(15, true);
    let small = Font::new(14, false);
    let heading = Font::new(28, true);
    let title = Font::new(20, true);
    child(
        main,
        "STATIC",
        "FlashLink",
        RAIL_TITLE as _,
        (18, 24, 150, 37),
        &heading,
    );
    child(
        main,
        "STATIC",
        "我的设备",
        RAIL_LABEL as _,
        (18, 85, 140, 21),
        &small,
    );
    child(
        main,
        "STATIC",
        "这台电脑",
        RAIL_SELECTED as _,
        (53, 125, 108, 23),
        &normal,
    );
    for (id, label, y) in [
        (desktop_menu::DEVICES, "管理已授权设备", 182),
        (desktop_menu::REPORT, "导出诊断报告", 227),
        (LOG, "查看日志", 272),
        (LICENSES, "开源许可", 317),
        (desktop_menu::UPDATE, "检查更新", 362),
    ] {
        child(main, "BUTTON", label, id, (12, y, 156, 34), &button_font);
    }
    let update_text = child(
        main,
        "STATIC",
        "",
        RAIL_LABEL as _,
        (12, 408, 156, 52),
        &small,
    );
    let mut last_update_status = "";
    let mut failed_host_reservation = None;
    child(
        main,
        "STATIC",
        &initial.host_name,
        PAGE_TITLE as _,
        (204, 17, 408, 40),
        &heading,
    );
    let host_menu = child(
        main,
        "BUTTON",
        "主机(&H)",
        desktop_menu::HOST_MENU,
        (622, 20, 102, 34),
        &button_font,
    );
    child(
        main,
        "STATIC",
        &format!(
            "Windows  ·  本机被控  ·  {}",
            flashlink_update::WINDOWS_VERSION
        ),
        PAGE_SUBTITLE as _,
        (205, 60, 488, 24),
        &small,
    );
    let phase = child(
        main,
        "STATIC",
        &initial.engine.title,
        PANEL_TITLE as _,
        (257, 112, 443, 45),
        &title,
    );
    let details = child(
        main,
        "STATIC",
        if initial.host_enabled {
            &initial.engine.details
        } else {
            "控制面板未能打开。本机仍不接受远程连接。要使用控制端，请退出并重新打开 FlashLink。"
        },
        PANEL_TEXT as _,
        (217, 158, 485, 74),
        &normal,
    );
    let firewall = child(
        main,
        "BUTTON",
        "允许专用网络连接",
        FIREWALL,
        (216, 239, 156, 34),
        &button_font,
    );
    let retry = child(
        main,
        "BUTTON",
        "重新启动",
        RETRY,
        (382, 239, 108, 34),
        &button_bold,
    );
    let enable_host = child(
        main,
        "BUTTON",
        "开启被控",
        ENABLE_HOST,
        (382, 239, 108, 34),
        &button_bold,
    );
    visible(enable_host, !initial.host_enabled);
    child(
        main,
        "STATIC",
        "防窥模式",
        PANEL_TITLE as _,
        (217, 316, 486, 31),
        &title,
    );
    let note = child(
        main,
        "STATIC",
        &initial.privacy.message,
        PANEL_TEXT as _,
        (217, 350, 486, 62),
        &normal,
    );
    let privacy_button = child(
        main,
        "BUTTON",
        "防窥模式",
        desktop_menu::PRIVACY,
        (216, 413, 156, 34),
        &button_bold,
    );
    child(
        main,
        "STATIC",
        "手柄转发",
        PANEL_TITLE as _,
        (217, 481, 486, 31),
        &title,
    );
    let gamepad_note = child(
        main,
        "STATIC",
        &initial.gamepad.message,
        PANEL_TEXT as _,
        (217, 513, 486, 52),
        &normal,
    );
    let gamepad_button = child(
        main,
        "BUTTON",
        "手柄转发",
        GAMEPAD,
        (216, 566, 156, 34),
        &button_font,
    );
    visible(retry, false);
    enable(firewall, false);
    let consent = window_handle("FlashLink · 连接请求", main, 515, 336);
    if consent.is_null() {
        return Err("无法创建配对窗口".into());
    }
    child(
        consent,
        "STATIC",
        "首次设备授权",
        PANEL_TEXT as _,
        (29, 26, 440, 20),
        &small,
    );
    let device = child(
        consent,
        "STATIC",
        "",
        PANEL_TITLE as _,
        (28, 54, 445, 43),
        &title,
    );
    let identity = child(
        consent,
        "STATIC",
        "",
        PANEL_TEXT as _,
        (29, 105, 446, 49),
        &normal,
    );
    child(
        consent,
        "STATIC",
        "确认码",
        CODE_LABEL as _,
        (42, 183, 51, 23),
        &small,
    );
    let code = child(
        consent,
        "STATIC",
        "",
        CODE_LABEL as _,
        (104, 169, 353, 43),
        &heading,
    );
    child(
        consent,
        "BUTTON",
        "拒绝",
        NO,
        (255, 247, 93, 36),
        &button_font,
    );
    child(
        consent,
        "BUTTON",
        "允许连接",
        YES,
        (359, 247, 117, 36),
        &button_bold,
    );
    let mut privacy = PrivacyControl::Busy;
    let mut privacy_result = String::new();
    privacy_control(main, privacy_button, privacy);
    let mut gamepad = GamepadControl::Busy;
    gamepad_control(gamepad_button, gamepad);
    let mut tray = desktop_menu::Tray::install(main);
    SHELL_RESTARTED.with(|id| id.set(tray.shell_restarted));
    visible(main, !crate::setup::tray_start() || !tray.available);
    let (event_tx, event_rx) = mpsc::channel();
    let (mut commands, mut worker) =
        state.start_if_enabled(|| start(options.clone(), event_tx.clone()));
    let mut pending = None;
    let mut connection = None;
    let mut firewall_active = false;
    let (fw_tx, fw_rx) = mpsc::channel::<String>();
    let (report_tx, report_rx) = mpsc::channel::<Result<String, String>>();
    let mut exporting = false;
    let mut updater = crate::host_update::Client::new();
    let mut update_idle = false;
    let mut next_idle_probe = std::time::Instant::now();
    let mut handoff = false;
    let mut testing_startup = std::env::var_os("FLASHLINK_UPDATE_BOOT").is_some();
    unsafe {
        SetTimer(main, 1, 150, None);
    }
    let mut msg = MSG::default();
    'events: while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        if unsafe { IsDialogMessageW(if pending.is_some() { consent } else { main }, &msg) } == 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for event in event_rx.try_iter() {
            match event {
                Event::Wan(_) | Event::WanPair(_) => (),
                Event::UpdateIdle(idle) => update_idle = idle,
                Event::StoppedForUpdate => {
                    handoff = true;
                    break 'events;
                }
                Event::Devices(Ok(devices)) if !devices.is_empty() => {
                    desktop_menu::show(main);
                    if let Some(id) = desktop_menu::select_device(main, &devices) {
                        let _ = commands.send(Action::Revoke(id));
                    }
                }
                Event::Devices(Ok(_)) => notice("当前没有已授权的设备。"),
                Event::Devices(Err(error)) => notice(&error),
                Event::Paused(state) => {
                    update_idle = false;
                    if testing_startup {
                        crate::host_update::acknowledge_startup();
                        testing_startup = false;
                    }
                    use crate::privacy_time::Desktop;
                    connection = None;
                    pending = None;
                    enable(firewall, false);
                    visible(consent, false);
                    visible(retry, false);
                    privacy = PrivacyControl::Busy;
                    privacy_control(main, privacy_button, privacy);
                    gamepad = GamepadControl::Busy;
                    gamepad_control(gamepad_button, gamepad);
                    set_text(gamepad_note, "请在本机解锁 Windows 后再检查虚拟手柄驱动。");
                    let (heading, explanation)=match state {
                        Desktop::Recovering=>("正在恢复显示","恢复原显示配置后，主机会在桌面可用时自动上线。如果 Windows 暂时拒绝恢复，可在本机解锁后通过“主机 → 本机恢复显示…”确认。"),
                        Desktop::Locked=>("等待本机解锁","Windows 已锁定。请在这台电脑上解锁后再连接。"),
                        Desktop::Unknown=>("正在确认 Windows 桌面状态","确认当前用户的桌面已解锁后，主机会自动恢复连接。"),
                        Desktop::Ready=>continue,
                    };
                    set_text(phase, heading);
                    set_text(details, explanation);
                    set_text(
                        note,
                        if state == Desktop::Recovering {
                            "正在恢复实体屏，请等待恢复完成。"
                        } else {
                            "请在本机解锁 Windows 后使用防窥模式。"
                        },
                    );
                }
                Event::Online {
                    base, exe, address, ..
                } => {
                    if testing_startup {
                        crate::host_update::acknowledge_startup();
                        testing_startup = false;
                    }
                    set_text(phase, "已就绪，等待设备连接");
                    set_text(details,&format!("电脑地址   {address}:{base}\r\n首次连接时，请核对两端的确认码，确认一致后再允许连接。"));
                    connection = Some((exe, base));
                    enable(firewall, true);
                }
                Event::Privacy(control, text) => {
                    privacy_result = text;
                    privacy = if control == PrivacyControl::Enable {
                        PrivacyControl::Busy
                    } else {
                        control
                    };
                    privacy_control(main, privacy_button, privacy);
                    set_text(note, &privacy_result);
                }
                Event::PrivacyAvailability {
                    can_enable,
                    condition,
                } => {
                    if privacy != PrivacyControl::Disable {
                        if privacy != PrivacyControl::Install {
                            privacy = if can_enable {
                                PrivacyControl::Enable
                            } else {
                                PrivacyControl::Busy
                            };
                        }
                        privacy_control(main, privacy_button, privacy);
                        let text = if privacy_result.is_empty() {
                            condition
                        } else {
                            format!("{privacy_result}\r\n{condition}")
                        };
                        set_text(note, &text);
                    }
                }
                Event::Gamepad(control, text) => {
                    gamepad = control;
                    gamepad_control(gamepad_button, gamepad);
                    set_text(gamepad_note, &text);
                }
                Event::Status(text) => set_text(phase, &text),
                Event::Ask {
                    id,
                    name,
                    address,
                    code: token,
                } => {
                    pending = Some(id);
                    set_text(device, &format!("{} 请求连接", name));
                    set_text(
                        identity,
                        &format!("设备地址  {address}\r\n请核对两台设备上的确认码。"),
                    );
                    set_text(code, &token);
                    visible(main, true);
                    visible(consent, true);
                    unsafe {
                        ShowWindow(main, SW_RESTORE);
                        SetForegroundWindow(consent);
                        FlashWindow(consent, 1);
                    }
                }
                Event::Dismiss => {
                    pending = None;
                    visible(consent, false);
                }
                Event::Failed(text) => {
                    update_idle = false;
                    updater.retry_handoff();
                    if testing_startup {
                        break 'events;
                    }
                    connection = None;
                    privacy = PrivacyControl::Busy;
                    privacy_control(main, privacy_button, privacy);
                    set_text(note, "主机未就绪。请先重新启动串流引擎。");
                    gamepad = GamepadControl::Busy;
                    gamepad_control(gamepad_button, gamepad);
                    set_text(gamepad_note, "主机未就绪。请先重新启动串流引擎。");
                    enable(firewall, false);
                    pending = None;
                    visible(consent, false);
                    set_text(phase, "主机未就绪");
                    set_text(details, &text);
                    visible(retry, true);
                }
            }
        }
        for message in fw_rx.try_iter() {
            firewall_active = false;
            enable(firewall, connection.is_some());
            notice(&message);
        }
        for result in report_rx.try_iter() {
            exporting = false;
            match result {
                Ok(path) => notice(&format!("诊断报告已保存到文稿文件夹：\r\n{path}")),
                Err(error) => notice(&format!("无法导出诊断报告：{error}")),
            }
        }
        let stopped = worker.as_ref().is_none_or(thread::JoinHandle::is_finished);
        if !updater.needs_idle() {
            update_idle = false;
        } else if !stopped && std::time::Instant::now() >= next_idle_probe {
            let _ = commands.send(Action::CheckUpdateIdle);
            next_idle_probe = std::time::Instant::now() + std::time::Duration::from_secs(1);
        }
        if updater.poll(main, (update_idle || stopped) && pending.is_none()) {
            if stopped {
                match service::reserve_failed_host(&options) {
                    Ok(guard) => {
                        failed_host_reservation = Some(guard);
                        handoff = true;
                        break 'events;
                    }
                    Err(error) => {
                        updater.cancel_handoff();
                        notice(&error);
                    }
                }
            } else {
                let _ = commands.send(Action::StopForUpdate);
            }
        }
        if updater.status() != last_update_status {
            last_update_status = updater.status();
            set_text(update_text, last_update_status);
        }
        let inputs = INPUT.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for input in inputs {
            match input {
                Input::RestoreTray => tray.restore_icon(),
                Input::Close(w) if w == main && tray.available => {
                    if pending.is_some() {
                        desktop_menu::show(consent);
                    } else {
                        visible(main, false);
                    }
                }
                Input::Close(w) if w == main => break 'events,
                Input::Button(desktop_menu::HOST_MENU) => {
                    MENU_OPEN.with(|open| open.set(true));
                    unsafe {
                        InvalidateRect(host_menu, ptr::null(), 0);
                        UpdateWindow(host_menu);
                    }
                    let selected = desktop_menu::host_menu_action(main, host_menu);
                    MENU_OPEN.with(|open| open.set(false));
                    unsafe {
                        InvalidateRect(host_menu, ptr::null(), 0);
                    }
                    if selected != 0 {
                        INPUT.with(|q| q.borrow_mut().push(Input::Button(selected)));
                        unsafe {
                            PostMessageW(main, WM_NULL, 0, 0);
                        }
                    }
                }
                Input::Button(desktop_menu::EXIT) => break 'events,
                Input::Button(desktop_menu::UPDATE) => {
                    desktop_menu::show(main);
                    updater.check(true);
                    set_text(update_text, updater.status());
                    last_update_status = updater.status();
                }
                Input::Button(desktop_menu::REPORT) if !exporting => {
                    if let Ok(dir) = service::profile_dir(&options) {
                        exporting = true;
                        let tx = report_tx.clone();
                        thread::spawn(move || {
                            let _ = tx.send(export_report(&dir));
                        });
                    }
                }
                Input::Button(desktop_menu::PRIVACY)
                    if connection.is_some() && privacy != PrivacyControl::Busy =>
                {
                    if commands
                        .send(Action::SetPrivacy(privacy != PrivacyControl::Disable))
                        .is_ok()
                    {
                        privacy = PrivacyControl::Busy;
                        privacy_control(main, privacy_button, privacy);
                    }
                }
                Input::Button(GAMEPAD) if gamepad == GamepadControl::Install => {
                    if commands.send(Action::InstallGamepad).is_ok() {
                        gamepad = GamepadControl::Busy;
                        gamepad_control(gamepad_button, gamepad);
                    }
                }
                Input::Button(desktop_menu::RESTORE) => {
                    if connection.is_some() {
                        notice("请先结束隐私模式。串流服务停止后可在本机恢复显示。");
                    } else if unsafe {
                        MessageBoxW(
                            main,
                            wide("继续会将 Windows 桌面显示在实体屏幕上。确认你正在本机恢复显示？")
                                .as_ptr(),
                            wide("本机恢复显示").as_ptr(),
                            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                        )
                    } == IDYES
                    {
                        if let Err(e) = service::profile_dir(&options)
                            .and_then(|d| super::privacy::request_local_restore(&d))
                        {
                            notice(&e);
                        }
                    }
                }
                Input::Button(desktop_menu::OPEN) => {
                    desktop_menu::show(if pending.is_some() { consent } else { main })
                }
                Input::Button(desktop_menu::DEVICES) => {
                    if connection.is_some() && pending.is_none() {
                        let _ = commands.send(Action::ListDevices);
                    } else {
                        notice("请先等待主机就绪并处理当前的连接请求。");
                    }
                }
                Input::Close(_) | Input::Button(NO) => {
                    if let Some(id) = pending.take() {
                        let _ = commands.send(Action::Answer(id, false));
                        visible(consent, false);
                    }
                }
                Input::Button(YES) => {
                    if let Some(id) = pending.take() {
                        let _ = commands.send(Action::Answer(id, true));
                        visible(consent, false);
                        set_text(phase, "正在确认配对…");
                    }
                }
                Input::Button(id)
                    if (id == ENABLE_HOST && worker.is_none())
                        || (id == RETRY
                            && worker.as_ref().is_some_and(thread::JoinHandle::is_finished)) =>
                {
                    if id == ENABLE_HOST {
                        if unsafe {
                            MessageBoxW(
                                main,
                                wide("允许其他设备连接本机？已授权的设备可以重新连接。此设置将在下次启动时保留。").as_ptr(),
                                wide("开启本机被控").as_ptr(),
                                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                            )
                        } != IDYES
                        {
                            continue;
                        }
                        if let Err(e) = state.save_host_mode(&dir, true) {
                            notice(&format!("无法保存被控模式设置：{e}"));
                            continue;
                        }
                        visible(enable_host, false);
                    }
                    visible(retry, false);
                    enable(firewall, false);
                    connection = None;
                    state.restarting();
                    let pending_start = state.snapshot();
                    set_text(phase, &pending_start.engine.title);
                    set_text(details, &pending_start.engine.details);
                    set_text(note, &pending_start.privacy.message);
                    set_text(gamepad_note, &pending_start.gamepad.message);
                    (commands, worker) =
                        state.start_if_enabled(|| start(options.clone(), event_tx.clone()));
                }
                Input::Button(FIREWALL) if !firewall_active => {
                    if let Some((engine, base)) = connection.clone() {
                        firewall_active = true;
                        enable(firewall, false);
                        let tx = fw_tx.clone();
                        thread::spawn(move || {
                            let status = firewall_setup(&engine, base)
                                .unwrap_or_else(|e| format!("专用网络设置失败：{e}"));
                            let _ = tx.send(status);
                        });
                    }
                }
                Input::Button(LICENSES) => {
                    let local = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("OpenSourceNotices.txt")));
                    let portable = std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("NOTICE.txt")));
                    if let Some(file) = [local, portable]
                        .into_iter()
                        .flatten()
                        .find(|p| p.is_file())
                    {
                        let _ = std::process::Command::new("notepad.exe").arg(file).spawn();
                    } else {
                        notice("FlashLink 采用 GNU GPL 第 3 版（GPL-3.0-only）。第三方组件的许可证和源码地址见发行包内的开源声明。");
                    }
                }
                Input::Button(LOG) => {
                    if let Ok(dir) = service::profile_dir(&options) {
                        let log = dir.join("flashlink-sunshine.log");
                        if log.is_file() {
                            let _ = std::process::Command::new("notepad.exe").arg(log).spawn();
                        } else {
                            notice(ui_bridge::NO_LOG);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let _ = commands.send(Action::Stop);
    drop(tray);
    unsafe {
        DestroyWindow(consent);
        DestroyWindow(main);
    }
    if let Some(worker) = worker {
        let _ = worker.join();
    }
    if handoff {
        updater
            .launch()
            .map_err(|e| format!("启动更新程序失败，请重新打开主机。{e}"))?;
    }
    drop(failed_host_reservation);
    Ok(())
}

/// Hosts the tray icon and message pump while the Flutter UI process owns every visible window.
fn bridge_loop(
    main: HWND,
    options: Options,
    state: ui_bridge::State,
    bridge: ui_bridge::Bridge,
    frontend: ui_bridge::Frontend,
    frontend_exe: &Path,
) -> Result<(), String> {
    use ui_bridge::TrayAction;
    let mut tray = desktop_menu::Tray::install(main);
    SHELL_RESTARTED.with(|id| id.set(tray.shell_restarted));
    let mut session = ui_bridge::Session::new(options, state, bridge, frontend);
    if crate::setup::tray_start() && !tray.available {
        session.tray(TrayAction::Open);
    }
    // This taskbar window is only shown if the panel is lost or cannot be reached via the tray.
    let font = Font::new(16, false);
    child(
        main,
        "STATIC",
        "FlashLink 仍在运行。可以重新打开控制面板。",
        0,
        (16, 16, 356, 28),
        &font,
    );
    child(
        main,
        "BUTTON",
        "打开控制面板",
        desktop_menu::OPEN,
        (16, 56, 152, 36),
        &font,
    );
    child(
        main,
        "BUTTON",
        "退出主机",
        desktop_menu::EXIT,
        (182, 56, 128, 36),
        &font,
    );
    let mut launcher_needed = Some(false);
    let mut reopened_consent: Option<String> = None;
    unsafe {
        SetWindowPos(
            main,
            ptr::null_mut(),
            0,
            0,
            400,
            155,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        SetTimer(main, 1, 150, None);
    }
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if session.tick() {
            break;
        }
        if let Some(id) = session.pending_consent_id().map(str::to_owned) {
            if !session.ui_attached() && reopened_consent.as_deref() != Some(id.as_str()) {
                reopened_consent = Some(id);
                let _ = session.open_ui(frontend_exe);
            }
        } else {
            reopened_consent = None;
        }
        let inputs = INPUT.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for input in inputs {
            let action = match input {
                Input::RestoreTray => {
                    tray.restore_icon();
                    launcher_needed = None;
                    continue;
                }
                Input::Close(_) if tray.available => {
                    visible(main, false);
                    continue;
                }
                Input::Button(desktop_menu::OPEN) => TrayAction::Open,
                Input::Button(desktop_menu::DEVICES) => TrayAction::Devices,
                Input::Button(desktop_menu::REPORT) => TrayAction::Report,
                Input::Button(desktop_menu::UPDATE) => TrayAction::Update,
                Input::Button(desktop_menu::EXIT) | Input::Close(_) => TrayAction::Exit,
                _ => continue,
            };
            if action != TrayAction::Exit {
                if let Err(error) = session.open_ui(frontend_exe) {
                    notice(&error);
                    continue;
                }
            }
            session.tray(action);
        }
        let needed = session.needs_launcher(tray.available);
        if launcher_needed != Some(needed) {
            // A host started with STARTF_USESHOWWINDOW/SW_HIDE would ignore its first
            // ShowWindow(SW_SHOW). Reveal the recovery window without stealing focus.
            let visibility = if needed {
                SWP_SHOWWINDOW
            } else {
                SWP_HIDEWINDOW
            };
            unsafe {
                SetWindowPos(
                    main,
                    ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | visibility,
                );
            }
            launcher_needed = Some(needed);
        }
    }
    drop(tray);
    unsafe {
        DestroyWindow(main);
    }
    session.finish()
}

pub(crate) fn export_report(directory: &Path) -> Result<String, String> {
    match export_report_to(directory, None) {
        Ok(path) => Ok(path),
        Err(_) => Err("请检查文稿文件夹写入权限及 PowerShell 的执行状态。".into()),
    }
}

fn export_report_to(directory: &Path, output_dir: Option<&Path>) -> Result<String, String> {
    let script = include_str!("../assets/Export-FlashLinkReport.ps1");
    let output_arg = if output_dir.is_some() {
        " -OutputDir $env:FLASHLINK_REPORT_OUT"
    } else {
        ""
    };
    let command = format!(
        "& {{ {script}\n }} -StateDir $env:FLASHLINK_REPORT_STATE{output_arg} -HostExecutable $env:FLASHLINK_REPORT_EXE"
    );
    let root = std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录")?;
    let mut process = std::process::Command::new(
        PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    );
    process
        .args(["-NoProfile", "-NonInteractive", "-Command", &command])
        // Clear PSModulePath so pwsh 7 modules do not shadow Windows PowerShell 5.1 modules.
        .env_remove("PSModulePath")
        .env("FLASHLINK_REPORT_STATE", directory)
        .env(
            "FLASHLINK_REPORT_EXE",
            std::env::current_exe().map_err(|e| e.to_string())?,
        )
        .creation_flags(0x08000000);
    if let Some(out) = output_dir {
        process.env("FLASHLINK_REPORT_OUT", out);
    }
    let result = process.output().map_err(|e| e.to_string())?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let detail = stderr.trim();
        return Err(format!(
            "PowerShell exited with {}: {detail}",
            result.status
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

pub(crate) fn firewall_setup(engine: &Path, base: u16) -> Result<String, String> {
    let gui = std::env::current_exe().map_err(|e| e.to_string())?;
    // Only the firewall helper elevates. The GUI and engine retain the user's token.
    let literal = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    let installed = crate::setup::installed_root().map(|root| {
        root.join("Engines/Current")
            .join(crate::bundle::ENGINE_MEMBER)
    });
    let script = crate::setup_components::firewall_script(
        &gui,
        installed.as_deref().unwrap_or(engine),
        base,
    );
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let shell =
        crate::privacy_driver::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_System)
            .map_err(|e| e.to_string())?
            .join(r"WindowsPowerShell\v1.0\powershell.exe");
    let launch=format!("try {{ $p=Start-Process -FilePath {} -Verb RunAs -ArgumentList '-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {}' -Wait -PassThru -ErrorAction Stop; exit $p.ExitCode }} catch {{ exit 5 }}",literal(&shell),encoded);
    let result = std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", &launch])
        .creation_flags(0x08000000)
        .status()
        .map_err(|e| e.to_string())?;
    Ok(match result.code() {
        Some(0) => {
            "规则已保存。请确认当前 Wi-Fi 或以太网是可信的专用网络，再在控制端重新扫描局域网。"
        }
        Some(5) => "未获得管理员授权。已保留原防火墙设置。",
        Some(3) => "Windows 存在显式阻止规则，请在 Windows 安全中心核对此应用的专用网络权限。",
        _ => "无法添加规则。请检查 Windows Defender 防火墙或网络管理员策略。",
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn closing_one_app_for_an_update_is_not_a_session_end() {
        assert!(session_is_ending(1, 0));
        assert!(session_is_ending(1, ENDSESSION_LOGOFF as isize));
        // Restart Manager closes a single app while the user stays logged in.
        assert!(!session_is_ending(1, ENDSESSION_CLOSEAPP as isize));
        // A cancelled shutdown never ends the session.
        assert!(!session_is_ending(0, 0));
    }

    #[test]
    fn first_launch_is_acknowledged_once_and_skips_existing_profiles() {
        let root = std::env::temp_dir().join(format!("flashlink-intro-{}", std::process::id()));
        let fresh = root.join("new");
        assert!(confirm_first_launch(&fresh, true, || panic!("blocking update trial")).unwrap());
        assert!(!fresh.exists());
        assert!(!confirm_first_launch(&fresh, false, || Ok(false)).unwrap());
        assert!(
            confirm_first_launch(&fresh, false, || Err(io::Error::other("dialog failed"))).is_err()
        );
        assert!(confirm_first_launch(&fresh, false, || Ok(true)).unwrap());
        assert!(confirm_first_launch(&fresh, false, || panic!("already acknowledged")).unwrap());

        let existing = root.join("existing");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("flashlink-demo.conf"), b"# managed profile\n").unwrap();
        assert!(confirm_first_launch(&existing, false, || panic!("existing profile")).unwrap());
        assert!(!existing.join("first-launch.notice").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exported_report_serializes_display_log_as_plain_strings_without_ps_metadata() {
        let base = std::env::temp_dir().join(format!("flashlink-report-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let state_dir = base.join("state");
        let out_dir = base.join("测试报告");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let line1 = "1795604162 phase=apply strategy=supplied_source_only flags=0x000002a0 status=0 paths=1 modes=1 adapter=0:0x5f4139e9 src=0 tgt=256";
        let line2 = "1795604162 phase=dpi_sync status=unchanged cur_pct=175 target_pct=175";
        let line3 = "1795604162 phase=vdd_wait_path index=0 src_adapter=0:0x00011df5 tgt_adapter=0:0x00011df5 src=0 tgt=83886336 tech=-2147483648 avail=1 active=1 status_flags=0x00000001 adapter_status=0 adapter_bus=pci adapter_id=false target_status=0 target_tag=mtt1337 target_parent=mttvdd identity=true";
        let display_contents = format!("{line1}\nnot a matching line\n{line2}\n{line3}\n");
        let events_contents = "1795604162 private\n1795604176 display_reapplied\n";
        let host_log = "[time]: Info: CLIENT CONNECTED\n[time]: Warning: display topology\n";
        fs::write(state_dir.join("privacy-display.log"), display_contents).unwrap();
        fs::write(state_dir.join("privacy-events.log"), events_contents).unwrap();
        fs::write(state_dir.join("flashlink-sunshine.log"), host_log).unwrap();

        let exported_path = export_report_to(&state_dir, Some(&out_dir)).unwrap();
        assert!(
            Path::new(&exported_path).starts_with(&out_dir),
            "unexpected exported path: {exported_path}"
        );
        let raw = fs::read_to_string(&exported_path).unwrap();
        assert!(raw.len() < 64 * 1024, "report too large: {}", raw.len());
        let escaped_state = state_dir.to_string_lossy().replace('\\', "\\\\");
        assert!(!raw.contains(&escaped_state), "leaked local state path");
        for forbidden in [
            "\"PSProvider\"",
            "\"PSDrive\"",
            "\"PSPath\"",
            "\"PSParentPath\"",
            "\"PSChildName\"",
            "\"ReadCount\"",
        ] {
            assert!(!raw.contains(forbidden), "leaked {forbidden}");
        }

        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let display_log = parsed["privacy_display_log"]
            .as_array()
            .expect("privacy_display_log should be a JSON array");
        let strings: Vec<&str> = display_log
            .iter()
            .map(|entry| entry.as_str().expect("display log must be plain strings"))
            .collect();
        assert_eq!(strings, vec![line1, line2, line3]);

        let events = parsed["privacy_events"]
            .as_array()
            .expect("privacy_events should be a JSON array");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["event"].as_str(), Some("private"));
        assert_eq!(events[1]["event"].as_str(), Some("display_reapplied"));

        // Verify a single matching line also stays a JSON array of plain strings in PowerShell 5.1.
        fs::write(state_dir.join("privacy-display.log"), format!("{line1}\n")).unwrap();
        fs::write(state_dir.join("privacy-events.log"), "1795604162 private\n").unwrap();
        let single_path = export_report_to(&state_dir, Some(&out_dir)).unwrap();
        let single_raw = fs::read_to_string(&single_path).unwrap();
        assert!(!single_raw.contains("\"PSProvider\""));
        let single_parsed: serde_json::Value = serde_json::from_str(&single_raw).unwrap();
        let single_display: Vec<&str> = single_parsed["privacy_display_log"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(single_display, vec![line1]);
        assert_eq!(single_parsed["privacy_events"].as_array().unwrap().len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn button_hierarchy_distinguishes_primary_tinted_secondary_and_sidebar_states() {
        assert_eq!(button_spec(YES), (ButtonKind::Primary, PAPER));
        assert_eq!(button_spec(NO), (ButtonKind::Secondary, PAPER));
        assert_eq!(button_spec(RETRY), (ButtonKind::Primary, WHITE));
        assert_eq!(
            button_spec(desktop_menu::PRIVACY),
            (ButtonKind::Primary, WHITE)
        );
        assert_eq!(button_spec(FIREWALL), (ButtonKind::Tinted, WHITE));
        assert_eq!(
            button_spec(desktop_menu::HOST_MENU),
            (ButtonKind::Secondary, PAPER)
        );
        for id in [
            desktop_menu::DEVICES,
            desktop_menu::REPORT,
            LOG,
            LICENSES,
            desktop_menu::UPDATE,
        ] {
            assert_eq!(button_spec(id), (ButtonKind::Sidebar, RAIL));
        }

        for kind in [
            ButtonKind::Primary,
            ButtonKind::Tinted,
            ButtonKind::Secondary,
            ButtonKind::Sidebar,
        ] {
            let normal = button_colors(kind, false, false, false);
            let hover = button_colors(kind, false, false, true);
            let pressed = button_colors(kind, false, true, false);
            let disabled = button_colors(kind, true, false, false);
            assert_ne!(normal.fill, hover.fill, "{kind:?} hover fill should differ");
            assert_ne!(
                hover.fill, pressed.fill,
                "{kind:?} pressed fill should differ"
            );
            assert_ne!(
                normal.fill, disabled.fill,
                "{kind:?} disabled fill should differ"
            );
            assert_ne!(
                normal.text, disabled.text,
                "{kind:?} disabled text should differ"
            );
        }
    }
}
