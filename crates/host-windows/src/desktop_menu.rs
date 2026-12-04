use super::wide;
use crate::management::PairedDevice;
use std::{cell::RefCell, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::*, WindowsAndMessaging::*},
};

const APP_ICON_RESOURCE_ID: usize = 1;
const TRAY_ICON_RESOURCE_ID: usize = 2;

pub const TRAY_MESSAGE: u32 = WM_APP + 41;
pub const OPEN: usize = 2101;
pub const DEVICES: usize = 2102;
pub const EXIT: usize = 2103;
pub const REPORT: usize = 2104;
pub const PRIVACY: usize = 2105;
pub const RESTORE: usize = 2107;
pub const UPDATE: usize = 2108;
pub const HOST_MENU: usize = 2109;

struct PrivacyMenuItem {
    label: String,
    enabled: bool,
}

thread_local! {
    static PRIVACY_ITEM: RefCell<PrivacyMenuItem> = RefCell::new(PrivacyMenuItem {
        label: "防窥模式".to_owned(),
        enabled: false,
    });
}

fn add(menu: HMENU, id: usize, title: &str) {
    unsafe { AppendMenuW(menu, MF_STRING, id, wide(title).as_ptr()) };
}

fn add_item(menu: HMENU, id: usize, title: &str, enabled: bool) {
    let flags = MF_STRING | if enabled { MF_ENABLED } else { MF_GRAYED };
    unsafe { AppendMenuW(menu, flags, id, wide(title).as_ptr()) };
}

fn add_separator(menu: HMENU) {
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
}

pub fn set_privacy(_window: HWND, label: &str, enabled: bool) {
    PRIVACY_ITEM.with(|item| {
        let mut item = item.borrow_mut();
        item.label.clear();
        item.label.push_str(label);
        item.enabled = enabled;
    });
}

pub fn host_menu_action(window: HWND, anchor: HWND) -> usize {
    let menu = unsafe { CreatePopupMenu() };
    PRIVACY_ITEM.with(|item| {
        let item = item.borrow();
        add_item(menu, PRIVACY, &item.label, item.enabled);
    });
    add_separator(menu);
    add(menu, RESTORE, "本机恢复显示(&R)…");
    add(menu, DEVICES, "管理已授权设备(&D)…");
    add(menu, REPORT, "导出测试报告(&E)…");
    add(menu, UPDATE, "检查更新(&U)…");
    add_separator(menu);
    add(menu, EXIT, "退出主机(&X)");

    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(anchor, &mut rect);
        SetForegroundWindow(window);
        let selected = TrackPopupMenuEx(
            menu,
            TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTBUTTON,
            rect.right,
            rect.bottom + 4,
            window,
            ptr::null(),
        );
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        selected as usize
    }
}

pub struct Tray {
    data: NOTIFYICONDATAW,
    pub available: bool,
    pub shell_restarted: u32,
}

pub fn load_app_icon() -> HICON {
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let icon = LoadImageW(
            module,
            APP_ICON_RESOURCE_ID as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_DEFAULTCOLOR | LR_SHARED,
        ) as HICON;
        if !icon.is_null() {
            icon
        } else {
            LoadIconW(ptr::null_mut(), IDI_APPLICATION)
        }
    }
}

fn load_tray_icon() -> HICON {
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let width = GetSystemMetrics(SM_CXSMICON);
        let height = GetSystemMetrics(SM_CYSMICON);
        for id in [TRAY_ICON_RESOURCE_ID, APP_ICON_RESOURCE_ID] {
            let icon = LoadImageW(
                module,
                id as *const u16,
                IMAGE_ICON,
                width,
                height,
                LR_DEFAULTCOLOR | LR_SHARED,
            ) as HICON;
            if !icon.is_null() {
                return icon;
            }
        }
        LoadIconW(ptr::null_mut(), IDI_APPLICATION)
    }
}

impl Tray {
    pub fn install(window: HWND) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: load_tray_icon(),
            ..Default::default()
        };
        let tip = wide("FlashLink · 局域网主机");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        Self {
            available: unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 },
            shell_restarted: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
            data,
        }
    }

    pub fn restore_icon(&mut self) {
        self.available = unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) != 0 };
        if !self.available {
            show(self.data.hWnd);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data) };
    }
}

pub fn show(window: HWND) {
    unsafe {
        ShowWindow(window, SW_RESTORE);
        SetForegroundWindow(window);
    }
}

fn popup(window: HWND, menu: HMENU) -> usize {
    unsafe {
        let mut position = POINT::default();
        GetCursorPos(&mut position);
        SetForegroundWindow(window);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            position.x,
            position.y,
            0,
            window,
            ptr::null(),
        );
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        selected as usize
    }
}

pub fn tray_action(window: HWND) -> usize {
    let menu = unsafe { CreatePopupMenu() };
    add(menu, OPEN, "打开 FlashLink");
    add(menu, DEVICES, "管理已授权设备…");
    add(menu, REPORT, "导出测试报告…");
    add(menu, UPDATE, "检查更新…");
    add(menu, EXIT, "退出主机");
    popup(window, menu)
}

pub fn select_device(window: HWND, devices: &[PairedDevice]) -> Option<String> {
    let menu = unsafe { CreatePopupMenu() };
    for (index, device) in devices.iter().enumerate() {
        let name: String = device
            .name
            .chars()
            .filter(|ch| !ch.is_control())
            .take(64)
            .collect();
        let status = if device.enabled { "" } else { " · 已禁用" };
        let label = format!("{}  ·  {}{status}", name.replace('&', "&&"), device.uuid);
        add(menu, index + 1, &label);
    }
    let device = devices.get(popup(window, menu).checked_sub(1)?)?;
    let question = format!(
        "移除设备「{}」？这会结束它当前的连接，下次需要在电脑上重新授权。\r\n\r\n设备 ID：{}",
        device.name, device.uuid
    );
    let answer = unsafe {
        MessageBoxW(
            window,
            wide(&question).as_ptr(),
            wide("移除已授权设备").as_ptr(),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        )
    };
    (answer == IDYES).then(|| device.uuid.clone())
}
