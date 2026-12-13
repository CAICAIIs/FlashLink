// SPDX-License-Identifier: GPL-3.0-only
#include "overlay_d2d.hpp"

#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <thread>
#include <vector>

namespace {

void check(bool cond, const char* msg, float w_dip, float dpi) {
    if (!cond) {
        std::fprintf(stderr, "FAIL (w_dip=%.1f dpi=%.2f): %s\n", w_dip, dpi, msg);
        std::exit(1);
    }
}

void expand_bar(PlayerOverlay& overlay, int client_w, int client_h, float dpi) {
    bool redraw = false;
    const int cx = client_w / 2;
    const int cy = static_cast<int>(std::lround(6.0f * dpi));
    overlay.on_mouse_move(cx, cy, client_w, client_h, dpi, redraw);
}

struct HitRange {
    int count = 0;
    float min_x_dip = 1e9f;
    float max_x_dip = -1e9f;
};

// Simulate clicking across the expanded bar one DIP at a time and record where
// fullscreen and disconnect trigger.
void verify_critical_buttons(float w_dip, float h_dip, float dpi) {
    const int client_w = static_cast<int>(std::lround(w_dip * dpi));
    const int client_h = static_cast<int>(std::lround(h_dip * dpi));
    const int bar_y = static_cast<int>(std::lround(30.0f * dpi));

    HitRange fullscreen_hits{};
    HitRange disconnect_hits{};
    HitRange minimize_hits{};

    for (int x_dip = 0; x_dip < static_cast<int>(std::floor(w_dip)); ++x_dip) {
        PlayerOverlay overlay;
        int fs_count = 0;
        int disc_count = 0;
        int min_count = 0;
        OverlayActions actions{};
        actions.toggle_fullscreen = [&] { ++fs_count; };
        actions.disconnect = [&] { ++disc_count; };
        actions.minimize_window = [&] { ++min_count; };
        overlay.set_actions(actions);
        expand_bar(overlay, client_w, client_h, dpi);

        bool redraw = false;
        const int px = static_cast<int>(std::lround((static_cast<float>(x_dip) + 0.5f) * dpi));
        overlay.on_mouse_down(px, bar_y, client_w, client_h, dpi, redraw);

        if (fs_count == 1) {
            ++fullscreen_hits.count;
            fullscreen_hits.min_x_dip = std::min(fullscreen_hits.min_x_dip, static_cast<float>(x_dip));
            fullscreen_hits.max_x_dip = std::max(fullscreen_hits.max_x_dip, static_cast<float>(x_dip));
        }
        if (disc_count == 1) {
            ++disconnect_hits.count;
            disconnect_hits.min_x_dip = std::min(disconnect_hits.min_x_dip, static_cast<float>(x_dip));
            disconnect_hits.max_x_dip = std::max(disconnect_hits.max_x_dip, static_cast<float>(x_dip));
        }
        if (min_count == 1) {
            ++minimize_hits.count;
            minimize_hits.min_x_dip = std::min(minimize_hits.min_x_dip, static_cast<float>(x_dip));
            minimize_hits.max_x_dip = std::max(minimize_hits.max_x_dip, static_cast<float>(x_dip));
        }
        check(fs_count + disc_count + min_count <= 1, "at most one action per pixel", w_dip, dpi);
    }

    check(fullscreen_hits.count >= 28, "fullscreen button visible and clickable (>=28 DIP)", w_dip, dpi);
    check(disconnect_hits.count >= 28, "disconnect button visible and clickable (>=28 DIP)", w_dip, dpi);
    check(fullscreen_hits.max_x_dip < disconnect_hits.min_x_dip,
          "fullscreen sits cleanly to the left of disconnect", w_dip, dpi);
    check(disconnect_hits.max_x_dip <= w_dip - (w_dip < 192.0f ? 6.0f : 8.0f),
          "disconnect stays inside right viewport margin", w_dip, dpi);
    check(fullscreen_hits.min_x_dip >= 8.0f,
          "fullscreen stays inside left viewport margin", w_dip, dpi);

    if (w_dip >= 626.0f) {
        check(minimize_hits.count >= 28, "wide bar still shows minimize directly", w_dip, dpi);
    } else {
        // On narrow widths, minimize moves into the "More" overflow menu and stays clickable there.
        check(minimize_hits.count == 0, "narrow bar moves minimize into More menu", w_dip, dpi);

        // Locate the "More" button (immediately to the left of the fullscreen gap) and click
        // through the overflow menu to trigger minimize.
        bool triggered_minimize_from_more = false;
        const int more_click_x = static_cast<int>(std::lround((fullscreen_hits.min_x_dip - 20.0f) * dpi));
        for (int y_dip = 66; y_dip < h_dip && y_dip < 340; y_dip += 4) {
            PlayerOverlay overlay;
            int min_count = 0;
            OverlayActions actions{};
            actions.minimize_window = [&] { ++min_count; };
            overlay.set_actions(actions);
            expand_bar(overlay, client_w, client_h, dpi);

            bool redraw = false;
            // Click "More" button to open overflow menu.
            overlay.on_mouse_down(more_click_x, bar_y, client_w, client_h, dpi, redraw);
            // Click candidate row inside the dropdown menu anchored near More.
            const int menu_x = std::max(static_cast<int>(std::lround(24.0f * dpi)),
                                        std::min(client_w - static_cast<int>(std::lround(24.0f * dpi)), more_click_x));
            const int menu_y = static_cast<int>(std::lround(static_cast<float>(y_dip) * dpi));
            overlay.on_mouse_down(menu_x, menu_y, client_w, client_h, dpi, redraw);
            if (min_count == 1) {
                triggered_minimize_from_more = true;
                break;
            }
        }
        check(triggered_minimize_from_more, "minimize remains clickable inside More menu", w_dip, dpi);
    }
}

void verify_resize_closes_more() {
    PlayerOverlay overlay;
    bool redraw = false;
    int minimized = 0;
    OverlayActions actions{};
    actions.minimize_window = [&] { ++minimized; };
    overlay.set_actions(actions);
    expand_bar(overlay, 548, 480, 1.0f);
    overlay.on_mouse_down(400, 30, 548, 480, 1.0f, redraw);
    overlay.on_mouse_up(400, 30, 548, 480, 1.0f, redraw);
    check(overlay.on_mouse_move(400, 200, 548, 480, 1.0f, redraw),
          "More starts open", 548, 1.0f);

    // Grow past the overflow breakpoint, then move back to the remote desktop.
    overlay.on_mouse_move(400, 350, 900, 480, 1.0f, redraw);
    std::this_thread::sleep_for(std::chrono::milliseconds(900));
    overlay.tick();
    check(!overlay.on_mouse_move(450, 35, 900, 480, 1.0f, redraw),
          "hidden More does not prevent toolbar auto-hide", 900, 1.0f);
    expand_bar(overlay, 548, 480, 1.0f);
    check(!overlay.on_mouse_down(400, 200, 548, 480, 1.0f, redraw) && minimized == 0,
          "shrinking again does not restore an old More menu", 548, 1.0f);
}

void verify_overflow_submenu_audio_at_548() {
    // At 548 DIP, Audio is collapsed into More; clicking More -> Audio -> Mute must mute audio.
    const float w_dip = 548.0f;
    const float h_dip = 480.0f;
    const float dpi = 1.5f;
    const int client_w = static_cast<int>(std::lround(w_dip * dpi));
    const int client_h = static_cast<int>(std::lround(h_dip * dpi));
    const int bar_y = static_cast<int>(std::lround(30.0f * dpi));

    // Find More button center by locating fullscreen left edge first.
    int more_x = -1;
    for (int x_dip = static_cast<int>(w_dip) - 1; x_dip >= 0; --x_dip) {
        PlayerOverlay probe;
        bool fs = false;
        OverlayActions actions{};
        actions.toggle_fullscreen = [&] { fs = true; };
        probe.set_actions(actions);
        expand_bar(probe, client_w, client_h, dpi);
        bool redraw = false;
        probe.on_mouse_down(static_cast<int>(std::lround((x_dip + 0.5f) * dpi)), bar_y, client_w, client_h, dpi, redraw);
        if (fs) {
            more_x = static_cast<int>(std::lround((x_dip - 40.0f) * dpi));
        } else if (more_x >= 0) {
            more_x = static_cast<int>(std::lround((x_dip - 20.0f) * dpi));
            break;
        }
    }
    check(more_x > 0, "located More button near fullscreen at 548 DIP", w_dip, dpi);

    bool muted = false;
    for (int audio_row_y = 70; audio_row_y < 260 && !muted; audio_row_y += 10) {
        PlayerOverlay overlay;
        OverlayActions actions{};
        actions.set_audio_muted = [&](bool v) { if (v) muted = true; };
        overlay.set_actions(actions);
        expand_bar(overlay, client_w, client_h, dpi);
        bool redraw = false;
        overlay.on_mouse_down(more_x, bar_y, client_w, client_h, dpi, redraw);
        const int menu_x = std::min(client_w - static_cast<int>(std::lround(40.0f * dpi)), more_x);
        overlay.on_mouse_down(menu_x, static_cast<int>(std::lround(audio_row_y * dpi)), client_w, client_h, dpi, redraw);
        // If that row opened Audio submenu, the first row (~76 DIP) is Mute.
        overlay.on_mouse_down(menu_x, static_cast<int>(std::lround(76.0f * dpi)), client_w, client_h, dpi, redraw);
    }
    check(muted, "collapsed Audio submenu is reachable through More and can mute", w_dip, dpi);
}

} // namespace

int main() {
    // Cover wide, exact boundary widths from issue #138 (620, 619, 585, 548 DIP),
    // and narrow/high-DPI split-screen widths.
    const std::vector<std::pair<float, float>> cases = {
        {800.0f, 1.0f},
        {626.0f, 1.0f},
        {620.0f, 1.0f},
        {619.0f, 1.0f},
        {585.0f, 1.0f},
        {548.0f, 1.0f},
        {420.0f, 1.0f},
        {320.0f, 1.0f},
        // High-DPI split screen: e.g. 960px physical at 150% = 640 DIP;
        // 928px at 150% = 618.7 DIP; 960px at 175% = 548.6 DIP; 640px at 200% = 320 DIP.
        {619.0f, 1.5f},
        {585.0f, 1.25f},
        {548.0f, 1.75f},
        {480.0f, 1.5f},
        {320.0f, 2.0f},
    };
    for (const auto& [w_dip, dpi] : cases) {
        verify_critical_buttons(w_dip, 500.0f, dpi);
    }
    // Only click inside the actual client area, including high-DPI split screens.
    verify_critical_buttons(585.0f, 150.0f, 1.0f);
    verify_critical_buttons(420.0f, 210.0f, 1.0f);
    verify_critical_buttons(320.0f, 180.0f, 2.0f);
    verify_critical_buttons(256.0f, 180.0f, 2.0f);
    verify_critical_buttons(192.0f, 180.0f, 1.25f);
    verify_critical_buttons(128.0f, 180.0f, 1.0f);
    verify_resize_closes_more();
    verify_overflow_submenu_audio_at_548();
    std::printf("overlay narrow-window tests passed (%zu width/DPI cases plus short-window and resize cases)\n", cases.size());
    return 0;
}
