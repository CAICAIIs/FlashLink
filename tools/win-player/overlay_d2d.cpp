// SPDX-License-Identifier: GPL-3.0-only
#include "overlay_d2d.hpp"

#include <algorithm>
#include <cmath>
#include <cstdio>

using Microsoft::WRL::ComPtr;

namespace {

constexpr int ID_PERF = 1;
constexpr int ID_MENU_DISPLAY = 2;
constexpr int ID_MENU_CONTROL = 3;
constexpr int ID_MENU_SHORTCUTS = 4;
constexpr int ID_MENU_AUDIO = 5;
constexpr int ID_PIN = 6;
constexpr int ID_MINIMIZE = 7;
constexpr int ID_FULLSCREEN = 8;
constexpr int ID_DISCONNECT = 9;
constexpr int ID_MENU_MORE = 10;

constexpr int ID_SCALE_FIT = 101;
constexpr int ID_SCALE_FILL = 102;
constexpr int ID_SCALE_ORIG = 103;
constexpr int ID_TOGGLE_FULLSCREEN = 104;
constexpr int ID_TOGGLE_HUD = 105;

constexpr int ID_MOUSE_ABS = 201;
constexpr int ID_MOUSE_REL = 202;
constexpr int ID_TOGGLE_SYSKEYS = 203;
constexpr int ID_TOGGLE_LOCAL_IME = 204;

constexpr int ID_KEY_RUN = 301;
constexpr int ID_KEY_TASKMGR = 302;
constexpr int ID_KEY_LOCK = 303;
constexpr int ID_KEY_DESKTOP = 304;
constexpr int ID_KEY_ALTTAB = 305;
constexpr int ID_KEY_SCREENSHOT = 306;

constexpr int ID_AUDIO_MUTE = 401;

constexpr int ID_MORE_PERF = 501;
constexpr int ID_MORE_DISPLAY = 502;
constexpr int ID_MORE_CONTROL = 503;
constexpr int ID_MORE_SHORTCUTS = 504;
constexpr int ID_MORE_AUDIO = 505;
constexpr int ID_MORE_PIN = 506;
constexpr int ID_MORE_MINIMIZE = 507;

int more_item_id_for(int bar_id) {
    switch (bar_id) {
        case ID_PERF: return ID_MORE_PERF;
        case ID_MENU_DISPLAY: return ID_MORE_DISPLAY;
        case ID_MENU_CONTROL: return ID_MORE_CONTROL;
        case ID_MENU_SHORTCUTS: return ID_MORE_SHORTCUTS;
        case ID_MENU_AUDIO: return ID_MORE_AUDIO;
        case ID_PIN: return ID_MORE_PIN;
        case ID_MINIMIZE: return ID_MORE_MINIMIZE;
        default: return 0;
    }
}

D2D1_COLOR_F rgba(uint32_t rgb, float a = 1.0f) {
    return D2D1::ColorF(
        static_cast<float>((rgb >> 16) & 0xFF) / 255.0f,
        static_cast<float>((rgb >> 8) & 0xFF) / 255.0f,
        static_cast<float>(rgb & 0xFF) / 255.0f,
        a);
}

D2D1_COLOR_F with_alpha(D2D1_COLOR_F c, float a) {
    c.a = a;
    return c;
}

bool rect_contains(const D2D1_RECT_F& r, float x, float y) {
    return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}

std::wstring utf8_to_wide(const std::string& s) {
    if (s.empty()) return L"";
    const int n = MultiByteToWideChar(CP_UTF8, 0, s.c_str(), static_cast<int>(s.size()), nullptr, 0);
    if (n <= 0) return L"";
    std::wstring w(static_cast<size_t>(n), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.c_str(), static_cast<int>(s.size()), &w[0], n);
    return w;
}

std::wstring truncate_wide(const std::wstring& s, size_t max_chars) {
    if (s.size() <= max_chars) return s;
    if (max_chars <= 1) return L"…";
    return s.substr(0, max_chars - 1) + L"…";
}

void draw_shadow_round_rect(ID2D1DeviceContext* dc, const D2D1_RECT_F& r, float radius,
                            const D2D1_COLOR_F& shadow_color, ID2D1SolidColorBrush* brush) {
    for (int i = 2; i >= 1; --i) {
        const float pad = static_cast<float>(i) * 2.5f;
        const float dy = static_cast<float>(i) * 2.0f;
        D2D1_ROUNDED_RECT sr{
            D2D1::RectF(r.left - pad, r.top - pad * 0.4f + dy, r.right + pad, r.bottom + pad + dy),
            radius + pad * 0.5f,
            radius + pad * 0.5f,
        };
        brush->SetColor(with_alpha(shadow_color, shadow_color.a / static_cast<float>(i + 1)));
        dc->FillRoundedRectangle(sr, brush);
    }
}

void draw_lightning(ID2D1DeviceContext* dc, float cx, float cy, float size, ID2D1SolidColorBrush* brush) {
    const float s = size * 0.5f;
    // Simple crisp 2-stroke lightning chevron.
    const D2D1_POINT_2F p0{cx + s * 0.15f, cy - s * 0.95f};
    const D2D1_POINT_2F p1{cx - s * 0.55f, cy + s * 0.08f};
    const D2D1_POINT_2F p2{cx + s * 0.05f, cy + s * 0.08f};
    const D2D1_POINT_2F p3{cx - s * 0.20f, cy + s * 0.95f};
    const D2D1_POINT_2F p4{cx + s * 0.55f, cy - s * 0.12f};
    const D2D1_POINT_2F p5{cx - s * 0.02f, cy - s * 0.12f};
    dc->DrawLine(p0, p1, brush, 1.8f);
    dc->DrawLine(p1, p2, brush, 1.8f);
    dc->DrawLine(p2, p3, brush, 1.8f);
    dc->DrawLine(p3, p4, brush, 1.5f);
    dc->DrawLine(p4, p5, brush, 1.5f);
    dc->DrawLine(p5, p0, brush, 1.5f);
}

void draw_minimize_icon(ID2D1DeviceContext* dc, const D2D1_RECT_F& r, ID2D1SolidColorBrush* brush) {
    const float cx = (r.left + r.right) * 0.5f;
    const float cy = (r.top + r.bottom) * 0.5f;
    dc->DrawLine(D2D1::Point2F(cx - 5.5f, cy + 1.0f), D2D1::Point2F(cx + 5.5f, cy + 1.0f), brush, 1.6f);
}

void draw_fullscreen_icon(ID2D1DeviceContext* dc, const D2D1_RECT_F& r, bool fullscreen,
                          ID2D1SolidColorBrush* brush) {
    const float cx = (r.left + r.right) * 0.5f;
    const float cy = (r.top + r.bottom) * 0.5f;
    if (!fullscreen) {
        const float d = 5.5f;
        const float l = 3.5f;
        dc->DrawLine(D2D1::Point2F(cx - d, cy - d), D2D1::Point2F(cx - d + l, cy - d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy - d), D2D1::Point2F(cx - d, cy - d + l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy - d), D2D1::Point2F(cx + d - l, cy - d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy - d), D2D1::Point2F(cx + d, cy - d + l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy + d), D2D1::Point2F(cx - d + l, cy + d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy + d), D2D1::Point2F(cx - d, cy + d - l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy + d), D2D1::Point2F(cx + d - l, cy + d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy + d), D2D1::Point2F(cx + d, cy + d - l), brush, 1.5f);
    } else {
        const float d = 2.0f;
        const float l = 3.8f;
        dc->DrawLine(D2D1::Point2F(cx - d, cy - d), D2D1::Point2F(cx - d - l, cy - d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy - d), D2D1::Point2F(cx - d, cy - d - l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy - d), D2D1::Point2F(cx + d + l, cy - d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy - d), D2D1::Point2F(cx + d, cy - d - l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy + d), D2D1::Point2F(cx - d - l, cy + d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx - d, cy + d), D2D1::Point2F(cx - d, cy + d + l), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy + d), D2D1::Point2F(cx + d + l, cy + d), brush, 1.5f);
        dc->DrawLine(D2D1::Point2F(cx + d, cy + d), D2D1::Point2F(cx + d, cy + d + l), brush, 1.5f);
    }
}

void draw_close_icon(ID2D1DeviceContext* dc, const D2D1_RECT_F& r, ID2D1SolidColorBrush* brush) {
    const float cx = (r.left + r.right) * 0.5f;
    const float cy = (r.top + r.bottom) * 0.5f;
    const float d = 4.8f;
    dc->DrawLine(D2D1::Point2F(cx - d, cy - d), D2D1::Point2F(cx + d, cy + d), brush, 1.6f);
    dc->DrawLine(D2D1::Point2F(cx + d, cy - d), D2D1::Point2F(cx - d, cy + d), brush, 1.6f);
}

void draw_pin_icon(ID2D1DeviceContext* dc, const D2D1_RECT_F& r, bool pinned, ID2D1SolidColorBrush* brush) {
    const float cx = (r.left + r.right) * 0.5f;
    const float cy = (r.top + r.bottom) * 0.5f;
    const D2D1_ELLIPSE head{D2D1::Point2F(cx, cy - 2.0f), 3.6f, 3.6f};
    if (pinned) {
        dc->FillEllipse(head, brush);
    } else {
        dc->DrawEllipse(head, brush, 1.5f);
    }
    dc->DrawLine(D2D1::Point2F(cx, cy + 1.8f), D2D1::Point2F(cx, cy + 6.5f), brush, 1.5f);
}

void draw_text_centered(ID2D1DeviceContext* dc, IDWriteTextFormat* fmt, const std::wstring& text,
                        const D2D1_RECT_F& rect, ID2D1SolidColorBrush* brush) {
    if (!fmt || text.empty()) return;
    fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
    dc->DrawTextW(text.c_str(), static_cast<UINT32>(text.size()), fmt, rect, brush,
                  D2D1_DRAW_TEXT_OPTIONS_CLIP);
}

void draw_text_left(ID2D1DeviceContext* dc, IDWriteTextFormat* fmt, const std::wstring& text,
                    const D2D1_RECT_F& rect, ID2D1SolidColorBrush* brush) {
    if (!fmt || text.empty()) return;
    fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
    dc->DrawTextW(text.c_str(), static_cast<UINT32>(text.size()), fmt, rect, brush,
                  D2D1_DRAW_TEXT_OPTIONS_CLIP);
}

void draw_text_right(ID2D1DeviceContext* dc, IDWriteTextFormat* fmt, const std::wstring& text,
                     const D2D1_RECT_F& rect, ID2D1SolidColorBrush* brush) {
    if (!fmt || text.empty()) return;
    fmt->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
    dc->DrawTextW(text.c_str(), static_cast<UINT32>(text.size()), fmt, rect, brush,
                  D2D1_DRAW_TEXT_OPTIONS_CLIP);
}

} // namespace

PlayerOverlay::Palette PlayerOverlay::palette_for(const std::string& accent_key, bool dark) {
    Palette p{};
    p.dark = dark;
    if (dark) {
        p.surface = rgba(0x1B1B1F, 0.94f);
        p.paper = rgba(0x121215, 0.92f);
        p.ink = rgba(0xF4F5F8, 1.0f);
        p.muted = rgba(0xA0A3AD, 1.0f);
        p.outline = rgba(0xF2F3F7, 0.14f);
        p.online = rgba(0x82D3B0, 1.0f);
        p.danger = rgba(0xF28A9D, 1.0f);
        p.shadow = rgba(0x000000, 0.42f);
        if (accent_key == "blue") {
            p.accent = rgba(0x87B8F2, 1.0f);
            p.accent_soft = rgba(0x1E2936, 0.96f);
            p.on_accent = rgba(0x132236, 1.0f);
        } else if (accent_key == "yellow") {
            p.accent = rgba(0xECC16B, 1.0f);
            p.accent_soft = rgba(0x332B1D, 0.96f);
            p.on_accent = rgba(0x30230C, 1.0f);
        } else if (accent_key == "green") {
            p.accent = rgba(0x83CFA9, 1.0f);
            p.accent_soft = rgba(0x1D3027, 0.96f);
            p.on_accent = rgba(0x102B1F, 1.0f);
        } else if (accent_key == "mono") {
            p.accent = rgba(0xF2F3F7, 1.0f);
            p.accent_soft = rgba(0x292A32, 0.96f);
            p.on_accent = rgba(0x16161B, 1.0f);
        } else {
            p.accent = rgba(0xF2A2C3, 1.0f);
            p.accent_soft = rgba(0x33222B, 0.96f);
            p.on_accent = rgba(0x421629, 1.0f);
        }
    } else {
        p.surface = rgba(0xFFFFFF, 0.95f);
        p.paper = rgba(0xFAFAFB, 0.95f);
        p.ink = rgba(0x232429, 1.0f);
        p.muted = rgba(0x72757F, 1.0f);
        p.outline = rgba(0x1F2329, 0.12f);
        p.online = rgba(0x72C6A1, 1.0f);
        p.danger = rgba(0xD95B73, 1.0f);
        p.shadow = rgba(0x12141A, 0.24f);
        if (accent_key == "blue") {
            p.accent = rgba(0x6FA6E8, 1.0f);
            p.accent_soft = rgba(0xEFF6FF, 0.98f);
            p.on_accent = rgba(0x232429, 1.0f);
        } else if (accent_key == "yellow") {
            p.accent = rgba(0xE0AE52, 1.0f);
            p.accent_soft = rgba(0xFEF8EB, 0.98f);
            p.on_accent = rgba(0x232429, 1.0f);
        } else if (accent_key == "green") {
            p.accent = rgba(0x66BC95, 1.0f);
            p.accent_soft = rgba(0xEFF9F4, 0.98f);
            p.on_accent = rgba(0x232429, 1.0f);
        } else if (accent_key == "mono") {
            p.accent = rgba(0x222226, 1.0f);
            p.accent_soft = rgba(0xF1F2F4, 0.98f);
            p.on_accent = rgba(0xFFFFFF, 1.0f);
        } else {
            p.accent = rgba(0xE885AD, 1.0f);
            p.accent_soft = rgba(0xFEF2F7, 0.98f);
            p.on_accent = rgba(0x232429, 1.0f);
        }
    }
    return p;
}

void PlayerOverlay::set_theme(const std::string& accent_key, bool dark) {
    std::lock_guard<std::mutex> lock(mutex_);
    palette_ = palette_for(accent_key, dark);
}

void PlayerOverlay::set_actions(OverlayActions actions) {
    std::lock_guard<std::mutex> lock(mutex_);
    actions_ = std::move(actions);
}

void PlayerOverlay::update_state(const OverlayStateSnapshot& state) {
    std::lock_guard<std::mutex> lock(mutex_);
    const bool entering_relative = !state_.relative_mouse && state.relative_mouse;
    state_ = state;
    if (entering_relative) {
        expanded_ = false;
        open_menu_ = MenuKind::None;
        dragging_bar_ = false;
        dragging_volume_ = false;
        hovered_item_id_ = 0;
    }
}

void PlayerOverlay::show_toast(const std::string& utf8_message, int duration_ms) {
    std::lock_guard<std::mutex> lock(mutex_);
    toast_text_ = utf8_to_wide(utf8_message);
    toast_until_ = std::chrono::steady_clock::now() + std::chrono::milliseconds(duration_ms);
    toast_visible_ = !toast_text_.empty();
}

void PlayerOverlay::ensure_text_formats(IDWriteFactory* dwrite) {
    if (!dwrite || cached_dwrite_ == dwrite) return;
    cached_dwrite_ = dwrite;
    fmt_regular_.Reset();
    fmt_bold_.Reset();
    fmt_small_.Reset();
    fmt_mono_.Reset();

    auto make_fmt = [&](const wchar_t* family, DWRITE_FONT_WEIGHT weight, float size,
                        ComPtr<IDWriteTextFormat>& out) {
        if (SUCCEEDED(dwrite->CreateTextFormat(
                family, nullptr, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
                size, L"zh-CN", &out))) {
            out->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            out->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        }
    };
    make_fmt(L"Microsoft YaHei UI", DWRITE_FONT_WEIGHT_NORMAL, 12.5f, fmt_regular_);
    make_fmt(L"Microsoft YaHei UI", DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5f, fmt_bold_);
    make_fmt(L"Microsoft YaHei UI", DWRITE_FONT_WEIGHT_NORMAL, 11.2f, fmt_small_);
    make_fmt(L"Consolas", DWRITE_FONT_WEIGHT_SEMI_BOLD, 11.8f, fmt_mono_);
}

PlayerOverlay::Layout PlayerOverlay::compute_layout_locked(float w_dip, float h_dip) {
    Layout l{};
    const float clamped_w = std::max(1.0f, w_dip);
    const float inset = std::min(80.0f, clamped_w * 0.5f);
    const float center_x = std::clamp(clamped_w * handle_x_frac_, inset, clamped_w - inset);

    // Collapsed top handle pill.
    const float hw = handle_hovered_ ? 104.0f : 92.0f;
    const float hh = handle_hovered_ ? 16.0f : 13.0f;
    l.handle_rect = D2D1::RectF(center_x - hw * 0.5f, 0.0f, center_x + hw * 0.5f, hh);

    // Expanded pill toolbar.
    const float bar_h = 40.0f;
    const float bar_top = 10.0f;
    const float full_grip_w = 112.0f;
    const float perf_w = 96.0f;
    const float btn_w = 54.0f;
    const bool tiny = clamped_w < 192.0f;
    const float margin = tiny ? 2.0f : 8.0f;
    const float more_w = tiny ? std::clamp(clamped_w - 80.0f, 0.0f, 44.0f) : 50.0f;
    const float icon_w = 30.0f;
    const float gap = 4.0f;
    const float pad_x = tiny ? 4.0f : 10.0f;
    const float grip_gap = tiny ? 0.0f : 8.0f;
    const float group_gap = tiny ? 0.0f : 6.0f;
    const float full_total_w = pad_x * 2 + full_grip_w + grip_gap + perf_w + gap +
                               btn_w * 4.0f + gap * 4.0f + icon_w + (gap + group_gap) +
                               icon_w * 3.0f + gap * 2.0f;
    const float max_bar_w = clamped_w - margin * 2;

    struct BarEntry {
        int id;
        float w;
    };
    const BarEntry secondary[] = {
        {ID_PERF, perf_w},
        {ID_MENU_DISPLAY, btn_w},
        {ID_MENU_CONTROL, btn_w},
        {ID_MENU_SHORTCUTS, btn_w},
        {ID_MENU_AUDIO, btn_w},
        {ID_PIN, icon_w},
        {ID_MINIMIZE, icon_w},
    };

    const float item_top = bar_top + 5.0f;
    const float item_bot = bar_top + bar_h - 5.0f;

    if (full_total_w <= max_bar_w) {
        const float bar_w = full_total_w;
        float bar_left = center_x - bar_w * 0.5f;
        bar_left = std::clamp(bar_left, margin, clamped_w - bar_w - margin);
        l.bar_rect = D2D1::RectF(bar_left, bar_top, bar_left + bar_w, bar_top + bar_h);

        float x = bar_left + pad_x;
        l.grip_rect = D2D1::RectF(x, item_top, x + full_grip_w, item_bot);
        x += full_grip_w + grip_gap;

        auto add_bar = [&](int id, float w, bool danger = false) {
            l.bar_items.push_back(HitItem{D2D1::RectF(x, item_top, x + w, item_bot), id, danger});
            x += w + gap;
        };

        add_bar(ID_PERF, perf_w);
        add_bar(ID_MENU_DISPLAY, btn_w);
        add_bar(ID_MENU_CONTROL, btn_w);
        add_bar(ID_MENU_SHORTCUTS, btn_w);
        add_bar(ID_MENU_AUDIO, btn_w);
        add_bar(ID_PIN, icon_w);
        x += group_gap;
        add_bar(ID_MINIMIZE, icon_w);
        add_bar(ID_FULLSCREEN, icon_w);
        add_bar(ID_DISCONNECT, icon_w, true);
    } else {
        // Reserve right-side critical controls (Fullscreen + Disconnect) and a "More"
        // overflow button first, then place as many secondary controls as fit.
        float grip_w = full_grip_w;
        if (max_bar_w < 340.0f) {
            grip_w = tiny ? 0.0f : 24.0f;
            l.compact_grip = true;
        } else if (max_bar_w < 420.0f) {
            grip_w = 76.0f;
        }

        const float right_w = icon_w + gap + icon_w;
        const float fixed_w = pad_x * 2 + grip_w + grip_gap + more_w + (gap + group_gap) + right_w;
        const float middle_budget = std::max(0.0f, max_bar_w - fixed_w);

        std::vector<BarEntry> visible_secondary;
        float used_middle = 0.0f;
        bool overflowing = false;
        for (const auto& entry : secondary) {
            const float needed = entry.w + gap;
            if (!overflowing && used_middle + needed <= middle_budget + 0.01f) {
                visible_secondary.push_back(entry);
                used_middle += needed;
            } else {
                overflowing = true;
                l.overflow_ids.push_back(entry.id);
            }
        }

        const float bar_w = std::min(max_bar_w, fixed_w + used_middle);
        float bar_left = center_x - bar_w * 0.5f;
        bar_left = std::clamp(bar_left, margin, clamped_w - bar_w - margin);
        l.bar_rect = D2D1::RectF(bar_left, bar_top, bar_left + bar_w, bar_top + bar_h);

        float x = bar_left + pad_x;
        l.grip_rect = D2D1::RectF(x, item_top, x + grip_w, item_bot);
        x += grip_w + grip_gap;

        for (const auto& entry : visible_secondary) {
            l.bar_items.push_back(HitItem{D2D1::RectF(x, item_top, x + entry.w, item_bot), entry.id, false});
            x += entry.w + gap;
        }

        if (!l.overflow_ids.empty()) {
            l.bar_items.push_back(HitItem{D2D1::RectF(x, item_top, x + more_w, item_bot), ID_MENU_MORE, false});
        }

        const float disc_left = l.bar_rect.right - pad_x - icon_w;
        const float full_left = disc_left - gap - icon_w;
        l.bar_items.push_back(HitItem{D2D1::RectF(full_left, item_top, full_left + icon_w, item_bot), ID_FULLSCREEN, false});
        l.bar_items.push_back(HitItem{D2D1::RectF(disc_left, item_top, disc_left + icon_w, item_bot), ID_DISCONNECT, true});
    }

    // Dropdown panel anchored under active menu button.
    // A resize can remove the overflow button while its menu is open.
    // Drop the hidden menu so it cannot block auto-hide or reappear later.
    if (open_menu_ == MenuKind::More && l.overflow_ids.empty()) {
        open_menu_ = MenuKind::None;
        if (!pointer_inside_overlay_ && !has_hover_out_) {
            has_hover_out_ = true;
            last_hover_out_ = std::chrono::steady_clock::now();
        }
    }
    if (expanded_ && open_menu_ != MenuKind::None) {
        int anchor_id = ID_MENU_DISPLAY;
        float menu_w = 228.0f;
        float menu_h = 180.0f;
        switch (open_menu_) {
            case MenuKind::Display:
                anchor_id = ID_MENU_DISPLAY;
                menu_w = 224.0f;
                menu_h = 204.0f;
                break;
            case MenuKind::Control:
                anchor_id = ID_MENU_CONTROL;
                menu_w = 252.0f;
                menu_h = 201.0f;
                break;
            case MenuKind::Shortcuts:
                anchor_id = ID_MENU_SHORTCUTS;
                menu_w = 264.0f;
                menu_h = 148.0f;
                break;
            case MenuKind::Audio:
                anchor_id = ID_MENU_AUDIO;
                menu_w = 236.0f;
                menu_h = 108.0f;
                break;
            case MenuKind::More:
                anchor_id = ID_MENU_MORE;
                menu_w = 220.0f;
                menu_h = 38.0f + static_cast<float>(l.overflow_ids.size()) * 35.0f;
                break;
            case MenuKind::None:
                break;
        }
        float anchor_cx = (l.bar_rect.left + l.bar_rect.right) * 0.5f;
        bool anchored = false;
        for (const auto& item : l.bar_items) {
            if (item.id == anchor_id) {
                anchor_cx = (item.rect.left + item.rect.right) * 0.5f;
                anchored = true;
                break;
            }
        }
        if (!anchored) {
            for (const auto& item : l.bar_items) {
                if (item.id == ID_MENU_MORE) {
                    anchor_cx = (item.rect.left + item.rect.right) * 0.5f;
                    break;
                }
            }
        }
        menu_w = std::min(menu_w, clamped_w - 16.0f);
        float ml = anchor_cx - menu_w * 0.5f;
        ml = std::max(8.0f, std::min(clamped_w - menu_w - 8.0f, ml));
        const float mt = l.bar_rect.bottom + 8.0f;
        l.menu_rect = D2D1::RectF(ml, mt, ml + menu_w, std::min(h_dip - 8.0f, mt + menu_h));

        const float inner_l = l.menu_rect.left + 10.0f;
        const float inner_r = l.menu_rect.right - 10.0f;
        float my = l.menu_rect.top + 10.0f;

        if (open_menu_ == MenuKind::Display) {
            my += 18.0f; // section title
            const float rh = 30.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_SCALE_FIT, false});
            my += rh + 3.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_SCALE_FILL, false});
            my += rh + 3.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_SCALE_ORIG, false});
            my += rh + 10.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_TOGGLE_FULLSCREEN, false});
            my += rh + 3.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_TOGGLE_HUD, false});
        } else if (open_menu_ == MenuKind::Control) {
            my += 18.0f;
            const float rh = 32.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_MOUSE_ABS, false});
            my += rh + 3.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_MOUSE_REL, false});
            my += rh + 10.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_TOGGLE_SYSKEYS, false});
            my += rh + 3.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_TOGGLE_LOCAL_IME, false});
        } else if (open_menu_ == MenuKind::Shortcuts) {
            my += 18.0f;
            const float cw = (inner_r - inner_l - 6.0f) * 0.5f;
            const float ch = 32.0f;
            const int ids[6] = {
                ID_KEY_RUN, ID_KEY_TASKMGR,
                ID_KEY_LOCK, ID_KEY_DESKTOP,
                ID_KEY_ALTTAB, ID_KEY_SCREENSHOT,
            };
            for (int i = 0; i < 6; ++i) {
                const int col = i % 2;
                const int row = i / 2;
                const float cl = inner_l + col * (cw + 6.0f);
                const float ct = my + row * (ch + 6.0f);
                l.menu_items.push_back({D2D1::RectF(cl, ct, cl + cw, ct + ch), ids[i], false});
            }
        } else if (open_menu_ == MenuKind::Audio) {
            const float rh = 32.0f;
            l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), ID_AUDIO_MUTE, false});
            my += rh + 24.0f;
            l.volume_track_rect = D2D1::RectF(inner_l + 6.0f, my, inner_r - 6.0f, my + 24.0f);
        } else if (open_menu_ == MenuKind::More) {
            // In short split-screen windows, distribute the rows inside the
            // actual panel instead of clipping the bottom actions off-screen.
            const float available = l.menu_rect.bottom - mt;
            l.compact_more = available < menu_h;
            my = mt + (l.compact_more ? 4.0f : 28.0f);
            const float pitch = l.compact_more
                ? std::max(0.0f, available - 8.0f) / static_cast<float>(l.overflow_ids.size())
                : 35.0f;
            const float rh = std::max(0.0f, pitch - (l.compact_more ? 1.0f : 3.0f));
            for (int bar_id : l.overflow_ids) {
                const int more_id = more_item_id_for(bar_id);
                if (more_id != 0) {
                    l.menu_items.push_back({D2D1::RectF(inner_l, my, inner_r, my + rh), more_id, false});
                    my += pitch;
                }
            }
        }
    }

    return l;
}

void PlayerOverlay::apply_volume_from_x_locked(float x_dip, const D2D1_RECT_F& track, float& out_vol) {
    const float w = std::max(1.0f, track.right - track.left);
    const float t = std::max(0.0f, std::min(1.0f, (x_dip - track.left) / w));
    state_.audio_volume = t;
    if (t > 0.01f && state_.audio_muted) {
        state_.audio_muted = false;
    }
    out_vol = t;
}

bool PlayerOverlay::on_mouse_move(int px, int py, int client_w, int client_h, float dpi_scale,
                                  bool& needs_redraw) {
    needs_redraw = false;
    float new_vol = -1.0f;
    std::function<void(float)> vol_cb;
    std::function<void(bool)> mute_cb;
    bool unmute_triggered = false;

    {
        std::lock_guard<std::mutex> lock(mutex_);
        if (state_.relative_mouse) {
            return false;
        }
        const float scale = std::max(0.5f, dpi_scale);
        const float x = static_cast<float>(px) / scale;
        const float y = static_cast<float>(py) / scale;
        const float w_dip = static_cast<float>(client_w) / scale;
        const float h_dip = static_cast<float>(client_h) / scale;

        if (dragging_bar_) {
            const float dx = x - drag_start_x_dip_;
            const float next = std::max(0.15f, std::min(0.85f, drag_start_frac_ + dx / std::max(1.0f, w_dip)));
            if (std::fabs(next - handle_x_frac_) > 0.0005f) {
                handle_x_frac_ = next;
                needs_redraw = true;
            }
            return true;
        }

        const Layout l = compute_layout_locked(w_dip, h_dip);

        if (dragging_volume_ && open_menu_ == MenuKind::Audio) {
            const bool was_muted = state_.audio_muted;
            apply_volume_from_x_locked(x, l.volume_track_rect, new_vol);
            vol_cb = actions_.set_audio_volume;
            if (was_muted && !state_.audio_muted) {
                unmute_triggered = true;
                mute_cb = actions_.set_audio_muted;
            }
            needs_redraw = true;
        } else {
            const bool prev_expanded = expanded_;
            const bool prev_handle_hover = handle_hovered_;
            const int prev_hover_id = hovered_item_id_;

            // Generous top trigger zone above handle when collapsed.
            const D2D1_RECT_F trigger_zone = D2D1::RectF(
                l.handle_rect.left - 12.0f, 0.0f, l.handle_rect.right + 12.0f, l.handle_rect.bottom + 8.0f);

            bool inside = false;
            if (!expanded_) {
                handle_hovered_ = rect_contains(trigger_zone, x, y);
                if (handle_hovered_) {
                    expanded_ = true;
                    inside = true;
                    has_hover_out_ = false;
                }
            } else {
                const D2D1_RECT_F bar_hover_zone = D2D1::RectF(
                    l.bar_rect.left - 10.0f, 0.0f, l.bar_rect.right + 10.0f, l.bar_rect.bottom + 10.0f);
                const bool in_bar = rect_contains(bar_hover_zone, x, y);
                const bool menu_open = (open_menu_ != MenuKind::None) && (l.menu_rect.right > l.menu_rect.left);
                const bool in_menu = menu_open && rect_contains(l.menu_rect, x, y);
                inside = in_bar || in_menu;
                handle_hovered_ = false;

                int hit_id = 0;
                for (const auto& item : l.bar_items) {
                    if (rect_contains(item.rect, x, y)) {
                        hit_id = item.id;
                        break;
                    }
                }
                if (hit_id == 0 && menu_open) {
                    for (const auto& item : l.menu_items) {
                        if (rect_contains(item.rect, x, y)) {
                            hit_id = item.id;
                            break;
                        }
                    }
                }
                hovered_item_id_ = hit_id;

                if (inside) {
                    has_hover_out_ = false;
                } else if (!has_hover_out_) {
                    has_hover_out_ = true;
                    last_hover_out_ = std::chrono::steady_clock::now();
                }
            }

            pointer_inside_overlay_ = inside;
            if (prev_expanded != expanded_ || prev_handle_hover != handle_hovered_ ||
                prev_hover_id != hovered_item_id_) {
                needs_redraw = true;
            }
            return inside;
        }
    }

    if (unmute_triggered && mute_cb) mute_cb(false);
    if (new_vol >= 0.0f && vol_cb) vol_cb(new_vol);
    return true;
}

bool PlayerOverlay::on_mouse_down(int px, int py, int client_w, int client_h, float dpi_scale,
                                  bool& needs_redraw) {
    needs_redraw = false;
    std::function<void()> deferred;
    float new_vol = -1.0f;
    std::function<void(float)> vol_cb;
    std::function<void(bool)> mute_cb;
    bool unmute_triggered = false;
    bool consumed = false;

    {
        std::lock_guard<std::mutex> lock(mutex_);
        if (state_.relative_mouse) {
            return false;
        }
        const float scale = std::max(0.5f, dpi_scale);
        const float x = static_cast<float>(px) / scale;
        const float y = static_cast<float>(py) / scale;
        const float w_dip = static_cast<float>(client_w) / scale;
        const float h_dip = static_cast<float>(client_h) / scale;
        const Layout l = compute_layout_locked(w_dip, h_dip);

        if (!expanded_) {
            if (rect_contains(l.handle_rect, x, y)) {
                expanded_ = true;
                has_hover_out_ = false;
                needs_redraw = true;
                return true;
            }
            return false;
        }

        if (l.grip_rect.right > l.grip_rect.left && rect_contains(l.grip_rect, x, y)) {
            dragging_bar_ = true;
            drag_start_x_dip_ = x;
            drag_start_frac_ = handle_x_frac_;
            open_menu_ = MenuKind::None;
            needs_redraw = true;
            return true;
        }

        for (const auto& item : l.bar_items) {
            if (rect_contains(item.rect, x, y)) {
                dispatch_hit_locked(item.id, deferred);
                needs_redraw = true;
                consumed = true;
                break;
            }
        }

        if (!consumed && open_menu_ != MenuKind::None && l.menu_rect.right > l.menu_rect.left) {
            if (open_menu_ == MenuKind::Audio && rect_contains(l.volume_track_rect, x, y)) {
                dragging_volume_ = true;
                const bool was_muted = state_.audio_muted;
                apply_volume_from_x_locked(x, l.volume_track_rect, new_vol);
                vol_cb = actions_.set_audio_volume;
                if (was_muted && !state_.audio_muted) {
                    unmute_triggered = true;
                    mute_cb = actions_.set_audio_muted;
                }
                needs_redraw = true;
                consumed = true;
            } else {
                for (const auto& item : l.menu_items) {
                    if (rect_contains(item.rect, x, y)) {
                        dispatch_hit_locked(item.id, deferred);
                        needs_redraw = true;
                        consumed = true;
                        break;
                    }
                }
                if (!consumed && rect_contains(l.menu_rect, x, y)) {
                    consumed = true;
                }
            }
        }

        if (!consumed && rect_contains(l.bar_rect, x, y)) {
            consumed = true;
        }

        // Clicking outside an open dropdown dismisses the dropdown.
        if (!consumed && open_menu_ != MenuKind::None && l.menu_rect.right > l.menu_rect.left) {
            open_menu_ = MenuKind::None;
            if (!pinned_) {
                expanded_ = false;
            }
            needs_redraw = true;
            consumed = true;
        }
    }

    if (unmute_triggered && mute_cb) mute_cb(false);
    if (new_vol >= 0.0f && vol_cb) vol_cb(new_vol);
    if (deferred) deferred();
    return consumed;
}

bool PlayerOverlay::on_mouse_up(int, int, int, int, float, bool& needs_redraw) {
    needs_redraw = false;
    std::lock_guard<std::mutex> lock(mutex_);
    if (dragging_bar_ || dragging_volume_) {
        dragging_bar_ = false;
        dragging_volume_ = false;
        needs_redraw = true;
        return true;
    }
    return false;
}

void PlayerOverlay::on_mouse_leave(bool& needs_redraw) {
    needs_redraw = false;
    std::lock_guard<std::mutex> lock(mutex_);
    pointer_inside_overlay_ = false;
    handle_hovered_ = false;
    hovered_item_id_ = 0;
    if (expanded_ && !pinned_ && open_menu_ == MenuKind::None) {
        has_hover_out_ = true;
        last_hover_out_ = std::chrono::steady_clock::now();
    }
    needs_redraw = true;
}

bool PlayerOverlay::tick() {
    std::lock_guard<std::mutex> lock(mutex_);
    bool redraw = false;
    const auto now = std::chrono::steady_clock::now();
    if (toast_visible_ && now >= toast_until_) {
        toast_visible_ = false;
        toast_text_.clear();
        redraw = true;
    }
    if (expanded_ && !pinned_ && !dragging_bar_ && !dragging_volume_ &&
        open_menu_ == MenuKind::None && !pointer_inside_overlay_ && has_hover_out_) {
        if (now - last_hover_out_ >= std::chrono::milliseconds(850)) {
            expanded_ = false;
            hovered_item_id_ = 0;
            has_hover_out_ = false;
            redraw = true;
        }
    }
    if (state_.show_stats_hud || expanded_) {
        redraw = true;
    }
    return redraw;
}

void PlayerOverlay::dispatch_hit_locked(int id, std::function<void()>& deferred) {
    switch (id) {
        case ID_PERF: {
            const bool next = !state_.show_stats_hud;
            state_.show_stats_hud = next;
            if (actions_.set_show_stats_hud) {
                deferred = [cb = actions_.set_show_stats_hud, next] { cb(next); };
            }
            break;
        }
        case ID_MENU_DISPLAY:
            open_menu_ = (open_menu_ == MenuKind::Display) ? MenuKind::None : MenuKind::Display;
            break;
        case ID_MENU_CONTROL:
            open_menu_ = (open_menu_ == MenuKind::Control) ? MenuKind::None : MenuKind::Control;
            break;
        case ID_MENU_SHORTCUTS:
            open_menu_ = (open_menu_ == MenuKind::Shortcuts) ? MenuKind::None : MenuKind::Shortcuts;
            break;
        case ID_MENU_AUDIO:
            open_menu_ = (open_menu_ == MenuKind::Audio) ? MenuKind::None : MenuKind::Audio;
            break;
        case ID_MENU_MORE:
            open_menu_ = (open_menu_ == MenuKind::More) ? MenuKind::None : MenuKind::More;
            break;
        case ID_MORE_PERF: {
            open_menu_ = MenuKind::None;
            const bool next = !state_.show_stats_hud;
            state_.show_stats_hud = next;
            if (actions_.set_show_stats_hud) {
                deferred = [cb = actions_.set_show_stats_hud, next] { cb(next); };
            }
            break;
        }
        case ID_MORE_DISPLAY:
            open_menu_ = MenuKind::Display;
            break;
        case ID_MORE_CONTROL:
            open_menu_ = MenuKind::Control;
            break;
        case ID_MORE_SHORTCUTS:
            open_menu_ = MenuKind::Shortcuts;
            break;
        case ID_MORE_AUDIO:
            open_menu_ = MenuKind::Audio;
            break;
        case ID_MORE_PIN:
            open_menu_ = MenuKind::None;
            pinned_ = !pinned_;
            toast_text_ = pinned_ ? L"已固定顶部控制栏" : L"已恢复顶部控制栏自动收起";
            toast_until_ = std::chrono::steady_clock::now() + std::chrono::milliseconds(1600);
            toast_visible_ = true;
            break;
        case ID_MORE_MINIMIZE:
            open_menu_ = MenuKind::None;
            if (actions_.minimize_window) deferred = actions_.minimize_window;
            break;
        case ID_PIN:
            pinned_ = !pinned_;
            toast_text_ = pinned_ ? L"已固定顶部控制栏" : L"已恢复顶部控制栏自动收起";
            toast_until_ = std::chrono::steady_clock::now() + std::chrono::milliseconds(1600);
            toast_visible_ = true;
            break;
        case ID_MINIMIZE:
            open_menu_ = MenuKind::None;
            if (actions_.minimize_window) deferred = actions_.minimize_window;
            break;
        case ID_FULLSCREEN:
        case ID_TOGGLE_FULLSCREEN:
            open_menu_ = MenuKind::None;
            if (actions_.toggle_fullscreen) deferred = actions_.toggle_fullscreen;
            break;
        case ID_DISCONNECT:
            open_menu_ = MenuKind::None;
            if (actions_.disconnect) deferred = actions_.disconnect;
            break;
        case ID_SCALE_FIT:
            open_menu_ = MenuKind::None;
            state_.scale_mode = ScaleMode::Fit;
            if (actions_.set_scale_mode) {
                deferred = [cb = actions_.set_scale_mode] { cb(ScaleMode::Fit); };
            }
            break;
        case ID_SCALE_FILL:
            open_menu_ = MenuKind::None;
            state_.scale_mode = ScaleMode::Fill;
            if (actions_.set_scale_mode) {
                deferred = [cb = actions_.set_scale_mode] { cb(ScaleMode::Fill); };
            }
            break;
        case ID_SCALE_ORIG:
            open_menu_ = MenuKind::None;
            state_.scale_mode = ScaleMode::Original;
            if (actions_.set_scale_mode) {
                deferred = [cb = actions_.set_scale_mode] { cb(ScaleMode::Original); };
            }
            break;
        case ID_TOGGLE_HUD: {
            const bool next = !state_.show_stats_hud;
            state_.show_stats_hud = next;
            if (actions_.set_show_stats_hud) {
                deferred = [cb = actions_.set_show_stats_hud, next] { cb(next); };
            }
            break;
        }
        case ID_MOUSE_ABS:
            open_menu_ = MenuKind::None;
            if (actions_.set_relative_mouse) {
                deferred = [cb = actions_.set_relative_mouse] { cb(false); };
            }
            break;
        case ID_MOUSE_REL:
            open_menu_ = MenuKind::None;
            expanded_ = false;
            if (actions_.set_relative_mouse) {
                deferred = [cb = actions_.set_relative_mouse] { cb(true); };
            }
            break;
        case ID_TOGGLE_LOCAL_IME:
            if (actions_.set_local_ime) {
                deferred = [cb = actions_.set_local_ime, next = !state_.local_ime] { cb(next); };
            }
            break;
        case ID_TOGGLE_SYSKEYS: {
            const bool next = !state_.capture_system_keys;
            state_.capture_system_keys = next;
            if (actions_.set_capture_system_keys) {
                deferred = [cb = actions_.set_capture_system_keys, next] { cb(next); };
            }
            break;
        }
        case ID_KEY_RUN:
        case ID_KEY_TASKMGR:
        case ID_KEY_LOCK:
        case ID_KEY_DESKTOP:
        case ID_KEY_ALTTAB:
        case ID_KEY_SCREENSHOT: {
            open_menu_ = MenuKind::None;
            if (!pinned_) expanded_ = false;
            ShortcutCombo combo = ShortcutCombo::Run;
            if (id == ID_KEY_TASKMGR) combo = ShortcutCombo::TaskManager;
            else if (id == ID_KEY_LOCK) combo = ShortcutCombo::LockScreen;
            else if (id == ID_KEY_DESKTOP) combo = ShortcutCombo::ShowDesktop;
            else if (id == ID_KEY_ALTTAB) combo = ShortcutCombo::AltTab;
            else if (id == ID_KEY_SCREENSHOT) combo = ShortcutCombo::Screenshot;
            if (actions_.send_shortcut) {
                deferred = [cb = actions_.send_shortcut, combo] { cb(combo); };
            }
            break;
        }
        case ID_AUDIO_MUTE: {
            const bool next = !state_.audio_muted;
            state_.audio_muted = next;
            if (actions_.set_audio_muted) {
                deferred = [cb = actions_.set_audio_muted, next] { cb(next); };
            }
            break;
        }
        default:
            break;
    }
}

void PlayerOverlay::render(ID2D1DeviceContext* dc, IDWriteFactory* dwrite,
                           int client_w, int client_h, float dpi_scale) {
    if (!dc || !dwrite || client_w <= 0 || client_h <= 0) return;

    std::lock_guard<std::mutex> lock(mutex_);
    ensure_text_formats(dwrite);
    dc->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    dc->SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    ComPtr<ID2D1SolidColorBrush> brush;
    if (FAILED(dc->CreateSolidColorBrush(palette_.surface, &brush))) return;

    const float scale = std::max(0.5f, dpi_scale);
    const float w_dip = static_cast<float>(client_w) / scale;
    const float h_dip = static_cast<float>(client_h) / scale;
    const Layout l = compute_layout_locked(w_dip, h_dip);

    // 1. Corner Performance HUD (top-left, click-through).
    if (state_.show_stats_hud) {
        wchar_t hud_buf[192]{};
        const std::wstring route = state_.route_label.empty() ? L"直连" : utf8_to_wide(state_.route_label);
        const std::wstring codec = state_.codec_name.empty() ? L"H.264" : utf8_to_wide(state_.codec_name);
        const wchar_t* dec_mode = state_.hw_decoder ? L"硬解" : L"软解";
        const double mbps = static_cast<double>(state_.bitrate_kbps) / 1000.0;
        if (state_.rtt_ms >= 0) {
            std::swprintf(hud_buf, 192, L"%ls  ·  %d ms  ·  %d FPS  ·  %.1f Mbps  ·  %ls %ls",
                          route.c_str(), state_.rtt_ms, state_.rendered_fps, mbps,
                          codec.c_str(), dec_mode);
        } else {
            std::swprintf(hud_buf, 192, L"%ls  ·  -- ms  ·  %d FPS  ·  %.1f Mbps  ·  %ls %ls",
                          route.c_str(), state_.rendered_fps, mbps, codec.c_str(), dec_mode);
        }
        const std::wstring hud_text(hud_buf);
        const float hud_w = std::min(w_dip - 28.0f, std::max(270.0f, static_cast<float>(hud_text.size()) * 7.2f + 34.0f));
        const D2D1_RECT_F hud_r = D2D1::RectF(14.0f, 14.0f, 14.0f + hud_w, 42.0f);
        draw_shadow_round_rect(dc, hud_r, 14.0f, palette_.shadow, brush.Get());
        brush->SetColor(with_alpha(palette_.surface, 0.88f));
        dc->FillRoundedRectangle(D2D1::RoundedRect(hud_r, 14.0f, 14.0f), brush.Get());
        brush->SetColor(palette_.outline);
        dc->DrawRoundedRectangle(D2D1::RoundedRect(hud_r, 14.0f, 14.0f), brush.Get(), 1.0f);

        const bool high_rtt = state_.rtt_ms >= 80;
        brush->SetColor(high_rtt ? palette_.danger : palette_.online);
        dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(hud_r.left + 13.0f, (hud_r.top + hud_r.bottom) * 0.5f), 4.0f, 4.0f), brush.Get());

        brush->SetColor(high_rtt ? palette_.danger : palette_.ink);
        draw_text_left(dc, fmt_small_.Get(), hud_text,
                       D2D1::RectF(hud_r.left + 23.0f, hud_r.top, hud_r.right - 10.0f, hud_r.bottom),
                       brush.Get());
    }

    // 2. Top Floating Handle / Expanded Pill Bar (hidden during relative game mouse).
    if (!state_.relative_mouse) {
        if (!expanded_) {
            const D2D1_RECT_F& hr = l.handle_rect;
            const float rad = 9.0f;
            brush->SetColor(with_alpha(palette_.surface, handle_hovered_ ? 0.94f : 0.72f));
            dc->FillRoundedRectangle(D2D1::RoundedRect(D2D1::RectF(hr.left, -rad, hr.right, hr.bottom), rad, rad),
                                     brush.Get());
            brush->SetColor(palette_.outline);
            dc->DrawRoundedRectangle(D2D1::RoundedRect(D2D1::RectF(hr.left, -rad, hr.right, hr.bottom), rad, rad),
                                     brush.Get(), 1.0f);
            // FlashLink signature accent capsule grip.
            const float cx = (hr.left + hr.right) * 0.5f;
            const float cy = hr.bottom - 5.5f;
            brush->SetColor(palette_.accent);
            dc->FillRoundedRectangle(
                D2D1::RoundedRect(D2D1::RectF(cx - 18.0f, cy - 1.8f, cx + 18.0f, cy + 1.8f), 2.0f, 2.0f),
                brush.Get());
        } else {
            // Pill bar container.
            const float bar_rad = 20.0f;
            draw_shadow_round_rect(dc, l.bar_rect, bar_rad, palette_.shadow, brush.Get());
            brush->SetColor(palette_.surface);
            dc->FillRoundedRectangle(D2D1::RoundedRect(l.bar_rect, bar_rad, bar_rad), brush.Get());
            brush->SetColor(palette_.outline);
            dc->DrawRoundedRectangle(D2D1::RoundedRect(l.bar_rect, bar_rad, bar_rad), brush.Get(), 1.0f);

            // Brand badge + host name (draggable grip).
            if (l.grip_rect.right > l.grip_rect.left) {
                const float gy = (l.grip_rect.top + l.grip_rect.bottom) * 0.5f;
                brush->SetColor(palette_.accent);
                dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(l.grip_rect.left + 12.0f, gy), 9.5f, 9.5f), brush.Get());
                brush->SetColor(palette_.on_accent);
                draw_lightning(dc, l.grip_rect.left + 12.0f, gy, 10.0f, brush.Get());

                if (!l.compact_grip) {
                    brush->SetColor(palette_.ink);
                    const size_t max_chars = (l.grip_rect.right - l.grip_rect.left) < 90.0f ? 4 : 9;
                    const std::wstring host_w = truncate_wide(
                        state_.host_name.empty() ? L"远程电脑" : utf8_to_wide(state_.host_name), max_chars);
                    draw_text_left(dc, fmt_bold_.Get(), host_w,
                                   D2D1::RectF(l.grip_rect.left + 26.0f, l.grip_rect.top, l.grip_rect.right, l.grip_rect.bottom),
                                   brush.Get());
                }

                // Subtle divider after grip.
                brush->SetColor(palette_.outline);
                dc->DrawLine(D2D1::Point2F(l.grip_rect.right + 3.0f, l.bar_rect.top + 10.0f),
                             D2D1::Point2F(l.grip_rect.right + 3.0f, l.bar_rect.bottom - 10.0f),
                             brush.Get(), 1.0f);
            }

            // Toolbar buttons.
            for (const auto& item : l.bar_items) {
                const bool hovered = (hovered_item_id_ == item.id);
                bool active = false;
                if (item.id == ID_PERF) active = state_.show_stats_hud;
                else if (item.id == ID_MENU_DISPLAY) active = (open_menu_ == MenuKind::Display);
                else if (item.id == ID_MENU_CONTROL) active = (open_menu_ == MenuKind::Control);
                else if (item.id == ID_MENU_SHORTCUTS) active = (open_menu_ == MenuKind::Shortcuts);
                else if (item.id == ID_MENU_AUDIO) active = (open_menu_ == MenuKind::Audio) || state_.audio_muted;
                else if (item.id == ID_MENU_MORE) {
                    active = (open_menu_ == MenuKind::More) ||
                             (open_menu_ == MenuKind::Display &&
                              std::find(l.overflow_ids.begin(), l.overflow_ids.end(), ID_MENU_DISPLAY) != l.overflow_ids.end()) ||
                             (open_menu_ == MenuKind::Control &&
                              std::find(l.overflow_ids.begin(), l.overflow_ids.end(), ID_MENU_CONTROL) != l.overflow_ids.end()) ||
                             (open_menu_ == MenuKind::Shortcuts &&
                              std::find(l.overflow_ids.begin(), l.overflow_ids.end(), ID_MENU_SHORTCUTS) != l.overflow_ids.end()) ||
                             (open_menu_ == MenuKind::Audio &&
                              std::find(l.overflow_ids.begin(), l.overflow_ids.end(), ID_MENU_AUDIO) != l.overflow_ids.end());
                }
                else if (item.id == ID_PIN) active = pinned_;

                const float irad = 14.0f;
                if (item.is_danger && hovered) {
                    brush->SetColor(with_alpha(palette_.danger, 0.22f));
                    dc->FillRoundedRectangle(D2D1::RoundedRect(item.rect, irad, irad), brush.Get());
                } else if (active) {
                    brush->SetColor(palette_.accent_soft);
                    dc->FillRoundedRectangle(D2D1::RoundedRect(item.rect, irad, irad), brush.Get());
                    brush->SetColor(with_alpha(palette_.accent, 0.45f));
                    dc->DrawRoundedRectangle(D2D1::RoundedRect(item.rect, irad, irad), brush.Get(), 1.0f);
                } else if (hovered) {
                    brush->SetColor(with_alpha(palette_.ink, palette_.dark ? 0.10f : 0.06f));
                    dc->FillRoundedRectangle(D2D1::RoundedRect(item.rect, irad, irad), brush.Get());
                }

                if (item.id == ID_PERF) {
                    const bool high_rtt = state_.rtt_ms >= 80;
                    brush->SetColor(high_rtt ? palette_.danger : palette_.online);
                    const float py = (item.rect.top + item.rect.bottom) * 0.5f;
                    dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(item.rect.left + 10.0f, py), 3.3f, 3.3f), brush.Get());
                    wchar_t buf[32]{};
                    if (state_.rtt_ms >= 0) {
                        std::swprintf(buf, 32, L"%dms %dfps", state_.rtt_ms, state_.rendered_fps);
                    } else {
                        std::swprintf(buf, 32, L"--ms %dfps", state_.rendered_fps);
                    }
                    brush->SetColor(high_rtt ? palette_.danger : palette_.ink);
                    draw_text_left(dc, fmt_mono_.Get(), buf,
                                   D2D1::RectF(item.rect.left + 17.0f, item.rect.top, item.rect.right - 4.0f, item.rect.bottom),
                                   brush.Get());
                } else if (item.id == ID_MENU_DISPLAY) {
                    brush->SetColor(active ? palette_.accent : palette_.ink);
                    draw_text_centered(dc, fmt_regular_.Get(), L"画面", item.rect, brush.Get());
                } else if (item.id == ID_MENU_CONTROL) {
                    brush->SetColor(active ? palette_.accent : palette_.ink);
                    draw_text_centered(dc, fmt_regular_.Get(), L"操控", item.rect, brush.Get());
                } else if (item.id == ID_MENU_SHORTCUTS) {
                    brush->SetColor(active ? palette_.accent : palette_.ink);
                    draw_text_centered(dc, fmt_regular_.Get(), L"组合键", item.rect, brush.Get());
                } else if (item.id == ID_MENU_AUDIO) {
                    brush->SetColor(state_.audio_muted ? palette_.danger : (active ? palette_.accent : palette_.ink));
                    draw_text_centered(dc, fmt_regular_.Get(), state_.audio_muted ? L"已静音" : L"声音", item.rect, brush.Get());
                } else if (item.id == ID_MENU_MORE) {
                    brush->SetColor(active ? palette_.accent : palette_.ink);
                    draw_text_centered(dc, fmt_regular_.Get(), L"更多", item.rect, brush.Get());
                } else if (item.id == ID_PIN) {
                    brush->SetColor(pinned_ ? palette_.accent : palette_.muted);
                    draw_pin_icon(dc, item.rect, pinned_, brush.Get());
                } else if (item.id == ID_MINIMIZE) {
                    brush->SetColor(palette_.ink);
                    draw_minimize_icon(dc, item.rect, brush.Get());
                } else if (item.id == ID_FULLSCREEN) {
                    brush->SetColor(palette_.ink);
                    draw_fullscreen_icon(dc, item.rect, state_.fullscreen, brush.Get());
                } else if (item.id == ID_DISCONNECT) {
                    brush->SetColor(hovered ? palette_.danger : palette_.muted);
                    draw_close_icon(dc, item.rect, brush.Get());
                }
            }

            // 3. Open Dropdown Menu Panel.
            if (open_menu_ != MenuKind::None) {
                const float mrad = 14.0f;
                draw_shadow_round_rect(dc, l.menu_rect, mrad, palette_.shadow, brush.Get());
                brush->SetColor(palette_.surface);
                dc->FillRoundedRectangle(D2D1::RoundedRect(l.menu_rect, mrad, mrad), brush.Get());
                brush->SetColor(palette_.outline);
                dc->DrawRoundedRectangle(D2D1::RoundedRect(l.menu_rect, mrad, mrad), brush.Get(), 1.0f);

                const float inner_l = l.menu_rect.left + 12.0f;
                const float inner_r = l.menu_rect.right - 12.0f;
                const float title_top = l.menu_rect.top + 8.0f;

                auto draw_row = [&](const HitItem& hi, const std::wstring& label,
                                    const std::wstring& badge, bool selected) {
                    const bool hov = (hovered_item_id_ == hi.id);
                    if (selected) {
                        brush->SetColor(palette_.accent_soft);
                        dc->FillRoundedRectangle(D2D1::RoundedRect(hi.rect, 9.0f, 9.0f), brush.Get());
                    } else if (hov) {
                        brush->SetColor(with_alpha(palette_.ink, palette_.dark ? 0.09f : 0.05f));
                        dc->FillRoundedRectangle(D2D1::RoundedRect(hi.rect, 9.0f, 9.0f), brush.Get());
                    }
                    // At tiny widths give the label the entire row; the
                    // highlighted background still indicates selected items.
                    if (hi.rect.right - hi.rect.left < 170.0f) {
                        brush->SetColor(selected ? palette_.accent : palette_.ink);
                        draw_text_centered(dc, fmt_small_.Get(), label, hi.rect, brush.Get());
                        return;
                    }
                    const float cy = (hi.rect.top + hi.rect.bottom) * 0.5f;
                    if (selected) {
                        brush->SetColor(palette_.accent);
                        dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(hi.rect.left + 11.0f, cy), 3.6f, 3.6f), brush.Get());
                    }
                    brush->SetColor(selected ? palette_.ink : palette_.ink);
                    draw_text_left(dc, selected ? fmt_bold_.Get() : fmt_regular_.Get(), label,
                                   D2D1::RectF(hi.rect.left + 22.0f, hi.rect.top, hi.rect.right - 56.0f, hi.rect.bottom),
                                   brush.Get());
                    if (!badge.empty()) {
                        brush->SetColor(selected ? palette_.accent : palette_.muted);
                        draw_text_right(dc, fmt_small_.Get(), badge,
                                        D2D1::RectF(hi.rect.left + 10.0f, hi.rect.top, hi.rect.right - 10.0f, hi.rect.bottom),
                                        brush.Get());
                    }
                };

                if (open_menu_ == MenuKind::Display) {
                    brush->SetColor(palette_.muted);
                    draw_text_left(dc, fmt_small_.Get(), L"画面缩放与视图",
                                   D2D1::RectF(inner_l, title_top, inner_r, title_top + 16.0f), brush.Get());
                    for (const auto& hi : l.menu_items) {
                        if (hi.id == ID_SCALE_FIT) draw_row(hi, L"等比自适应", state_.scale_mode == ScaleMode::Fit ? L"当前" : L"", state_.scale_mode == ScaleMode::Fit);
                        else if (hi.id == ID_SCALE_FILL) draw_row(hi, L"铺满窗口", state_.scale_mode == ScaleMode::Fill ? L"当前" : L"", state_.scale_mode == ScaleMode::Fill);
                        else if (hi.id == ID_SCALE_ORIG) draw_row(hi, L"1:1 原尺寸", state_.scale_mode == ScaleMode::Original ? L"当前" : L"", state_.scale_mode == ScaleMode::Original);
                        else if (hi.id == ID_TOGGLE_FULLSCREEN) draw_row(hi, L"无边框全屏", state_.fullscreen ? L"已开启" : L"Alt+Enter", state_.fullscreen);
                        else if (hi.id == ID_TOGGLE_HUD) draw_row(hi, L"角落性能监控", state_.show_stats_hud ? L"已开启" : L"关闭", state_.show_stats_hud);
                    }
                } else if (open_menu_ == MenuKind::Control) {
                    brush->SetColor(palette_.muted);
                    draw_text_left(dc, fmt_small_.Get(), L"键鼠控制模式",
                                   D2D1::RectF(inner_l, title_top, inner_r, title_top + 16.0f), brush.Get());
                    for (const auto& hi : l.menu_items) {
                        if (hi.id == ID_MOUSE_ABS) draw_row(hi, L"办公绝对鼠标", !state_.relative_mouse ? L"当前" : L"", !state_.relative_mouse);
                        else if (hi.id == ID_MOUSE_REL) draw_row(hi, L"游戏相对鼠标", L"Ctrl+Alt+Shift+M", state_.relative_mouse);
                        else if (hi.id == ID_TOGGLE_SYSKEYS) draw_row(hi, L"透传系统快捷键", state_.capture_system_keys ? L"已开启" : L"已关闭", state_.capture_system_keys);
                        else if (hi.id == ID_TOGGLE_LOCAL_IME) draw_row(hi, L"使用本机输入法", state_.local_ime ? L"已开启" : L"已关闭", state_.local_ime);
                    }
                    brush->SetColor(palette_.muted);
                    draw_text_left(dc, fmt_small_.Get(), L"游戏模式下按 Ctrl+Alt+Shift+Z 释放指针",
                                   D2D1::RectF(inner_l, l.menu_rect.bottom - 24.0f, inner_r, l.menu_rect.bottom - 6.0f),
                                   brush.Get());
                } else if (open_menu_ == MenuKind::Shortcuts) {
                    brush->SetColor(palette_.muted);
                    draw_text_left(dc, fmt_small_.Get(), L"发送系统组合键至远程电脑",
                                   D2D1::RectF(inner_l, title_top, inner_r, title_top + 16.0f), brush.Get());
                    for (const auto& hi : l.menu_items) {
                        const bool hov = (hovered_item_id_ == hi.id);
                        brush->SetColor(hov ? palette_.accent_soft : palette_.paper);
                        dc->FillRoundedRectangle(D2D1::RoundedRect(hi.rect, 9.0f, 9.0f), brush.Get());
                        brush->SetColor(hov ? with_alpha(palette_.accent, 0.55f) : palette_.outline);
                        dc->DrawRoundedRectangle(D2D1::RoundedRect(hi.rect, 9.0f, 9.0f), brush.Get(), 1.0f);
                        const wchar_t* label = L"";
                        if (hi.id == ID_KEY_RUN) label = L"运行 (Win+R)";
                        else if (hi.id == ID_KEY_TASKMGR) label = L"任务管理器";
                        else if (hi.id == ID_KEY_LOCK) label = L"锁定电脑 (Win+L)";
                        else if (hi.id == ID_KEY_DESKTOP) label = L"显示桌面 (Win+D)";
                        else if (hi.id == ID_KEY_ALTTAB) label = L"切换窗口 (Alt+Tab)";
                        else if (hi.id == ID_KEY_SCREENSHOT) label = L"远程截图";
                        brush->SetColor(palette_.ink);
                        draw_text_centered(dc, fmt_regular_.Get(), label, hi.rect, brush.Get());
                    }
                } else if (open_menu_ == MenuKind::Audio) {
                    for (const auto& hi : l.menu_items) {
                        if (hi.id == ID_AUDIO_MUTE) {
                            draw_row(hi, L"本机静音", state_.audio_muted ? L"已静音" : L"正常", state_.audio_muted);
                        }
                    }
                    const int pct = static_cast<int>(std::lround((state_.audio_muted ? 0.0f : state_.audio_volume) * 100.0f));
                    wchar_t vol_label[32]{};
                    std::swprintf(vol_label, 32, L"本机音量  %d%%", pct);
                    brush->SetColor(palette_.muted);
                    draw_text_left(dc, fmt_small_.Get(), vol_label,
                                   D2D1::RectF(inner_l, l.volume_track_rect.top - 18.0f, inner_r, l.volume_track_rect.top - 2.0f),
                                   brush.Get());

                    const float ty = (l.volume_track_rect.top + l.volume_track_rect.bottom) * 0.5f;
                    const float tl = l.volume_track_rect.left;
                    const float tr = l.volume_track_rect.right;
                    const float fill_frac = state_.audio_muted ? 0.0f : state_.audio_volume;
                    const float knob_x = tl + (tr - tl) * fill_frac;

                    brush->SetColor(palette_.outline);
                    dc->FillRoundedRectangle(
                        D2D1::RoundedRect(D2D1::RectF(tl, ty - 2.5f, tr, ty + 2.5f), 2.5f, 2.5f), brush.Get());
                    brush->SetColor(palette_.accent);
                    if (knob_x > tl + 1.0f) {
                        dc->FillRoundedRectangle(
                            D2D1::RoundedRect(D2D1::RectF(tl, ty - 2.5f, knob_x, ty + 2.5f), 2.5f, 2.5f), brush.Get());
                    }
                    dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(knob_x, ty), 7.0f, 7.0f), brush.Get());
                    brush->SetColor(palette_.surface);
                    dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(knob_x, ty), 3.0f, 3.0f), brush.Get());
                } else if (open_menu_ == MenuKind::More) {
                    if (!l.compact_more) {
                        brush->SetColor(palette_.muted);
                        draw_text_left(dc, fmt_small_.Get(), L"更多控制项",
                                       D2D1::RectF(inner_l, title_top, inner_r, title_top + 16.0f), brush.Get());
                    }
                    for (const auto& hi : l.menu_items) {
                        if (hi.id == ID_MORE_PERF) draw_row(hi, L"角落性能监控", state_.show_stats_hud ? L"已开启" : L"关闭", state_.show_stats_hud);
                        else if (hi.id == ID_MORE_DISPLAY) draw_row(hi, L"画面", L"›", false);
                        else if (hi.id == ID_MORE_CONTROL) draw_row(hi, L"操控", L"›", false);
                        else if (hi.id == ID_MORE_SHORTCUTS) draw_row(hi, L"组合键", L"›", false);
                        else if (hi.id == ID_MORE_AUDIO) draw_row(hi, L"声音", state_.audio_muted ? L"已静音 ›" : L"›", state_.audio_muted);
                        else if (hi.id == ID_MORE_PIN) draw_row(hi, L"固定顶部控制栏", pinned_ ? L"已固定" : L"自动收起", pinned_);
                        else if (hi.id == ID_MORE_MINIMIZE) draw_row(hi, L"最小化窗口", L"", false);
                    }
                }
            }
        }
    }

    // 4. Centered Top Toast Notification.
    if (toast_visible_ && !toast_text_.empty() && open_menu_ != MenuKind::More) {
        const float tw = std::min(w_dip - 40.0f, std::max(180.0f, static_cast<float>(toast_text_.size()) * 11.5f + 44.0f));
        const float th = 34.0f;
        const float ty = (expanded_ && !state_.relative_mouse) ? 62.0f : 22.0f;
        const D2D1_RECT_F tr = D2D1::RectF((w_dip - tw) * 0.5f, ty, (w_dip + tw) * 0.5f, ty + th);
        draw_shadow_round_rect(dc, tr, 17.0f, palette_.shadow, brush.Get());
        brush->SetColor(with_alpha(palette_.surface, 0.94f));
        dc->FillRoundedRectangle(D2D1::RoundedRect(tr, 17.0f, 17.0f), brush.Get());
        brush->SetColor(with_alpha(palette_.accent, 0.45f));
        dc->DrawRoundedRectangle(D2D1::RoundedRect(tr, 17.0f, 17.0f), brush.Get(), 1.0f);

        brush->SetColor(palette_.accent);
        dc->FillEllipse(D2D1::Ellipse(D2D1::Point2F(tr.left + 15.0f, ty + th * 0.5f), 4.0f, 4.0f), brush.Get());
        brush->SetColor(palette_.ink);
        draw_text_centered(dc, fmt_regular_.Get(), toast_text_,
                           D2D1::RectF(tr.left + 22.0f, tr.top, tr.right - 12.0f, tr.bottom), brush.Get());
    }
}
