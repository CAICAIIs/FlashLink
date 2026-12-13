// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.content.SharedPreferences;
import android.preference.PreferenceManager;
import android.view.Display;

import com.limelight.preferences.PreferenceConfiguration;

import java.util.function.Predicate;

/** Moonlight consumes pixels. Store the resolution policy separately so Auto can follow the screen. */
final class FlashLinkDisplaySettings {
    private static final String TIER = "flashlink_resolution_tier";
    private static final String SIZE = "list_resolution";
    private static final String AUTO_BITRATE = "flashlink_auto_bitrate";

    private FlashLinkDisplaySettings() {}

    static boolean autoBitrate(Activity activity) {
        return PreferenceManager.getDefaultSharedPreferences(activity).getBoolean(AUTO_BITRATE, false);
    }

    static void setAutoBitrate(Activity activity, boolean enabled) {
        PreferenceManager.getDefaultSharedPreferences(activity).edit().putBoolean(AUTO_BITRATE, enabled).apply();
    }

    // Both editors show the user's targets. The active encoder can report
    // different values (for example 59 FPS for a requested 60 FPS).
    static FlashLinkQuality quality(Activity activity) {
        PreferenceConfiguration config = PreferenceConfiguration.readPreferences(activity);
        return new FlashLinkQuality(config.width, config.height, config.fps, config.bitrate);
    }

    static FlashLinkVideoMode panel(Activity activity) {
        Display.Mode mode = activity.getWindowManager().getDefaultDisplay().getMode();
        return FlashLinkVideoMode.landscape(mode.getPhysicalWidth(), mode.getPhysicalHeight());
    }

    static FlashLinkVideoMode.Tier tier(Activity activity) {
        return FlashLinkVideoMode.Tier.saved(PreferenceManager.getDefaultSharedPreferences(activity)
                .getString(TIER, null));
    }

    static void remember(Activity activity, FlashLinkVideoMode.Tier tier) {
        SharedPreferences.Editor editor = PreferenceManager.getDefaultSharedPreferences(activity).edit();
        editor.putString(TIER, tier.name());
        if (tier.fixed != null) editor.putString(SIZE, tier.fixed.value());
        editor.apply();
    }

    // A decoder can reject a size only after frames arrive. Preserve the confirmed rollback
    // even when it happens to equal an older build's default.
    static void keepRestoredSize(Activity activity) {
        PreferenceManager.getDefaultSharedPreferences(activity).edit().putString(TIER, "FIXED").apply();
    }

    static Predicate<FlashLinkVideoMode> supported(Activity activity) {
        String format = PreferenceManager.getDefaultSharedPreferences(activity).getString("video_format", "auto");
        FlashLinkVideoCapabilities codecs = FlashLinkVideoCapabilities.read();
        return mode -> codecs.supportsSize(mode, format);
    }

    // Before Moonlight reads its preferences, including after folding or changing displays.
    static void refresh(Activity activity) {
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(activity);
        String saved = prefs.getString(SIZE, null);
        String key = prefs.getString(TIER, null);
        FlashLinkVideoMode.Choice choice = panel(activity).startup(key, saved, supported(activity));
        if (choice.tier != null && (!choice.tier.name().equals(key) || !choice.size.value().equals(saved))) {
            prefs.edit().putString(TIER, choice.tier.name()).putString(SIZE, choice.size.value()).apply();
        }
        // Moonlight otherwise recalculates an unset bitrate every time a size
        // or FPS is written, even when the user only changed that one field.
        if (!prefs.contains("seekbar_bitrate_kbps")) {
            PreferenceConfiguration.saveStreamBitrate(activity, quality(activity).bitrateKbps);
        }
    }
}
