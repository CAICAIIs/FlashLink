// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.graphics.Insets;
import android.os.Build;
import android.preference.CheckBoxPreference;
import android.preference.Preference;
import android.preference.PreferenceCategory;
import android.preference.PreferenceGroup;
import android.preference.PreferenceScreen;
import android.view.DisplayCutout;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.ListView;

/** Applies the FlashLink light theme chrome, safe-area insets, and card styling to StreamSettings. */
public final class FlashLinkStreamSettings {
    private static final int PAPER = 0xfff1f5f8;
    private static final int MAX_LIST_WIDTH_DP = 760;

    private FlashLinkStreamSettings() {}

    public static void configureActivity(Activity activity) {
        Window window = activity.getWindow();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.getAttributes().layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
        window.setStatusBarColor(PAPER);
        window.setNavigationBarColor(PAPER);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false);
            WindowInsetsController controller = window.getInsetsController();
            if (controller != null) {
                int lightBars = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                controller.setSystemBarsAppearance(lightBars, lightBars);
            }
        } else {
            int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    | View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            }
            window.getDecorView().setSystemUiVisibility(flags);
        }

        View root = activity.findViewById(R.id.fl_settings_root);
        View header = activity.findViewById(R.id.fl_settings_header);
        View back = activity.findViewById(R.id.fl_settings_back);
        View content = activity.findViewById(R.id.stream_settings);
        if (back != null) {
            back.setOnClickListener(v -> activity.onBackPressed());
        }
        if (root == null || header == null || content == null) {
            return;
        }
        int headerStart = dp(activity, 4);
        int headerEnd = dp(activity, 16);
        root.setOnApplyWindowInsetsListener((view, insets) -> {
            int[] safe = extractSafeInsets(insets);
            header.setPadding(safe[0] + headerStart, safe[1], safe[2] + headerEnd, 0);
            content.setPadding(safe[0], 0, safe[2], 0);
            View list = content.findViewById(android.R.id.list);
            if (list instanceof ListView) {
                applyListPadding((ListView) list, safe[3]);
            }
            content.setTag(R.id.stream_settings, safe[3]);
            return insets;
        });
        root.requestApplyInsets();
    }

    public static void styleList(View fragmentView) {
        if (fragmentView == null) return;
        fragmentView.setBackgroundColor(PAPER);
        View listView = fragmentView.findViewById(android.R.id.list);
        if (!(listView instanceof ListView)) return;
        ListView list = (ListView) listView;
        list.setDivider(null);
        list.setDividerHeight(0);
        list.setSelector(android.R.color.transparent);
        list.setBackgroundColor(PAPER);
        list.setClipToPadding(false);
        list.setScrollBarStyle(View.SCROLLBARS_OUTSIDE_OVERLAY);

        int bottomInset = 0;
        View parent = (View) fragmentView.getParent();
        if (parent != null && parent.getTag(R.id.stream_settings) instanceof Integer) {
            bottomInset = (Integer) parent.getTag(R.id.stream_settings);
        }
        applyListPadding(list, bottomInset);
        list.setOnApplyWindowInsetsListener((v, insets) -> {
            int[] safe = extractSafeInsets(insets);
            applyListPadding((ListView) v, safe[3]);
            return insets;
        });
        list.requestApplyInsets();
    }

    public static void stylePreferences(PreferenceScreen screen) {
        if (screen == null) return;
        Preference uiCategory = screen.findPreference("category_ui_settings");
        if (uiCategory instanceof PreferenceCategory) {
            Preference smallIcons = ((PreferenceCategory) uiCategory).findPreference("checkbox_small_icon_mode");
            if (smallIcons != null) {
                ((PreferenceCategory) uiCategory).removePreference(smallIcons);
            }
        }
        styleGroup(screen);
    }

    private static void styleGroup(PreferenceGroup group) {
        int count = group.getPreferenceCount();
        for (int i = 0; i < count; i++) {
            Preference pref = group.getPreference(i);
            trimText(pref);
            if (pref instanceof PreferenceCategory) {
                pref.setLayoutResource(R.layout.fl_pref_category);
                styleGroup((PreferenceGroup) pref);
            } else {
                pref.setLayoutResource(layoutFor(FlashLinkSettingsLayout.cardSlot(i, count)));
                if (pref instanceof CheckBoxPreference) {
                    pref.setWidgetLayoutResource(R.layout.fl_pref_checkbox);
                } else {
                    pref.setWidgetLayoutResource(R.layout.fl_pref_chevron);
                }
            }
        }
    }

    private static void trimText(Preference pref) {
        CharSequence title = pref.getTitle();
        if (title != null) {
            String cleaned = FlashLinkSettingsLayout.cleanLabel(title);
            if (!title.toString().equals(cleaned)) {
                pref.setTitle(cleaned);
            }
        }
        CharSequence summary = pref.getSummary();
        if (summary != null) {
            String cleaned = FlashLinkSettingsLayout.cleanLabel(summary);
            if (!summary.toString().equals(cleaned)) {
                pref.setSummary(cleaned);
            }
        }
    }

    private static int layoutFor(FlashLinkSettingsLayout.CardSlot slot) {
        switch (slot) {
            case SINGLE: return R.layout.fl_pref_item_single;
            case TOP: return R.layout.fl_pref_item_top;
            case MIDDLE: return R.layout.fl_pref_item_middle;
            case BOTTOM:
            default: return R.layout.fl_pref_item_bottom;
        }
    }

    private static void applyListPadding(ListView list, int bottomInset) {
        int side = dp(list.getContext(), 16);
        int widthPx = list.getResources().getDisplayMetrics().widthPixels;
        int maxPx = dp(list.getContext(), MAX_LIST_WIDTH_DP);
        if (widthPx > maxPx + side * 2) {
            side = (widthPx - maxPx) / 2;
        }
        list.setPadding(side, dp(list.getContext(), 4), side, dp(list.getContext(), 24) + bottomInset);
    }

    private static int[] extractSafeInsets(WindowInsets insets) {
        if (insets == null) {
            return new int[] {0, 0, 0, 0};
        }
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

    private static int dp(android.content.Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
