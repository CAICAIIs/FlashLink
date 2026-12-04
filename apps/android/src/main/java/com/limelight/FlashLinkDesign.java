// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.animation.ValueAnimator;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.content.res.TypedArray;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Build;
import android.provider.Settings;
import android.view.ContextThemeWrapper;
import android.view.DisplayCutout;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.Button;

/** Appearance and motion of the Android connection and streaming UI. */
public final class FlashLinkDesign {
    public static final int QUICK = 140;
    public static final int MEDIUM = 240;
    public static final int SLOW = 380;

    public static final float RADIUS_SM = 10;
    public static final float RADIUS_MD = 16;
    public static final float RADIUS_LG = 22;

    /** One light or dark colour set, matching FlPalette. */
    public static final class Palette {
        public final boolean dark;
        public final int ink, muted, paper, surface, outline;
        public final int accent, onAccent, accentText, soft;
        public final int offline, danger;
        public final int[] cover;

        private Palette(Context context) {
            dark = isDark(context);
            ink = context.getColor(R.color.fl_ink);
            muted = context.getColor(R.color.fl_muted);
            paper = context.getColor(R.color.fl_paper);
            surface = context.getColor(R.color.fl_surface);
            outline = context.getColor(R.color.fl_outline);
            offline = context.getColor(R.color.fl_offline);
            danger = context.getColor(R.color.fl_danger);
            TypedArray colors = context.obtainStyledAttributes(accentStyle(context),
                    R.styleable.FlashLinkPalette);
            try {
                accent = colors.getColor(R.styleable.FlashLinkPalette_flAccentColor, ink);
                onAccent = colors.getColor(R.styleable.FlashLinkPalette_flOnAccent, surface);
                accentText = colors.getColor(R.styleable.FlashLinkPalette_flAccentText, ink);
            } finally {
                colors.recycle();
            }
            soft = mix(surface, accent, dark ? 0.14f : 0.09f);
            cover = new int[]{mix(paper, accent, 0.06f), soft, mix(paper, accent, 0.25f)};
        }
    }

    private FlashLinkDesign() {}

    static String accentKey(Context context) {
        return context.getSharedPreferences("flashlink_appearance", Context.MODE_PRIVATE)
                .getString("accent", "pink");
    }

    static void setAccent(Context context, String key) {
        context.getSharedPreferences("flashlink_appearance", Context.MODE_PRIVATE)
                .edit().putString("accent", key).apply();
    }

    private static int accentStyle(Context context) {
        switch (accentKey(context)) {
            case "blue": return R.style.FlashLinkAccentBlue;
            case "yellow": return R.style.FlashLinkAccentYellow;
            case "green": return R.style.FlashLinkAccentGreen;
            case "mono": return R.style.FlashLinkAccentMono;
            default: return R.style.FlashLinkAccentPink;
        }
    }

    public static void applyAccent(Context context) {
        context.getTheme().applyStyle(accentStyle(context), true);
    }

    private static boolean isDark(Context context) {
        return (context.getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
                == Configuration.UI_MODE_NIGHT_YES;
    }

    public static Palette of(Context context) {
        return new Palette(context);
    }

    // Controls over streamed video use dark surfaces even when the phone uses light mode.
    public static Palette overVideo(Context context) {
        return of(videoContext(context));
    }

    private static Context videoContext(Context context) {
        if (isDark(context)) return context;
        Configuration config = new Configuration(context.getResources().getConfiguration());
        config.uiMode = (config.uiMode & ~Configuration.UI_MODE_NIGHT_MASK)
                | Configuration.UI_MODE_NIGHT_YES;
        // Keep the activity's window manager/token when a dialog uses the dark configuration.
        ContextThemeWrapper wrapper = new ContextThemeWrapper(context, R.style.FlashLinkSessionTheme);
        wrapper.applyOverrideConfiguration(config);
        return wrapper;
    }

    static AlertDialog.Builder dialogBuilder(Context context, boolean overVideo) {
        Context base = overVideo ? videoContext(context) : context;
        AlertDialog.Builder builder = new AlertDialog.Builder(base, R.style.FlashLinkSessionDialogTheme);
        applyAccent(builder.getContext());
        return builder;
    }

    public static int dp(Context context, float value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }

    /**
     * Honours "Remove animations" and a zero animator duration scale. The
     * setting is read on demand because users can change it while the app runs.
     */
    public static boolean reduced(Context context) {
        if (Build.VERSION.SDK_INT >= 26 && !ValueAnimator.areAnimatorsEnabled()) {
            return true;
        }
        try {
            return Settings.Global.getFloat(context.getContentResolver(),
                    Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f;
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    public static int duration(Context context, int milliseconds) {
        return reduced(context) ? 0 : milliseconds;
    }

    /** Blends an accent into a base colour; used for the soft page wash. */
    public static int mix(int base, int accent, float ratio) {
        float blend = Math.max(0f, Math.min(1f, ratio));
        int alpha = Color.alpha(base);
        return Color.argb(alpha,
                Math.round(Color.red(base) + (Color.red(accent) - Color.red(base)) * blend),
                Math.round(Color.green(base) + (Color.green(accent) - Color.green(base)) * blend),
                Math.round(Color.blue(base) + (Color.blue(accent) - Color.blue(base)) * blend));
    }

    public static int alpha(int color, float alpha) {
        return Color.argb(Math.round(255 * Math.max(0f, Math.min(1f, alpha))),
                Color.red(color), Color.green(color), Color.blue(color));
    }

    public static GradientDrawable shape(int color, float radiusDp, Context context) {
        GradientDrawable shape = new GradientDrawable();
        shape.setColor(color);
        shape.setCornerRadius(dp(context, radiusDp));
        return shape;
    }

    public static GradientDrawable outlined(int fill, int strokeColor, float radiusDp, Context context) {
        GradientDrawable shape = shape(fill, radiusDp, context);
        shape.setStroke(Math.max(1, dp(context, 1)), strokeColor);
        return shape;
    }

    public static GradientDrawable circle(int color) {
        GradientDrawable shape = new GradientDrawable();
        shape.setShape(GradientDrawable.OVAL);
        shape.setColor(color);
        return shape;
    }

    public static GradientDrawable gradient(int[] colors, float radiusDp, Context context) {
        GradientDrawable shape = new GradientDrawable(
                GradientDrawable.Orientation.TL_BR, colors);
        shape.setCornerRadius(dp(context, radiusDp));
        return shape;
    }

    /** Rounded pressable surface with a bounded ripple. */
    public static RippleDrawable pressable(int fill, int strokeColor, float radiusDp,
                                           int rippleColor, Context context) {
        GradientDrawable content = strokeColor == Color.TRANSPARENT
                ? shape(fill, radiusDp, context)
                : outlined(fill, strokeColor, radiusDp, context);
        GradientDrawable mask = shape(0xffffffff, radiusDp, context);
        return new RippleDrawable(ColorStateList.valueOf(rippleColor), content, mask);
    }

    /** Rounded translucent dialog used by the in-stream overlays. */
    public static void styleDialog(AlertDialog dialog, Context context, int background,
                                   float radiusDp, int maxWidthDp) {
        Window window = dialog.getWindow();
        if (window == null) return;
        window.setBackgroundDrawable(shape(background, radiusDp, context));
        int available = context.getResources().getDisplayMetrics().widthPixels
                - dp(context, 24);
        int width = Math.min(dp(context, maxWidthDp), available);
        if (width > 0) window.setLayout(width, WindowManager.LayoutParams.WRAP_CONTENT);
    }

    public static void tintDialogButtons(AlertDialog dialog, int accent, int muted) {
        Button positive = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        if (positive != null) positive.setTextColor(accent);
        Button negative = dialog.getButton(AlertDialog.BUTTON_NEGATIVE);
        if (negative != null) negative.setTextColor(muted);
        Button neutral = dialog.getButton(AlertDialog.BUTTON_NEUTRAL);
        if (neutral != null) neutral.setTextColor(accent);
    }

    /** System bars plus display cutout, in window coordinates. */
    public static int[] safeInsets(WindowInsets insets) {
        if (insets == null) return new int[]{0, 0, 0, 0};
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
            Insets cutout = insets.getInsets(WindowInsets.Type.displayCutout());
            return FlashLinkSettingsLayout.safePadding(
                    bars.left, bars.top, bars.right, bars.bottom,
                    cutout.left, cutout.top, cutout.right, cutout.bottom);
        }
        int cutLeft = 0, cutTop = 0, cutRight = 0, cutBottom = 0;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            DisplayCutout cutout = insets.getDisplayCutout();
            if (cutout != null) {
                cutLeft = cutout.getSafeInsetLeft();
                cutTop = cutout.getSafeInsetTop();
                cutRight = cutout.getSafeInsetRight();
                cutBottom = cutout.getSafeInsetBottom();
            }
        }
        return FlashLinkSettingsLayout.safePadding(
                insets.getSystemWindowInsetLeft(),
                insets.getSystemWindowInsetTop(),
                insets.getSystemWindowInsetRight(),
                insets.getSystemWindowInsetBottom(),
                cutLeft, cutTop, cutRight, cutBottom);
    }
}
