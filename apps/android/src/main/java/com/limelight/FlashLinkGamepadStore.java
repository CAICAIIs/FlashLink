// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.preference.PreferenceManager;

import java.util.ArrayList;
import java.util.List;

/**
 * Device-local persistence for virtual wheel and virtual gamepad settings and layout.
 *
 * Also performs a one-time migration for users who previously enabled Moonlight's legacy
 * on-screen controller checkbox in StreamSettings.
 */
final class FlashLinkGamepadStore {
    private static final String PREFS = "flashlink_virtual_gamepad";
    private static final String KEY_PROFILE = "profile";
    private static final String KEY_LAST_ACTIVE_PRESET = "last_active_preset";
    private static final String LEGACY_OSC_PREF = "checkbox_show_onscreen_controls";

    interface Listener {
        void changed();
    }

    private final SharedPreferences preferences;
    private final FlashLinkGamepadLayout.Profile profile;
    private FlashLinkGamepadLayout.Preset lastActivePreset;
    private final List<Listener> listeners = new ArrayList<>();

    FlashLinkGamepadStore(Context context) {
        preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String saved = preferences.getString(KEY_PROFILE, null);
        if (saved == null) {
            profile = new FlashLinkGamepadLayout.Profile();
            migrateLegacyPreferenceIfNeeded(context);
            save(false);
        } else {
            profile = FlashLinkGamepadLayout.decode(saved);
        }
        FlashLinkGamepadLayout.Preset storedLast = FlashLinkGamepadLayout.Preset.parse(
                preferences.getString(KEY_LAST_ACTIVE_PRESET, null),
                FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
        lastActivePreset = storedLast.showsOverlay()
                ? storedLast : FlashLinkGamepadLayout.Preset.WHEEL_ONLY;
        if (profile.preset.showsOverlay()) {
            lastActivePreset = profile.preset;
        }
    }

    /** Lightweight read used during Activity.onCreate() before the full overlay is created. */
    static boolean hasSavedGamepadActive(Context context) {
        SharedPreferences prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        String saved = prefs.getString(KEY_PROFILE, null);
        if (saved != null) {
            return FlashLinkGamepadLayout.decode(saved).usesHostGamepad();
        }
        SharedPreferences legacy = PreferenceManager.getDefaultSharedPreferences(context);
        return legacy.getBoolean(LEGACY_OSC_PREF, false);
    }

    private void migrateLegacyPreferenceIfNeeded(Context context) {
        SharedPreferences legacy = PreferenceManager.getDefaultSharedPreferences(context);
        if (legacy.getBoolean(LEGACY_OSC_PREF, false)) {
            profile.applyPreset(FlashLinkGamepadLayout.Preset.FULL);
            profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
            legacy.edit().putBoolean(LEGACY_OSC_PREF, false).apply();
        }
    }

    FlashLinkGamepadLayout.Profile profile() {
        return profile;
    }

    FlashLinkGamepadLayout.Preset preset() {
        return profile.preset;
    }

    FlashLinkGamepadLayout.Preset lastActivePreset() {
        return lastActivePreset;
    }

    FlashLinkVirtualWheelLogic.MappingMode wheelMode() {
        return profile.wheelMode;
    }

    float opacity() {
        return profile.opacity;
    }

    float globalScale() {
        return profile.globalScale;
    }

    boolean hapticEnabled() {
        return profile.hapticEnabled;
    }

    boolean overlayActive() {
        return profile.preset.showsOverlay();
    }

    String statusSummary() {
        if (!profile.preset.showsOverlay()) return "已关闭";
        if (profile.preset == FlashLinkGamepadLayout.Preset.WHEEL_ONLY) {
            return "轮盘 · " + profile.wheelMode.label;
        }
        return profile.preset.label;
    }

    void addListener(Listener listener) {
        listeners.add(listener);
    }

    void toggleOverlay(boolean enable) {
        if (enable) {
            setPreset(lastActivePreset.showsOverlay()
                    ? lastActivePreset : FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
        } else {
            setPreset(FlashLinkGamepadLayout.Preset.OFF);
        }
    }

    void setPreset(FlashLinkGamepadLayout.Preset preset) {
        if (preset == null || profile.preset == preset) return;
        profile.applyPreset(preset);
        if (preset.showsOverlay()) {
            lastActivePreset = preset;
        }
        save(true);
    }

    void setWheelMode(FlashLinkVirtualWheelLogic.MappingMode mode) {
        if (mode == null || profile.wheelMode == mode) return;
        profile.wheelMode = mode;
        save(true);
    }

    void setOpacity(float opacity) {
        float clamped = FlashLinkGamepadLayout.clampOpacity(opacity);
        if (Math.abs(profile.opacity - clamped) < 0.001f) return;
        profile.opacity = clamped;
        save(true);
    }

    void setGlobalScale(float scale) {
        float clamped = FlashLinkGamepadLayout.clampGlobalScale(scale);
        if (Math.abs(profile.globalScale - clamped) < 0.001f) return;
        profile.globalScale = clamped;
        save(true);
    }

    void setHapticEnabled(boolean enabled) {
        if (profile.hapticEnabled == enabled) return;
        profile.hapticEnabled = enabled;
        save(true);
    }

    void setElementPosition(FlashLinkGamepadLayout.ElementId id, float x, float y, boolean notify) {
        FlashLinkGamepadLayout.ElementConfig cfg = profile.element(id);
        cfg.x = FlashLinkGamepadLayout.clampFraction(x, id.defaultX);
        cfg.y = FlashLinkGamepadLayout.clampFraction(y, id.defaultY);
        save(notify);
    }

    void setElementScale(FlashLinkGamepadLayout.ElementId id, float scale) {
        FlashLinkGamepadLayout.ElementConfig cfg = profile.element(id);
        float clamped = FlashLinkGamepadLayout.clampElementScale(scale);
        if (Math.abs(cfg.scale - clamped) < 0.001f) return;
        cfg.scale = clamped;
        save(true);
    }

    void setElementVisible(FlashLinkGamepadLayout.ElementId id, boolean visible) {
        FlashLinkGamepadLayout.ElementConfig cfg = profile.element(id);
        if (cfg.visible == visible) return;
        cfg.visible = visible;
        save(true);
    }

    void showAllForCurrentPreset() {
        profile.showAllForCurrentPreset();
        save(true);
    }

    void resetLayout() {
        profile.resetLayout();
        save(true);
    }

    private void save(boolean notify) {
        preferences.edit()
                .putString(KEY_PROFILE, FlashLinkGamepadLayout.encode(profile))
                .putString(KEY_LAST_ACTIVE_PRESET,
                        (lastActivePreset != null ? lastActivePreset : FlashLinkGamepadLayout.Preset.WHEEL_ONLY).name())
                .apply();
        if (!notify) return;
        for (Listener listener : listeners) {
            listener.changed();
        }
    }
}
