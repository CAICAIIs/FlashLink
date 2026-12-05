// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.preference.PreferenceManager;

/** Pointer speed in tenths of the default trackpad speed. */
public final class FlashLinkTrackpadPreferences {
    public static final String KEY = "flashlink_trackpad_sensitivity_tenths";
    static final int MIN = 3;
    static final int MAX = 60;
    private static final int DEFAULT = 10;

    private FlashLinkTrackpadPreferences() {}

    public static int read(Context context) {
        try {
            return clamp(PreferenceManager.getDefaultSharedPreferences(context).getInt(KEY, DEFAULT));
        } catch (ClassCastException e) {
            return DEFAULT;
        }
    }

    public static void write(Context context, int tenths) {
        PreferenceManager.getDefaultSharedPreferences(context).edit().putInt(KEY, clamp(tenths)).apply();
    }

    private static int clamp(int tenths) {
        return Math.max(MIN, Math.min(MAX, tenths));
    }

    static String format(int tenths) {
        return (tenths / 10) + "." + (tenths % 10) + "×";
    }
}
