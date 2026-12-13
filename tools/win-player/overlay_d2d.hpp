// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include "video_d3d11.hpp"

#include <d2d1_1.h>
#include <dwrite.h>
#include <wrl/client.h>

#include <chrono>
#include <functional>
#include <mutex>
#include <string>
#include <vector>

enum class ShortcutCombo {
    Run,
    TaskManager,
    LockScreen,
    ShowDesktop,
    AltTab,
    Screenshot,
};

struct OverlayStateSnapshot {
    std::string host_name;
    std::string route_label;
    bool fullscreen = false;
    bool relative_mouse = false;
    bool capture_system_keys = true;
    bool local_ime = false;
    ScaleMode scale_mode = ScaleMode::Fit;
    bool audio_muted = false;
    float audio_volume = 1.0f;
    bool show_stats_hud = false;
    int rtt_ms = -1;
    int rendered_fps = 0;
    int bitrate_kbps = 0;
    int stream_width = 0;
    int stream_height = 0;
    bool hw_decoder = false;
    std::string codec_name;
};

struct OverlayActions {
    std::function<void()> toggle_fullscreen;
    std::function<void()> minimize_window;
    std::function<void()> disconnect;
    std::function<void(bool)> set_relative_mouse;
    std::function<void(bool)> set_capture_system_keys;
    std::function<void(bool)> set_local_ime;
    std::function<void(ScaleMode)> set_scale_mode;
    std::function<void(bool)> set_audio_muted;
    std::function<void(float)> set_audio_volume;
    std::function<void(bool)> set_show_stats_hud;
    std::function<void(ShortcutCombo)> send_shortcut;
};

class PlayerOverlay {
public:
    PlayerOverlay() = default;

    void set_theme(const std::string& accent_key, bool dark);
    void set_actions(OverlayActions actions);
    void update_state(const OverlayStateSnapshot& state);
    void show_toast(const std::string& utf8_message, int duration_ms = 2200);

    // Mouse interaction in physical client pixels. Returns true if consumed by overlay.
    bool on_mouse_move(int px, int py, int client_w, int client_h, float dpi_scale, bool& needs_redraw);
    bool on_mouse_down(int px, int py, int client_w, int client_h, float dpi_scale, bool& needs_redraw);
    bool on_mouse_up(int px, int py, int client_w, int client_h, float dpi_scale, bool& needs_redraw);
    void on_mouse_leave(bool& needs_redraw);

    // Periodic timer tick (e.g. 100ms) for auto-hide & toast fade. Returns true if redraw needed.
    bool tick();

    // Renders the overlay onto the active D2D device context (called from render thread).
    void render(ID2D1DeviceContext* dc, IDWriteFactory* dwrite,
                int client_w, int client_h, float dpi_scale);

private:
    enum class MenuKind { None, Display, Control, Shortcuts, Audio, More };

    struct Palette {
        D2D1_COLOR_F surface;
        D2D1_COLOR_F paper;
        D2D1_COLOR_F ink;
        D2D1_COLOR_F muted;
        D2D1_COLOR_F outline;
        D2D1_COLOR_F accent;
        D2D1_COLOR_F accent_soft;
        D2D1_COLOR_F on_accent;
        D2D1_COLOR_F online;
        D2D1_COLOR_F danger;
        D2D1_COLOR_F shadow;
        bool dark = false;
    };

    struct HitItem {
        D2D1_RECT_F rect;
        int id = 0;
        bool is_danger = false;
    };

    struct Layout {
        D2D1_RECT_F handle_rect{};
        D2D1_RECT_F bar_rect{};
        D2D1_RECT_F grip_rect{};
        D2D1_RECT_F menu_rect{};
        D2D1_RECT_F volume_track_rect{};
        std::vector<HitItem> bar_items;
        std::vector<HitItem> menu_items;
        std::vector<int> overflow_ids;
        bool compact_grip = false;
        bool compact_more = false;
    };

    static Palette palette_for(const std::string& accent_key, bool dark);
    Layout compute_layout_locked(float w_dip, float h_dip);
    void apply_volume_from_x_locked(float x_dip, const D2D1_RECT_F& track, float& out_vol);
    void dispatch_hit_locked(int id, std::function<void()>& deferred_action);

    mutable std::mutex mutex_;
    Palette palette_ = palette_for("pink", true);
    OverlayStateSnapshot state_{};
    OverlayActions actions_{};

    bool expanded_ = false;
    bool pinned_ = false;
    MenuKind open_menu_ = MenuKind::None;
    float handle_x_frac_ = 0.5f;
    bool handle_hovered_ = false;
    int hovered_item_id_ = 0;
    bool dragging_bar_ = false;
    float drag_start_x_dip_ = 0.0f;
    float drag_start_frac_ = 0.5f;
    bool dragging_volume_ = false;
    bool pointer_inside_overlay_ = false;
    std::chrono::steady_clock::time_point last_hover_out_{};
    bool has_hover_out_ = false;

    std::wstring toast_text_;
    std::chrono::steady_clock::time_point toast_until_{};
    bool toast_visible_ = false;

    // Cached text formats (created lazily on render thread; tied only to dwrite factory).
    IDWriteFactory* cached_dwrite_ = nullptr;
    Microsoft::WRL::ComPtr<IDWriteTextFormat> fmt_regular_;
    Microsoft::WRL::ComPtr<IDWriteTextFormat> fmt_bold_;
    Microsoft::WRL::ComPtr<IDWriteTextFormat> fmt_small_;
    Microsoft::WRL::ComPtr<IDWriteTextFormat> fmt_mono_;
    void ensure_text_formats(IDWriteFactory* dwrite);
};
