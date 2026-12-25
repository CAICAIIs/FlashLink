// SPDX-License-Identifier: GPL-3.0-only
#include "audio_wasapi.hpp"
#include "connection_events.hpp"
#include "direct_health.hpp"
#include "overlay_d2d.hpp"
#include "remote_keyboard.hpp"
#include "video_d3d11.hpp"

#include <Limelight.h>
#include <windows.h>
#include <windowsx.h>
#include <imm.h>
#include <combaseapi.h>

#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <iostream>
#include <memory>
#include <mutex>
#include <set>
#include <string>
#include <thread>
#include <vector>

namespace {

constexpr UINT WM_APP_STREAM_ENDED = WM_APP + 1;
constexpr UINT WM_APP_FIRST_FRAME = WM_APP + 2;
constexpr UINT WM_APP_PLAYER_STOPPED = WM_APP + 3;
constexpr UINT WM_APP_FOCUS_WINDOW = WM_APP + 4;
constexpr UINT WM_APP_APPLY_THEME = WM_APP + 5;
constexpr UINT WM_APP_KEYBOARD_ERROR = WM_APP + 6;
constexpr UINT_PTR TIMER_OVERLAY_TICK = 1;

struct LaunchConfig {
    std::string address;
    std::string rtsp_url;
    int port_offset = 0;
    std::string app_version = "7.1.431.-1";
    std::string gfe_version = "3.23.0.74";
    int server_codec_mode_support = 0x03;
    int width = 1920;
    int height = 1080;
    int fps = 60;
    int bitrate_kbps = 20000;
    std::string aes_key_hex;
    uint32_t aes_iv_u32 = 0;
    std::string host_name = "Windows";
    std::string route_label = "直连";
    bool capture_system_keys = true;
    std::string accent = "pink";
    bool dark = true;
    bool start_fullscreen = false;
    bool show_stats_hud = false;
    bool watch_direct = false;
    std::string scale_mode = "fit";
};

std::mutex g_stdout_mutex;
void emit_event(const char* event, const std::string& message = {}) {
    std::lock_guard<std::mutex> lock(g_stdout_mutex);
    std::string escaped;
    escaped.reserve(message.size());
    for (char c : message) {
        if (c == '\\' || c == '"') {
            escaped.push_back('\\');
            escaped.push_back(c);
        } else if (c == '\n') {
            escaped += "\\n";
        } else if (c == '\r') {
            escaped += "\\r";
        } else {
            escaped.push_back(c);
        }
    }
    if (escaped.empty()) {
        std::printf("{\"event\":\"%s\"}\n", event);
    } else {
        std::printf("{\"event\":\"%s\",\"message\":\"%s\"}\n", event, escaped.c_str());
    }
    std::fflush(stdout);
}

// Minimal flat-object JSON extractors for the single stdin launch line.
bool extract_json_string(const std::string& json, const char* key, std::string& out) {
    const std::string needle = std::string("\"") + key + "\"";
    auto pos = json.find(needle);
    if (pos == std::string::npos) return false;
    pos = json.find(':', pos + needle.size());
    if (pos == std::string::npos) return false;
    pos = json.find('"', pos + 1);
    if (pos == std::string::npos) return false;
    ++pos;
    std::string result;
    while (pos < json.size()) {
        char c = json[pos++];
        if (c == '"') {
            out = std::move(result);
            return true;
        }
        if (c == '\\' && pos < json.size()) {
            char next = json[pos++];
            switch (next) {
                case 'n': result.push_back('\n'); break;
                case 'r': result.push_back('\r'); break;
                case 't': result.push_back('\t'); break;
                default: result.push_back(next); break;
            }
        } else {
            result.push_back(c);
        }
    }
    return false;
}

bool extract_json_i64(const std::string& json, const char* key, int64_t& out) {
    const std::string needle = std::string("\"") + key + "\"";
    auto pos = json.find(needle);
    if (pos == std::string::npos) return false;
    pos = json.find(':', pos + needle.size());
    if (pos == std::string::npos) return false;
    ++pos;
    while (pos < json.size() && (json[pos] == ' ' || json[pos] == '\t')) ++pos;
    char* end = nullptr;
    long long val = std::strtoll(json.c_str() + pos, &end, 10);
    if (end == json.c_str() + pos) return false;
    out = static_cast<int64_t>(val);
    return true;
}

bool extract_json_bool(const std::string& json, const char* key, bool& out) {
    const std::string needle = std::string("\"") + key + "\"";
    auto pos = json.find(needle);
    if (pos == std::string::npos) return false;
    pos = json.find(':', pos + needle.size());
    if (pos == std::string::npos) return false;
    ++pos;
    while (pos < json.size() && (json[pos] == ' ' || json[pos] == '\t')) ++pos;
    if (json.compare(pos, 4, "true") == 0) {
        out = true;
        return true;
    }
    if (json.compare(pos, 5, "false") == 0) {
        out = false;
        return true;
    }
    return false;
}

bool decode_hex16(const std::string& hex, char out[16]) {
    if (hex.size() != 32) return false;
    auto nibble = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    for (int i = 0; i < 16; ++i) {
        int hi = nibble(hex[i * 2]);
        int lo = nibble(hex[i * 2 + 1]);
        if (hi < 0 || lo < 0) return false;
        out[i] = static_cast<char>((hi << 4) | lo);
    }
    return true;
}

std::string rewrite_rtsp_port(const std::string& url, int port_offset) {
    if (port_offset == 0) return url;
    auto scheme = url.find("://");
    if (scheme == std::string::npos) return url;
    auto host_start = scheme + 3;
    auto path_start = url.find('/', host_start);
    auto authority_end = (path_start == std::string::npos) ? url.size() : path_start;
    auto colon = url.rfind(':', authority_end - 1);
    if (colon == std::string::npos || colon <= host_start) return url;
    int port = std::atoi(url.substr(colon + 1, authority_end - colon - 1).c_str());
    if (port <= 0) return url;
    int shifted = port + port_offset;
    if (shifted < 1024 || shifted > 65535) return url;
    return url.substr(0, colon + 1) + std::to_string(shifted) +
           (path_start == std::string::npos ? std::string() : url.substr(path_start));
}

std::wstring utf8_to_wide(const std::string& s) {
    if (s.empty()) return L"";
    int n = MultiByteToWideChar(CP_UTF8, 0, s.c_str(), static_cast<int>(s.size()), nullptr, 0);
    if (n <= 0) return L"";
    std::wstring w(static_cast<size_t>(n), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.c_str(), static_cast<int>(s.size()), &w[0], n);
    return w;
}

struct PlayerApp {
    LaunchConfig cfg;
    HWND hwnd = nullptr;
    HANDLE close_event = nullptr;
    D3D11VideoRenderer video;
    WasapiAudioRenderer audio;
    PlayerConnection::DirectHealth health;
    PlayerOverlay overlay;
    std::atomic<bool> streaming{false};
    std::atomic<bool> closing{false};
    std::shared_ptr<std::atomic<bool>> alive = std::make_shared<std::atomic<bool>>(true);
    bool fullscreen = false;
    RemoteKeyboard keyboard{[](short code, bool down, unsigned char mods) {
        static_assert(RemoteKeyboard::Shift == MODIFIER_SHIFT && RemoteKeyboard::Ctrl == MODIFIER_CTRL &&
                      RemoteKeyboard::Alt == MODIFIER_ALT && RemoteKeyboard::Meta == MODIFIER_META);
        return LiSendKeyboardEvent2(code, down ? KEY_ACTION_DOWN : KEY_ACTION_UP, mods, 0) == 0;
    }};
    bool local_ime = false;
    std::set<int> pressed_buttons;
    bool relative_mouse = false;
    bool capture_system_keys = true;
    bool show_stats_hud = false;
    bool tracking_mouse_leave = false;
    std::mutex pending_theme_mutex;
    std::string pending_accent = "pink";
    bool pending_dark = true;
    WINDOWPLACEMENT saved_placement{sizeof(WINDOWPLACEMENT)};
    std::vector<uint8_t> decode_buf;
};

PlayerApp* g_app = nullptr;

// ---- Moonlight video callbacks ----
int dr_setup(int video_format, int width, int height, int redraw_rate, void*, int) {
    if (!g_app) return -1;
    bool ok = g_app->video.initialize(
        g_app->hwnd, video_format, width, height, redraw_rate,
        [] {
            emit_event("first_frame");
            if (g_app && g_app->hwnd) {
                PostMessageW(g_app->hwnd, WM_APP_FIRST_FRAME, 0, 0);
            }
        },
        [](const std::string& reason) {
            if (g_app) {
                g_app->streaming.store(false, std::memory_order_release);
            }
            emit_event("error", reason);
            LiInterruptConnection();
            if (g_app && g_app->hwnd) {
                PostMessageW(g_app->hwnd, WM_APP_STREAM_ENDED, 0, 0);
            }
        });
    return ok ? 0 : -1;
}

void dr_start() {}
void dr_stop() {}
void dr_cleanup() {
    if (g_app) {
        g_app->video.shutdown();
    }
}

int dr_submit_decode_unit(PDECODE_UNIT du) {
    if (!g_app || !du || du->fullLength <= 0) return DR_OK;
    using Clock = std::chrono::steady_clock;
    const bool watch = g_app->cfg.watch_direct;
    const auto start = watch ? Clock::now() : Clock::time_point{};
    if (g_app->decode_buf.size() < static_cast<size_t>(du->fullLength)) {
        g_app->decode_buf.resize(static_cast<size_t>(du->fullLength));
    }
    size_t offset = 0;
    for (PLENTRY entry = du->bufferList; entry != nullptr; entry = entry->next) {
        std::memcpy(g_app->decode_buf.data() + offset, entry->data, static_cast<size_t>(entry->length));
        offset += static_cast<size_t>(entry->length);
    }
    const int64_t pts_hns = static_cast<int64_t>(du->presentationTimeMs) * 10000LL;
    const int result = g_app->video.submit_frame(g_app->decode_buf.data(), offset, pts_hns,
                                                 du->frameType == FRAME_TYPE_IDR);
    if (watch) {
        const auto cost = std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - start);
        g_app->health.frame(static_cast<uint32_t>(du->frameNumber), result == DR_OK, cost.count());
    }
    return result;
}

// ---- Moonlight audio callbacks ----
int ar_init(int, const POPUS_MULTISTREAM_CONFIGURATION opus_config, void*, int) {
    if (!g_app) return -1;
    return g_app->audio.initialize(opus_config) ? 0 : -1;
}

void ar_start() {
    if (g_app) g_app->audio.start();
}

void ar_stop() {
    if (g_app) g_app->audio.stop();
}

void ar_cleanup() {
    if (g_app) g_app->audio.cleanup();
}

void ar_decode_and_play(char* data, int length) {
    if (g_app) g_app->audio.decode_and_play(data, length);
}

// ---- Moonlight connection listener callbacks ----
void cl_stage_starting(int stage) {
    if (g_app && g_app->closing.load()) LiInterruptConnection();
    emit_event(PlayerConnection::is_network_stage(stage) ? "network_stage" : "stage",
               std::string("正在建立串流通道：") + LiGetStageName(stage));
}

void cl_stage_complete(int) {}

void cl_stage_failed(int stage, int error_code) {
    emit_event(PlayerConnection::stage_transport_failure(stage, error_code) ? "network_error" : "error",
               std::string("串流阶段 ") + LiGetStageName(stage) + " 失败（错误码 " + std::to_string(error_code) + "）。");
}

void cl_connection_started() {
    if (g_app) g_app->streaming.store(true, std::memory_order_release);
    emit_event("connected");
}

void cl_connection_status(int status) {
    if (g_app) g_app->health.network(status == CONN_STATUS_POOR);
}

void cl_connection_terminated(int error_code) {
    if (g_app) g_app->streaming.store(false, std::memory_order_release);
    const auto event = PlayerConnection::termination(error_code, LiWasControlStreamLost());
    emit_event(event.name, event.message);
    if (g_app && g_app->hwnd) {
        PostMessageW(g_app->hwnd, WM_APP_STREAM_ENDED, 0, 0);
    }
}

void cl_log_message(const char*, ...) {}
void cl_set_hdr_mode(bool) {}

// ---- Window & input helpers ----
bool keyboard_focused(const PlayerApp* app) {
    return app && !app->closing.load() && RemoteKeyboard::focused(app->hwnd);
}

bool keyboard_ready(const PlayerApp* app) {
    return keyboard_focused(app) && app->streaming.load(std::memory_order_acquire);
}

void keyboard_error(PlayerApp* app) {
    // Keep typed characters and key codes out of diagnostics.
    app->overlay.show_toast("键盘输入未发送，请检查连接后重试。");
    app->video.redraw_overlay();
}

void send_text(PlayerApp* app, const std::string& text) {
    if (!text.empty() && LiSendUtf8TextEvent(text.data(), static_cast<unsigned>(text.size())) != 0) {
        keyboard_error(app);
    }
}

void commit_ime_text(PlayerApp* app) {
    HIMC context = ImmGetContext(app->hwnd);
    if (!context) return;
    const LONG bytes = ImmGetCompositionStringW(context, GCS_RESULTSTR, nullptr, 0);
    std::wstring text;
    if (bytes > 0 && bytes <= 65536 && bytes % sizeof(wchar_t) == 0) {
        text.resize(bytes / sizeof(wchar_t));
        if (ImmGetCompositionStringW(context, GCS_RESULTSTR, text.data(), bytes) != bytes) {
            text.clear();
        }
    }
    ImmReleaseContext(app->hwnd, context);
    if (keyboard_ready(app)) send_text(app, RemoteKeyboard::utf8(text));
}

float window_dpi_scale(HWND hwnd) {
    if (!hwnd) return 1.0f;
    const UINT dpi = GetDpiForWindow(hwnd);
    return dpi > 0 ? static_cast<float>(dpi) / 96.0f : 1.0f;
}

ScaleMode parse_scale_mode(const std::string& value) {
    if (value == "fill") return ScaleMode::Fill;
    if (value == "original") return ScaleMode::Original;
    return ScaleMode::Fit;
}

uint64_t sync_overlay_state(PlayerApp* app) {
    if (!app) return 0;
    OverlayStateSnapshot snap{};
    snap.host_name = app->cfg.host_name;
    snap.route_label = app->cfg.route_label;
    snap.fullscreen = app->fullscreen;
    snap.relative_mouse = app->relative_mouse;
    snap.capture_system_keys = app->capture_system_keys;
    snap.local_ime = app->local_ime;
    snap.scale_mode = app->video.scale_mode();
    snap.audio_muted = app->audio.muted();
    snap.audio_volume = app->audio.volume();
    snap.show_stats_hud = app->show_stats_hud;

    uint32_t rtt = 0;
    uint32_t rtt_var = 0;
    if (app->streaming.load(std::memory_order_acquire) && LiGetEstimatedRttInfo(&rtt, &rtt_var)) {
        snap.rtt_ms = static_cast<int>(rtt);
    } else {
        snap.rtt_ms = -1;
    }

    const VideoStats vs = app->video.stats();
    snap.rendered_fps = vs.rendered_fps;
    snap.bitrate_kbps = vs.bitrate_kbps;
    snap.stream_width = vs.stream_width;
    snap.stream_height = vs.stream_height;
    snap.hw_decoder = vs.hw_decoder;
    snap.codec_name = vs.codec_name;
    app->overlay.update_state(snap);
    return vs.presented_frames;
}

void update_window_title(PlayerApp* app) {
    if (!app || !app->hwnd) return;
    std::string title = "FlashLink · " + app->cfg.host_name + "（" + app->cfg.route_label + "）";
    if (app->relative_mouse) {
        title += " · 游戏相对鼠标 [Ctrl+Alt+Shift+Z 释放]";
    }
    SetWindowTextW(app->hwnd, utf8_to_wide(title).c_str());
}

void set_system_keys(PlayerApp* app, bool enabled) {
    app->keyboard.reset(app->streaming.load());
    app->capture_system_keys = enabled;
    app->overlay.show_toast(enabled ? "已开启系统快捷键透传" : "已关闭系统快捷键透传");
    sync_overlay_state(app);
    app->video.redraw_overlay();
}

void set_local_ime(PlayerApp* app, bool enabled) {
    // Change only this window's association, never the user's system layout.
    app->keyboard.reset(app->streaming.load());
    if (ImmAssociateContextEx(app->hwnd, nullptr, enabled ? IACE_DEFAULT : 0)) {
        app->local_ime = enabled;
        app->overlay.show_toast(enabled ? "已启用本机输入法，选字后发送文字" : "已切换到被控电脑的输入法");
    } else {
        app->overlay.show_toast("无法切换输入法，请检查本机语言设置。");
    }
    sync_overlay_state(app);
    app->video.redraw_overlay();
}

void send_shortcut_combo(PlayerApp* app, ShortcutCombo combo) {
    if (!keyboard_ready(app)) return;
    auto chord = [&](std::initializer_list<UINT> vks, const char* label) {
        if (!app->keyboard.chord(vks)) {
            keyboard_error(app);
            return;
        }
        app->overlay.show_toast(std::string("已发送 ") + label);
        app->video.redraw_overlay();
    };
    switch (combo) {
        case ShortcutCombo::Run:
            chord({VK_LWIN, 'R'}, "Win+R（运行）");
            break;
        case ShortcutCombo::TaskManager:
            chord({VK_LCONTROL, VK_LSHIFT, VK_ESCAPE}, "Ctrl+Shift+Esc（任务管理器）");
            break;
        case ShortcutCombo::LockScreen:
            chord({VK_LWIN, 'L'}, "Win+L（锁定电脑）");
            break;
        case ShortcutCombo::ShowDesktop:
            chord({VK_LWIN, 'D'}, "Win+D（显示桌面）");
            break;
        case ShortcutCombo::AltTab:
            chord({VK_LMENU, VK_TAB}, "Alt+Tab");
            break;
        case ShortcutCombo::Screenshot:
            chord({VK_LWIN, VK_LSHIFT, 'S'}, "Win+Shift+S（远程截图）");
            break;
    }
}

void set_relative_mouse(PlayerApp* app, bool enable) {
    if (!app || !app->hwnd || app->relative_mouse == enable) return;
    app->relative_mouse = enable;
    if (enable) {
        RECT rc{};
        GetClientRect(app->hwnd, &rc);
        MapWindowPoints(app->hwnd, nullptr, reinterpret_cast<POINT*>(&rc), 2);
        ClipCursor(&rc);
        while (ShowCursor(FALSE) >= 0) {}
        app->overlay.show_toast("已切换至游戏相对鼠标 · 按 Ctrl+Alt+Shift+Z 释放", 2600);
    } else {
        ClipCursor(nullptr);
        while (ShowCursor(TRUE) < 0) {}
        app->overlay.show_toast("已恢复办公绝对鼠标", 1800);
    }
    update_window_title(app);
    sync_overlay_state(app);
    app->video.redraw_overlay();
}

void toggle_fullscreen(PlayerApp* app) {
    if (!app || !app->hwnd) return;
    DWORD style = static_cast<DWORD>(GetWindowLongPtrW(app->hwnd, GWL_STYLE));
    if (!app->fullscreen) {
        MONITORINFO mi{sizeof(mi)};
        if (GetWindowPlacement(app->hwnd, &app->saved_placement) &&
            GetMonitorInfoW(MonitorFromWindow(app->hwnd, MONITOR_DEFAULTTOPRIMARY), &mi)) {
            SetWindowLongPtrW(app->hwnd, GWL_STYLE, style & ~WS_OVERLAPPEDWINDOW);
            SetWindowPos(app->hwnd, HWND_TOP,
                         mi.rcMonitor.left, mi.rcMonitor.top,
                         mi.rcMonitor.right - mi.rcMonitor.left,
                         mi.rcMonitor.bottom - mi.rcMonitor.top,
                         SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            app->fullscreen = true;
            app->overlay.show_toast("已进入无边框全屏 · 移至顶部边缘展开控制栏", 2400);
        }
    } else {
        SetWindowLongPtrW(app->hwnd, GWL_STYLE, style | WS_OVERLAPPEDWINDOW);
        SetWindowPlacement(app->hwnd, &app->saved_placement);
        SetWindowPos(app->hwnd, nullptr, 0, 0, 0, 0,
                     SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
        app->fullscreen = false;
        app->overlay.show_toast("已退出全屏", 1500);
    }
    if (app->relative_mouse) {
        RECT rc{};
        GetClientRect(app->hwnd, &rc);
        MapWindowPoints(app->hwnd, nullptr, reinterpret_cast<POINT*>(&rc), 2);
        ClipCursor(&rc);
    }
    sync_overlay_state(app);
    app->video.redraw_overlay();
}

void release_mouse_buttons(PlayerApp* app) {
    const bool streaming = app->streaming.load(std::memory_order_acquire);
    for (int button : app->pressed_buttons) {
        if (streaming) {
            LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, button);
        }
    }
    app->pressed_buttons.clear();
}

void release_input(PlayerApp* app) {
    app->keyboard.reset(app->streaming.load(std::memory_order_acquire));
    release_mouse_buttons(app);
    if (GetCapture() == app->hwnd) ReleaseCapture();
}

LRESULT CALLBACK low_level_keyboard_proc(int nCode, WPARAM wParam, LPARAM lParam) {
    if (nCode != HC_ACTION || !keyboard_ready(g_app) || !g_app->capture_system_keys) {
        return CallNextHookEx(nullptr, nCode, wParam, lParam);
    }

    const auto* kbd = reinterpret_cast<const KBDLLHOOKSTRUCT*>(lParam);
    if (!kbd || (kbd->flags & LLKHF_INJECTED) != 0) {
        return CallNextHookEx(nullptr, nCode, wParam, lParam);
    }

    const bool down = (wParam == WM_KEYDOWN || wParam == WM_SYSKEYDOWN);
    const bool up = (wParam == WM_KEYUP || wParam == WM_SYSKEYUP);
    if (!down && !up) {
        return CallNextHookEx(nullptr, nCode, wParam, lParam);
    }

    const DWORD vk = kbd->vkCode;
    const bool ctrl = (GetAsyncKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool alt = ((kbd->flags & LLKHF_ALTDOWN) != 0) ||
                     ((GetAsyncKeyState(VK_MENU) & 0x8000) != 0);
    const bool system = RemoteKeyboard::system_key(vk, ctrl, alt);
    if ((down && system) || (up && g_app->keyboard.hooked(vk))) {
        // The low-level callback may run before the modifier's WM_KEYDOWN.
        const unsigned char extra = (ctrl ? MODIFIER_CTRL : 0) | (alt ? MODIFIER_ALT : 0);
        if (!g_app->keyboard.key(vk, down, true, down ? extra : 0)) {
            PostMessageW(g_app->hwnd, WM_APP_KEYBOARD_ERROR, 0, 0);
        }
        return 1;
    }
    return CallNextHookEx(nullptr, nCode, wParam, lParam);
}

LRESULT CALLBACK window_proc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam) {
    PlayerApp* app = g_app;
    switch (msg) {
        case WM_SIZE:
            if (app && wparam == SIZE_MINIMIZED) release_input(app);
            if (app && wparam != SIZE_MINIMIZED) {
                app->video.resize(LOWORD(lparam), HIWORD(lparam));
                if (app->relative_mouse) {
                    RECT rc{};
                    GetClientRect(hwnd, &rc);
                    MapWindowPoints(hwnd, nullptr, reinterpret_cast<POINT*>(&rc), 2);
                    ClipCursor(&rc);
                }
                sync_overlay_state(app);
                app->video.redraw_overlay();
            }
            return 0;
        case WM_TIMER:
            if (app && wparam == TIMER_OVERLAY_TICK && !app->closing.load(std::memory_order_acquire)) {
                if (app->streaming.load()) app->keyboard.retry_releases();
                const auto presented = sync_overlay_state(app);
                if (app->cfg.watch_direct &&
                    app->health.tick(GetTickCount64(), presented, app->cfg.fps, keyboard_ready(app))) {
                    // Shut down normally so held input is released before the
                    // parent opens a replacement room. No Sunshine /cancel.
                    emit_event("direct_degraded");
                    SendMessageW(hwnd, WM_APP_STREAM_ENDED, 0, 0);
                    return 0;
                }
                if (app->overlay.tick()) {
                    app->video.redraw_overlay();
                }
            }
            return 0;
        case WM_APP_FIRST_FRAME:
            if (app) {
                if (app->cfg.watch_direct) app->health.first_frame(GetTickCount64());
                if (app->cfg.start_fullscreen && !app->fullscreen) {
                    toggle_fullscreen(app);
                } else {
                    app->overlay.show_toast("移至窗口顶部边缘可展开悬浮控制栏", 2400);
                    sync_overlay_state(app);
                    app->video.redraw_overlay();
                }
            }
            return 0;
        case WM_APP_FOCUS_WINDOW:
            if (app && !app->closing.load(std::memory_order_acquire)) {
                if (IsIconic(hwnd)) {
                    ShowWindow(hwnd, SW_RESTORE);
                } else {
                    ShowWindow(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
                BringWindowToTop(hwnd);
                if (GetForegroundWindow() == hwnd) SetFocus(hwnd);
            }
            return 0;
        case WM_APP_APPLY_THEME:
            if (app) {
                std::string accent;
                bool dark = true;
                {
                    std::lock_guard<std::mutex> lock(app->pending_theme_mutex);
                    accent = app->pending_accent;
                    dark = app->pending_dark;
                }
                app->overlay.set_theme(accent, dark);
                app->video.redraw_overlay();
            }
            return 0;
        case WM_CAPTURECHANGED:
            if (app) release_mouse_buttons(app);
            return 0;
        case WM_KILLFOCUS:
        case WM_CANCELMODE:
            if (app && app->cfg.watch_direct) app->health.suspend();
            if (app) release_input(app);
            if (app && app->relative_mouse) {
                set_relative_mouse(app, false);
            }
            return 0;
        case WM_APP_KEYBOARD_ERROR:
            if (keyboard_ready(app)) keyboard_error(app);
            return 0;
        case WM_IME_COMPOSITION:
            // Let Windows draw pre-edit and candidate UI. Only a committed
            // result is transmitted. Consuming it here prevents a second WM_CHAR.
            if (app && app->local_ime && (lparam & GCS_RESULTSTR)) {
                if (keyboard_ready(app)) commit_ime_text(app);
                return 0;
            }
            break;
        case WM_CHAR:
            if (keyboard_ready(app)) send_text(app, app->keyboard.character(static_cast<wchar_t>(wparam)));
            return 0;
        case WM_KEYDOWN:
        case WM_SYSKEYDOWN:
        case WM_KEYUP:
        case WM_SYSKEYUP: {
            if (!keyboard_focused(app)) break;
            const bool down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            const UINT vk = RemoteKeyboard::virtual_key(wparam, lparam, app->local_ime);
            if (!vk) break;
            const bool ctrl = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
            const bool alt = (GetKeyState(VK_MENU) & 0x8000) != 0;
            const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
            const unsigned char mods = (ctrl ? MODIFIER_CTRL : 0) | (alt ? MODIFIER_ALT : 0) |
                                       (shift ? MODIFIER_SHIFT : 0);
            const bool win = ((GetKeyState(VK_LWIN) | GetKeyState(VK_RWIN)) & 0x8000) != 0;
            if (!app->capture_system_keys && app->keyboard.keep_local(vk, down, ctrl, alt, win)) {
                break; // Windows keeps local shortcuts, including Alt+F4.
            }
            if (down) {
                if (lparam & (1u << 30)) return 0; // Don't repeat local toggles.
                using Action = RemoteKeyboard::Action;
                switch (RemoteKeyboard::local_action(vk, mods)) {
                    case Action::Fullscreen: toggle_fullscreen(app); return 0;
                    case Action::MouseMode: set_relative_mouse(app, !app->relative_mouse); return 0;
                    case Action::ReleaseMouse: set_relative_mouse(app, false); return 0;
                    case Action::SystemKeys: set_system_keys(app, !app->capture_system_keys); return 0;
                    case Action::Close: SendMessageW(hwnd, WM_CLOSE, 0, 0); return 0;
                    case Action::None: break;
                }
            }
            if (app->streaming.load() && !app->keyboard.key(vk, down)) keyboard_error(app);
            return 0;
        }
        case WM_MOUSEMOVE:
            if (app && !app->relative_mouse) {
                if (!app->tracking_mouse_leave) {
                    TRACKMOUSEEVENT tme{sizeof(tme), TME_LEAVE, hwnd, 0};
                    if (TrackMouseEvent(&tme)) {
                        app->tracking_mouse_leave = true;
                    }
                }
                const int mx = GET_X_LPARAM(lparam);
                const int my = GET_Y_LPARAM(lparam);
                RECT rc{};
                GetClientRect(hwnd, &rc);
                bool needs_redraw = false;
                const bool consumed = app->overlay.on_mouse_move(
                    mx, my, rc.right - rc.left, rc.bottom - rc.top,
                    window_dpi_scale(hwnd), needs_redraw);
                if (needs_redraw) {
                    app->video.redraw_overlay();
                }
                if (consumed) {
                    return 0;
                }
                if (app->streaming.load(std::memory_order_acquire)) {
                    const VideoRect vr = app->video.current_video_rect();
                    int rx = mx - vr.left;
                    int ry = my - vr.top;
                    rx = std::max(0, std::min(vr.width, rx));
                    ry = std::max(0, std::min(vr.height, ry));
                    LiSendMousePositionEvent(static_cast<short>(rx), static_cast<short>(ry),
                                             static_cast<short>(vr.width), static_cast<short>(vr.height));
                }
            }
            return 0;
        case WM_MOUSELEAVE:
            if (app) {
                app->tracking_mouse_leave = false;
                bool needs_redraw = false;
                app->overlay.on_mouse_leave(needs_redraw);
                if (needs_redraw) {
                    app->video.redraw_overlay();
                }
            }
            return 0;
        case WM_INPUT:
            if (app && app->streaming.load(std::memory_order_acquire) && app->relative_mouse) {
                UINT size = 0;
                GetRawInputData(reinterpret_cast<HRAWINPUT>(lparam), RID_INPUT, nullptr, &size,
                                sizeof(RAWINPUTHEADER));
                if (size > 0 && size <= 1024) {
                    BYTE buf[1024];
                    if (GetRawInputData(reinterpret_cast<HRAWINPUT>(lparam), RID_INPUT, buf, &size,
                                        sizeof(RAWINPUTHEADER)) == size) {
                        const auto* raw = reinterpret_cast<const RAWINPUT*>(buf);
                        if (raw->header.dwType == RIM_TYPEMOUSE &&
                            !(raw->data.mouse.usFlags & MOUSE_MOVE_ABSOLUTE)) {
                            const short dx = static_cast<short>(raw->data.mouse.lLastX);
                            const short dy = static_cast<short>(raw->data.mouse.lLastY);
                            if (dx != 0 || dy != 0) {
                                LiSendMouseMoveEvent(dx, dy);
                            }
                        }
                    }
                }
            }
            return 0;
        case WM_LBUTTONDOWN: case WM_LBUTTONUP:
        case WM_RBUTTONDOWN: case WM_RBUTTONUP:
        case WM_MBUTTONDOWN: case WM_MBUTTONUP:
        case WM_XBUTTONDOWN: case WM_XBUTTONUP: {
            if (!app) break;
            if ((msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP) && !app->relative_mouse) {
                RECT rc{};
                GetClientRect(hwnd, &rc);
                bool needs_redraw = false;
                const int mx = GET_X_LPARAM(lparam);
                const int my = GET_Y_LPARAM(lparam);
                const bool consumed = (msg == WM_LBUTTONDOWN)
                    ? app->overlay.on_mouse_down(mx, my, rc.right - rc.left, rc.bottom - rc.top,
                                                 window_dpi_scale(hwnd), needs_redraw)
                    : app->overlay.on_mouse_up(mx, my, rc.right - rc.left, rc.bottom - rc.top,
                                               window_dpi_scale(hwnd), needs_redraw);
                if (needs_redraw) {
                    app->video.redraw_overlay();
                }
                if (consumed) {
                    return 0;
                }
            }
            if (!app->streaming.load(std::memory_order_acquire)) break;
            int button;
            switch (msg) {
                case WM_LBUTTONDOWN: case WM_LBUTTONUP: button = BUTTON_LEFT; break;
                case WM_RBUTTONDOWN: case WM_RBUTTONUP: button = BUTTON_RIGHT; break;
                case WM_MBUTTONDOWN: case WM_MBUTTONUP: button = BUTTON_MIDDLE; break;
                default: button = GET_XBUTTON_WPARAM(wparam) == XBUTTON1 ? BUTTON_X1 : BUTTON_X2;
            }
            const bool down = msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN ||
                              msg == WM_MBUTTONDOWN || msg == WM_XBUTTONDOWN;
            if (down) {
                if (GetForegroundWindow() == hwnd && GetFocus() != hwnd) SetFocus(hwnd);
                SetCapture(hwnd);
                app->pressed_buttons.insert(button);
                LiSendMouseButtonEvent(BUTTON_ACTION_PRESS, button);
            } else if (app->pressed_buttons.erase(button)) {
                LiSendMouseButtonEvent(BUTTON_ACTION_RELEASE, button);
                if (app->pressed_buttons.empty() && GetCapture() == hwnd) ReleaseCapture();
            }
            return msg == WM_XBUTTONDOWN || msg == WM_XBUTTONUP ? TRUE : 0;
        }
        case WM_MOUSEWHEEL:
            if (app && app->streaming.load(std::memory_order_acquire)) {
                LiSendHighResScrollEvent(GET_WHEEL_DELTA_WPARAM(wparam));
            }
            return 0;
        case WM_MOUSEHWHEEL:
            if (app && app->streaming.load(std::memory_order_acquire)) {
                LiSendHighResHScrollEvent(GET_WHEEL_DELTA_WPARAM(wparam));
            }
            return 0;
        case WM_CLOSE:
        case WM_APP_STREAM_ENDED:
            // A user close also wins while a quality handoff is draining.
            if (app && msg == WM_CLOSE) emit_event("user_closed");
            if (app && !app->closing.exchange(true)) {
                app->alive->store(false, std::memory_order_release);
                KillTimer(hwnd, TIMER_OVERLAY_TICK);
                release_input(app);
                set_relative_mouse(app, false);
                ShowWindow(hwnd, SW_HIDE);
                LiInterruptConnection();
                SetEvent(app->close_event);
            }
            return 0;
        case WM_APP_PLAYER_STOPPED:
            DestroyWindow(hwnd);
            return 0;
        case WM_DESTROY:
            KillTimer(hwnd, TIMER_OVERLAY_TICK);
            if (app) {
                app->alive->store(false, std::memory_order_release);
                release_input(app);
                set_relative_mouse(app, false);
                app->closing.store(true, std::memory_order_release);
                SetEvent(app->close_event);
            }
            PostQuitMessage(0);
            return 0;
        default:
            break;
    }
    return DefWindowProcW(hwnd, msg, wparam, lparam);
}

struct ComStaGuard {
    bool ok = false;
    ComStaGuard() : ok(SUCCEEDED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) {}
    ~ComStaGuard() {
        if (ok) {
            CoUninitialize();
        }
    }
};

struct MtaUsageGuard {
    CO_MTA_USAGE_COOKIE cookie = nullptr;
    MtaUsageGuard() {
        CoIncrementMTAUsage(&cookie);
    }
    ~MtaUsageGuard() {
        if (cookie) {
            CoDecrementMTAUsage(cookie);
        }
    }
};

} // namespace

int WINAPI wWinMain(HINSTANCE hinstance, HINSTANCE, PWSTR, int) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    ComStaGuard com_sta;
    // Keep the process-wide COM MTA alive across net_thread exit, Moonlight's
    // audio/video worker threads (WASAPI + Media Foundation), and final teardown.
    MtaUsageGuard mta_usage;

    std::string line;
    if (!std::getline(std::cin, line) || line.empty()) {
        emit_event("error", "未收到播放器启动参数。");
        return 1;
    }

    auto app = std::make_unique<PlayerApp>();
    g_app = app.get();

    extract_json_string(line, "address", app->cfg.address);
    extract_json_string(line, "rtsp_url", app->cfg.rtsp_url);
    extract_json_string(line, "app_version", app->cfg.app_version);
    extract_json_string(line, "gfe_version", app->cfg.gfe_version);
    extract_json_string(line, "aes_key_hex", app->cfg.aes_key_hex);
    extract_json_string(line, "host_name", app->cfg.host_name);
    extract_json_string(line, "route_label", app->cfg.route_label);
    int64_t tmp = 0;
    if (extract_json_i64(line, "port_offset", tmp)) app->cfg.port_offset = static_cast<int>(tmp);
    if (extract_json_i64(line, "server_codec_mode_support", tmp))
        app->cfg.server_codec_mode_support = static_cast<int>(tmp);
    if (extract_json_i64(line, "width", tmp) && tmp > 0) app->cfg.width = static_cast<int>(tmp);
    if (extract_json_i64(line, "height", tmp) && tmp > 0) app->cfg.height = static_cast<int>(tmp);
    if (extract_json_i64(line, "fps", tmp) && tmp > 0) app->cfg.fps = static_cast<int>(tmp);
    if (extract_json_i64(line, "bitrate_kbps", tmp) && tmp > 0)
        app->cfg.bitrate_kbps = static_cast<int>(tmp);
    if (extract_json_i64(line, "aes_iv_u32", tmp))
        app->cfg.aes_iv_u32 = static_cast<uint32_t>(tmp);
    extract_json_bool(line, "capture_system_keys", app->cfg.capture_system_keys);
    extract_json_string(line, "accent", app->cfg.accent);
    extract_json_bool(line, "dark", app->cfg.dark);
    extract_json_bool(line, "start_fullscreen", app->cfg.start_fullscreen);
    extract_json_bool(line, "show_stats_hud", app->cfg.show_stats_hud);
    extract_json_bool(line, "watch_direct", app->cfg.watch_direct);
    extract_json_string(line, "scale_mode", app->cfg.scale_mode);
    app->capture_system_keys = app->cfg.capture_system_keys;
    app->show_stats_hud = app->cfg.show_stats_hud;
    app->video.set_scale_mode(parse_scale_mode(app->cfg.scale_mode));
    app->overlay.set_theme(app->cfg.accent, app->cfg.dark);

    if (app->cfg.address.empty() || app->cfg.aes_key_hex.size() != 32) {
        emit_event("error", "播放器启动配置不完整。");
        return 1;
    }

    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = window_proc;
    wc.hInstance = hinstance;
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.hbrBackground = CreateSolidBrush(RGB(12, 12, 18));
    wc.lpszClassName = L"FlashLinkStreamWindow";
    RegisterClassExW(&wc);

    app->close_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!app->close_event) {
        emit_event("error", "无法创建播放器停止事件。");
        return 1;
    }
    RECT wr{0, 0, 1280, 720};
    AdjustWindowRect(&wr, WS_OVERLAPPEDWINDOW, FALSE);
    app->hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"FlashLink", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        CW_USEDEFAULT, CW_USEDEFAULT, wr.right - wr.left, wr.bottom - wr.top,
        nullptr, nullptr, hinstance, nullptr);
    if (!app->hwnd) {
        CloseHandle(app->close_event);
        emit_event("error", "无法创建远程桌面播放窗口。");
        return 1;
    }
    // The host's IME handles physical keys by default. Local composition is
    // available for this session from the Control menu.
    ImmAssociateContextEx(app->hwnd, nullptr, 0);
    update_window_title(app.get());
    sync_overlay_state(app.get());

    OverlayActions overlay_actions{};
    overlay_actions.toggle_fullscreen = [raw = app.get()] { toggle_fullscreen(raw); };
    overlay_actions.minimize_window = [raw = app.get()] {
        if (raw && raw->hwnd) ShowWindow(raw->hwnd, SW_MINIMIZE);
    };
    overlay_actions.disconnect = [raw = app.get()] {
        if (raw && raw->hwnd) SendMessageW(raw->hwnd, WM_CLOSE, 0, 0);
    };
    overlay_actions.set_relative_mouse = [raw = app.get()](bool enable) {
        set_relative_mouse(raw, enable);
    };
    overlay_actions.set_capture_system_keys = [raw = app.get()](bool enable) {
        set_system_keys(raw, enable);
    };
    overlay_actions.set_local_ime = [raw = app.get()](bool enable) {
        set_local_ime(raw, enable);
    };
    overlay_actions.set_scale_mode = [raw = app.get()](ScaleMode mode) {
        if (!raw) return;
        raw->video.set_scale_mode(mode);
        const char* label = (mode == ScaleMode::Fill) ? "铺满窗口"
                          : (mode == ScaleMode::Original) ? "1:1 原尺寸"
                                                          : "等比自适应";
        raw->overlay.show_toast(std::string("画面适配：") + label);
        sync_overlay_state(raw);
        raw->video.redraw_overlay();
    };
    overlay_actions.set_audio_muted = [raw = app.get()](bool muted) {
        if (!raw) return;
        raw->audio.set_muted(muted);
        raw->overlay.show_toast(muted ? "本机已静音" : "已恢复本机声音");
        sync_overlay_state(raw);
        raw->video.redraw_overlay();
    };
    overlay_actions.set_audio_volume = [raw = app.get()](float vol) {
        if (!raw) return;
        raw->audio.set_volume(vol);
        sync_overlay_state(raw);
    };
    overlay_actions.set_show_stats_hud = [raw = app.get()](bool show) {
        if (!raw) return;
        raw->show_stats_hud = show;
        sync_overlay_state(raw);
        raw->video.redraw_overlay();
    };
    overlay_actions.send_shortcut = [raw = app.get()](ShortcutCombo combo) {
        send_shortcut_combo(raw, combo);
    };
    app->overlay.set_actions(std::move(overlay_actions));
    app->video.set_overlay_callback(
        [raw = app.get()](ID2D1DeviceContext* dc, IDWriteFactory* dwrite,
                          int width, int height, float dpi_scale) {
            if (raw) raw->overlay.render(dc, dwrite, width, height, dpi_scale);
        });
    SetTimer(app->hwnd, TIMER_OVERLAY_TICK, 100, nullptr);

    // Background stdin command reader for live commands from the Rust host backend.
    std::thread([raw = app.get(), alive = app->alive, hwnd = app->hwnd] {
        std::string cmd_line;
        while (alive->load(std::memory_order_acquire) && std::getline(std::cin, cmd_line)) {
            if (!alive->load(std::memory_order_acquire)) break;
            std::string cmd;
            if (!extract_json_string(cmd_line, "cmd", cmd)) continue;
            if (cmd == "focus_window") {
                PostMessageW(hwnd, WM_APP_FOCUS_WINDOW, 0, 0);
            } else if (cmd == "set_theme") {
                std::string accent = "pink";
                bool dark = true;
                extract_json_string(cmd_line, "accent", accent);
                extract_json_bool(cmd_line, "dark", dark);
                {
                    std::lock_guard<std::mutex> lock(raw->pending_theme_mutex);
                    raw->pending_accent = accent;
                    raw->pending_dark = dark;
                }
                PostMessageW(hwnd, WM_APP_APPLY_THEME, 0, 0);
            } else if (cmd == "disconnect") {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }).detach();

    RAWINPUTDEVICE rid{};
    rid.usUsagePage = 0x01;
    rid.usUsage = 0x02; // Mouse
    rid.dwFlags = 0;
    rid.hwndTarget = app->hwnd;
    RegisterRawInputDevices(&rid, 1, sizeof(rid));

    const std::string shifted_rtsp = rewrite_rtsp_port(app->cfg.rtsp_url, app->cfg.port_offset);

    auto start_connection = [&]() -> int {
        const int supported_formats = D3D11VideoRenderer::probe_supported_video_formats();
        if (supported_formats == 0) {
            emit_event("error", "本机缺少可用的 H.264 / HEVC 视频解码器，无法播放远程桌面。");
            return -1;
        }

        SERVER_INFORMATION server_info;
        LiInitializeServerInformation(&server_info);
        server_info.address = app->cfg.address.c_str();
        server_info.serverInfoAppVersion = app->cfg.app_version.c_str();
        server_info.serverInfoGfeVersion = app->cfg.gfe_version.c_str();
        server_info.rtspSessionUrl = shifted_rtsp.c_str();
        server_info.serverCodecModeSupport = app->cfg.server_codec_mode_support;

        STREAM_CONFIGURATION stream_cfg;
        LiInitializeStreamConfiguration(&stream_cfg);
        stream_cfg.width = app->cfg.width;
        stream_cfg.height = app->cfg.height;
        stream_cfg.fps = app->cfg.fps;
        stream_cfg.bitrate = app->cfg.bitrate_kbps;
        stream_cfg.packetSize = (app->cfg.address == "127.0.0.1") ? 1024 : 1392;
        stream_cfg.streamingRemotely =
            (app->cfg.address == "127.0.0.1") ? STREAM_CFG_REMOTE : STREAM_CFG_AUTO;
        stream_cfg.audioConfiguration = AUDIO_CONFIGURATION_STEREO;
        stream_cfg.supportedVideoFormats = supported_formats;
        stream_cfg.colorSpace = COLORSPACE_REC_709;
        stream_cfg.colorRange = COLOR_RANGE_LIMITED;
        stream_cfg.encryptionFlags = ENCFLG_ALL;
        decode_hex16(app->cfg.aes_key_hex, stream_cfg.remoteInputAesKey);
        std::memset(stream_cfg.remoteInputAesIv, 0, sizeof(stream_cfg.remoteInputAesIv));
        const uint32_t iv = app->cfg.aes_iv_u32;
        stream_cfg.remoteInputAesIv[0] = static_cast<char>((iv >> 24) & 0xFF);
        stream_cfg.remoteInputAesIv[1] = static_cast<char>((iv >> 16) & 0xFF);
        stream_cfg.remoteInputAesIv[2] = static_cast<char>((iv >> 8) & 0xFF);
        stream_cfg.remoteInputAesIv[3] = static_cast<char>(iv & 0xFF);

        CONNECTION_LISTENER_CALLBACKS cl;
        LiInitializeConnectionCallbacks(&cl);
        cl.stageStarting = cl_stage_starting;
        cl.stageComplete = cl_stage_complete;
        cl.stageFailed = cl_stage_failed;
        cl.connectionStarted = cl_connection_started;
        if (app->cfg.watch_direct) cl.connectionStatusUpdate = cl_connection_status;
        cl.connectionTerminated = cl_connection_terminated;
        cl.logMessage = cl_log_message;
        cl.setHdrMode = cl_set_hdr_mode;

        DECODER_RENDERER_CALLBACKS dr;
        LiInitializeVideoCallbacks(&dr);
        dr.setup = dr_setup;
        dr.start = dr_start;
        dr.stop = dr_stop;
        dr.cleanup = dr_cleanup;
        dr.submitDecodeUnit = dr_submit_decode_unit;
        dr.capabilities = CAPABILITY_DIRECT_SUBMIT;

        AUDIO_RENDERER_CALLBACKS ar;
        LiInitializeAudioCallbacks(&ar);
        ar.init = ar_init;
        ar.start = ar_start;
        ar.stop = ar_stop;
        ar.cleanup = ar_cleanup;
        ar.decodeAndPlaySample = ar_decode_and_play;
        ar.capabilities = CAPABILITY_DIRECT_SUBMIT | CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;

        LiSetPortOffset(app->cfg.port_offset);
        return LiStartConnection(&server_info, &stream_cfg, &cl, &dr, &ar, nullptr, 0, nullptr, 0);
    };

    std::thread net_thread([&] {
        const HRESULT co_hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        if (!app->closing.load() && start_connection() == 0) {
            WaitForSingleObject(app->close_event, INFINITE);
            LiStopConnection();
        }
        // DXGI can synchronously message hwnd during teardown. Keep the UI pumping
        // until the worker has released every swap-chain reference.
        app->video.shutdown();
        app->audio.cleanup();
        if (SUCCEEDED(co_hr)) {
            CoUninitialize();
        }
        PostMessageW(app->hwnd, WM_APP_PLAYER_STOPPED, 0, 0);
    });

    HHOOK keyboard_hook =
        SetWindowsHookExW(WH_KEYBOARD_LL, low_level_keyboard_proc, hinstance, 0);

    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        // Physical key messages already go to the host. Only translate IME
        // processing and Unicode packet input, never ordinary keydowns twice.
        if (RemoteKeyboard::translate(msg, app->local_ime)) {
            TranslateMessage(&msg);
        }
        DispatchMessageW(&msg);
    }

    if (keyboard_hook) {
        UnhookWindowsHookEx(keyboard_hook);
    }

    SetEvent(app->close_event);
    net_thread.join();
    CloseHandle(app->close_event);
    g_app = nullptr;
    return 0;
}
