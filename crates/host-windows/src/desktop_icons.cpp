// Explorer stores item positions in folder-view coordinates, whose origin
// moves when a monitor to the left of the primary is disconnected.
// Also snapshots visible top-level application window placements so transient
// HPD bounces through a smaller secondary monitor do not leave windows shrunk
// or stranded on the wrong monitor.
#include <windows.h>
#include <shlobj.h>
#include <exdisp.h>
#include <servprov.h>
#include <wrl/client.h>
#include <map>
#include <memory>
#include <vector>

using Microsoft::WRL::ComPtr;

struct SavedWindow {
    HWND hwnd;
    DWORD process;
    DWORD thread;
    RECT rect;
    bool maximized;
    bool on_primary;
};

struct Positions {
    RECT primary;
    RECT work;
    POINT spacing;
    std::map<std::vector<BYTE>, POINT> items;
    std::map<HWND, SavedWindow> windows;
};

// All coordinates are per-monitor-aware screen pixels, not logical pixels.
// Map both edges relative to usable space so a taskbar and a change of scale
// do not distort the proportions of tiled windows. Never round-trip an
// unchanged window through a small virtual desktop on the way back.
extern "C" bool flashlink_project_window(const RECT* from, const RECT* to, RECT* rect) noexcept {
    if (IsRectEmpty(from) || IsRectEmpty(to) || IsRectEmpty(rect)) return false;
    if (EqualRect(from, to)) return true;
    auto x = [&](LONG value) {
        return to->left + MulDiv(value - from->left, to->right - to->left, from->right - from->left);
    };
    auto y = [&](LONG value) {
        return to->top + MulDiv(value - from->top, to->bottom - to->top, from->bottom - from->top);
    };
    *rect = { x(rect->left), y(rect->top), x(rect->right), y(rect->bottom) };
    return !IsRectEmpty(rect);
}

// Explorer's grid follows the icon size and DPI, not the width of the screen.
// Preserve each row and column. Leave overflow to Explorer temporarily instead
// of pinning multiple items to the same last cell on a smaller desktop.
extern "C" bool flashlink_project_icon(const RECT* from, const RECT* to, const POINT* before,
                                       const POINT* after, POINT* point) noexcept {
    if (IsRectEmpty(from) || IsRectEmpty(to)) return false;
    if (before->x > 0 && before->y > 0 && after->x > 0 && after->y > 0) {
        point->x = to->left + MulDiv(point->x - from->left, after->x, before->x);
        point->y = to->top + MulDiv(point->y - from->top, after->y, before->y);
    }
    return PtInRect(to, *point) != FALSE;
}

static bool is_shell_window(HWND hwnd) {
    wchar_t cls[64]{};
    int len = GetClassNameW(hwnd, cls, 64);
    if (len <= 0) return true;
    return wcscmp(cls, L"Progman") == 0 ||
           wcscmp(cls, L"WorkerW") == 0 ||
           wcscmp(cls, L"Shell_TrayWnd") == 0 ||
           wcscmp(cls, L"Shell_SecondaryTrayWnd") == 0 ||
           wcscmp(cls, L"Windows.UI.Core.CoreWindow") == 0;
}

static BOOL CALLBACK capture_window_proc(HWND hwnd, LPARAM lparam) {
    auto* pos = reinterpret_cast<Positions*>(lparam);
    if (!IsWindowVisible(hwnd) || IsIconic(hwnd)) return TRUE;
    LONG_PTR ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if ((ex & WS_EX_TOOLWINDOW) != 0) return TRUE;
    if (GetWindow(hwnd, GW_OWNER) != nullptr) return TRUE;
    if (is_shell_window(hwnd)) return TRUE;
    RECT r{};
    if (!GetWindowRect(hwnd, &r)) return TRUE;
    if (r.right - r.left < 64 || r.bottom - r.top < 64) return TRUE;
    POINT center{ (r.left + r.right) / 2, (r.top + r.bottom) / 2 };
    bool on_primary = PtInRect(&pos->primary, center) != FALSE;
    DWORD process = 0;
    DWORD thread = GetWindowThreadProcessId(hwnd, &process);
    if (thread) {
        pos->windows.emplace(hwnd, SavedWindow{ hwnd, process, thread, r, IsZoomed(hwnd) != FALSE, on_primary });
    }
    return TRUE;
}

static void restore_windows(const Positions& saved, const RECT& work, bool restoring) {
    for (const auto& entry : saved.windows) {
        const auto& w = entry.second;
        DWORD process = 0;
        if (GetWindowThreadProcessId(w.hwnd, &process) != w.thread || process != w.process ||
            !IsWindowVisible(w.hwnd) || IsIconic(w.hwnd)) continue;
        if (!restoring && !w.on_primary) continue;
        RECT target = w.rect;
        if (!restoring && !flashlink_project_window(&saved.work, &work, &target)) continue;
        POINT center{ (target.left + target.right) / 2, (target.top + target.bottom) / 2 };
        if (!MonitorFromPoint(center, MONITOR_DEFAULTTONULL)) continue;
        if (w.maximized) {
            if (IsZoomed(w.hwnd)) {
                RECT cur{};
                if (GetWindowRect(w.hwnd, &cur)) {
                    POINT cur_center{ (cur.left + cur.right) / 2, (cur.top + cur.bottom) / 2 };
                    if (MonitorFromPoint(cur_center, MONITOR_DEFAULTTONULL) ==
                        MonitorFromPoint(center, MONITOR_DEFAULTTONULL)) {
                        continue;
                    }
                }
                ShowWindowAsync(w.hwnd, SW_RESTORE);
            }
        } else {
            RECT cur{};
            if (IsZoomed(w.hwnd) || (GetWindowRect(w.hwnd, &cur) && EqualRect(&cur, &target))) continue;
        }
        SetWindowPos(w.hwnd, nullptr, target.left, target.top,
                     target.right - target.left, target.bottom - target.top,
                     SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        if (w.maximized) ShowWindowAsync(w.hwnd, SW_SHOWMAXIMIZED);
    }
}

struct Desktop {
    ComPtr<IFolderView> folder;
    HWND list = nullptr;
    RECT primary{};
    RECT work{};
    POINT spacing{};

    bool open() {
        ComPtr<IShellWindows> windows;
        if (FAILED(CoCreateInstance(CLSID_ShellWindows, nullptr, CLSCTX_LOCAL_SERVER,
                                    IID_PPV_ARGS(&windows)))) return false;
        VARIANT location{}, empty{};
        location.vt = VT_I4;
        location.lVal = CSIDL_DESKTOP;
        long ignored = 0;
        ComPtr<IDispatch> desktop;
        if (windows->FindWindowSW(&location, &empty, SWC_DESKTOP, &ignored,
                                  SWFO_NEEDDISPATCH, &desktop) != S_OK) return false;
        ComPtr<IServiceProvider> services;
        ComPtr<IShellBrowser> browser;
        ComPtr<IShellView> view;
        HWND host = nullptr;
        if (FAILED(desktop.As(&services)) ||
            FAILED(services->QueryService(SID_STopLevelBrowser, IID_PPV_ARGS(&browser))) ||
            FAILED(browser->QueryActiveShellView(&view)) || FAILED(view.As(&folder)) ||
            FAILED(view->GetWindow(&host))) return false;
        list = FindWindowExW(host, nullptr, L"SysListView32", nullptr);
        MONITORINFO monitor{sizeof(MONITORINFO)};
        if (!list || !GetMonitorInfoW(MonitorFromPoint({0, 0}, MONITOR_DEFAULTTOPRIMARY),
                                      &monitor)) return false;
        primary = monitor.rcMonitor;
        work = monitor.rcWork;
        folder->GetSpacing(&spacing);
        return true;
    }
};

// PIDLs identify items after Explorer reflows the desktop.
extern "C" void* flashlink_snapshot_icons() noexcept {
    try {
        Desktop d;
        if (!d.open()) return nullptr;
        int count = 0;
        if (FAILED(d.folder->ItemCount(SVGIO_ALLVIEW, &count))) return nullptr;
        std::unique_ptr<Positions> result(new Positions);
        result->primary = d.primary;
        result->work = d.work;
        result->spacing = d.spacing;
        for (int i = 0; i < count; ++i) {
            PITEMID_CHILD item = nullptr;
            POINT point{};
            if (FAILED(d.folder->Item(i, &item)) || !item) return nullptr;
            std::unique_ptr<ITEMIDLIST, decltype(&CoTaskMemFree)> cleanup(item, CoTaskMemFree);
            if (FAILED(d.folder->GetItemPosition(item, &point)) ||
                !ClientToScreen(d.list, &point)) return nullptr;
            auto bytes = reinterpret_cast<const BYTE*>(item);
            result->items.emplace(std::vector<BYTE>(bytes, bytes + ILGetSize(item)), point);
        }
        EnumWindows(capture_window_proc, reinterpret_cast<LPARAM>(result.get()));
        return result.release();
    } catch (...) { return nullptr; }
}

// Keep the pre-enable snapshot immutable. Windows can reflow the desktop
// seconds after a display switch, even when the last CCD query was stable.

extern "C" void flashlink_position_icons(const void* snapshot, bool restoring,
                                         UINT expected_width, UINT expected_height) noexcept {
    try {
        if (!snapshot) return;
        const auto& saved = *static_cast<const Positions*>(snapshot);
        Desktop d;
        // An old request can still be on the Explorer worker during another
        // transition. Never apply a private projection to an intermediate mode.
        if (!d.open()) return;
        if (!restoring && (GetSystemMetrics(SM_CMONITORS) != 1 ||
            static_cast<UINT>(d.primary.right - d.primary.left) != expected_width ||
            static_cast<UINT>(d.primary.bottom - d.primary.top) != expected_height)) return;
        if (!restoring || EqualRect(&saved.primary, &d.primary)) {
            restore_windows(saved, d.work, restoring);
            if (d.folder->GetAutoArrange() == S_FALSE) {
                std::vector<PCUITEMID_CHILD> items;
                std::vector<POINT> positions;
                for (const auto& entry : saved.items) {
                    auto item = reinterpret_cast<PCUITEMID_CHILD>(entry.first.data());
                    POINT target = entry.second, current{};
                    if (!restoring && (!PtInRect(&saved.primary, target) ||
                        !flashlink_project_icon(&saved.work, &d.work, &saved.spacing, &d.spacing, &target))) continue;
                    if (!MonitorFromPoint(target, MONITOR_DEFAULTTONULL) || !ScreenToClient(d.list, &target) ||
                        FAILED(d.folder->GetItemPosition(item, &current)) ||
                        (current.x == target.x && current.y == target.y)) continue;
                    items.push_back(item);
                    positions.push_back(target);
                }
                if (!items.empty()) {
                    d.folder->SelectAndPositionItems(static_cast<UINT>(items.size()), items.data(),
                                                     positions.data(), SVSI_POSITIONITEM | SVSI_NOTAKEFOCUS);
                }
            }
        }
    } catch (...) {}
}

extern "C" void flashlink_free_icons(void* snapshot) noexcept {
    delete static_cast<Positions*>(snapshot);
}

// Read-only diagnostics for the interactive hardware tests. Never export
// PIDLs, window handles, titles or coordinates.
struct LayoutReport {
    UINT icons_expected, icons, icons_moved, max_icon_delta;
    UINT windows_expected, windows, windows_moved, max_window_delta, maximized_changed;
    UINT maximized_delta, fixed_frame_delta, normal_frame_delta, origin_delta;
};

extern "C" bool flashlink_compare_layout(const void* snapshot, const void* current, bool restoring,
                                         LayoutReport* report) noexcept {
    if (!snapshot || !current) return false;
    const auto& saved = *static_cast<const Positions*>(snapshot);
    const auto& now = *static_cast<const Positions*>(current);
    *report = {};
    for (const auto& entry : saved.items) {
        POINT target = entry.second;
        if (!restoring && (!PtInRect(&saved.primary, target) ||
            !flashlink_project_icon(&saved.work, &now.work, &saved.spacing, &now.spacing, &target))) continue;
        report->icons_expected++;
        auto it = now.items.find(entry.first);
        if (it == now.items.end()) continue;
        report->icons++;
        const auto& p = it->second;
        UINT dx = labs(p.x - target.x), dy = labs(p.y - target.y);
        if (dx || dy) report->icons_moved++;
        if (dx > report->max_icon_delta) report->max_icon_delta = dx;
        if (dy > report->max_icon_delta) report->max_icon_delta = dy;
    }
    for (const auto& entry : saved.windows) {
        const auto& w = entry.second;
        RECT target = w.rect;
        if (!restoring && (!w.on_primary || !flashlink_project_window(&saved.work, &now.work, &target))) continue;
        report->windows_expected++;
        auto it = now.windows.find(w.hwnd);
        if (it == now.windows.end() || it->second.process != w.process || it->second.thread != w.thread) continue;
        report->windows++;
        const auto& r = it->second.rect;
        if (w.maximized != it->second.maximized) report->maximized_changed++;
        if (!EqualRect(&r, &target)) report->windows_moved++;
        for (LONG delta : {r.left - target.left, r.top - target.top, r.right - target.right, r.bottom - target.bottom}) {
            UINT distance = labs(delta);
            if (distance > report->max_window_delta) report->max_window_delta = distance;
            auto& kind = w.maximized ? report->maximized_delta :
                (GetWindowLongPtrW(w.hwnd, GWL_STYLE) & WS_THICKFRAME) ?
                    report->normal_frame_delta : report->fixed_frame_delta;
            if (distance > kind) kind = distance;
        }
        for (LONG delta : {r.left - target.left, r.top - target.top}) {
            UINT distance = labs(delta);
            if (distance > report->origin_delta) report->origin_delta = distance;
        }
    }
    return true;
}
