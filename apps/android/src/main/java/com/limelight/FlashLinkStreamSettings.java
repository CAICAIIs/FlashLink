// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.os.Build;
import android.preference.CheckBoxPreference;
import android.preference.Preference;
import android.preference.PreferenceCategory;
import android.preference.PreferenceGroup;
import android.preference.PreferenceScreen;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.ListView;
import android.widget.LinearLayout;

/** Applies the FlashLink pink-blue chrome, safe-area insets, and card styling to StreamSettings. */
public final class FlashLinkStreamSettings {
    private static final int MAX_LIST_WIDTH_DP = 760;

    private FlashLinkStreamSettings() {}

    public static void configureActivity(Activity activity) {
        FlashLinkDesign.Palette palette = FlashLinkDesign.of(activity);
        Window window = activity.getWindow();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowManager.LayoutParams params = window.getAttributes();
            params.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            window.setAttributes(params);
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
        window.setStatusBarColor(palette.paper);
        window.setNavigationBarColor(palette.paper);
        int lightBars = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false);
            WindowInsetsController controller = window.getInsetsController();
            if (controller != null) {
                controller.setSystemBarsAppearance(palette.dark ? 0 : lightBars, lightBars);
            }
        } else {
            int flags = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN;
            if (!palette.dark) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
                }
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
            int[] safe = FlashLinkDesign.safeInsets(insets);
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
        int paper = FlashLinkDesign.of(fragmentView.getContext()).paper;
        fragmentView.setBackgroundColor(paper);
        View listView = fragmentView.findViewById(android.R.id.list);
        if (!(listView instanceof ListView)) return;
        ListView list = (ListView) listView;
        list.setDivider(null);
        list.setDividerHeight(0);
        list.setSelector(android.R.color.transparent);
        list.setBackgroundColor(paper);
        list.setClipToPadding(false);
        list.setScrollBarStyle(View.SCROLLBARS_OUTSIDE_OVERLAY);

        int bottomInset = 0;
        View parent = (View) fragmentView.getParent();
        if (parent != null && parent.getTag(R.id.stream_settings) instanceof Integer) {
            bottomInset = (Integer) parent.getTag(R.id.stream_settings);
        }
        applyListPadding(list, bottomInset);
        list.setOnApplyWindowInsetsListener((v, insets) -> {
            int[] safe = FlashLinkDesign.safeInsets(insets);
            applyListPadding((ListView) v, safe[3]);
            return insets;
        });
        list.requestApplyInsets();
    }

    public static void stylePreferences(PreferenceScreen screen) {
        if (screen == null) return;
        Preference input = screen.findPreference("category_input_settings");
        if (input instanceof PreferenceCategory && screen.findPreference(FlashLinkTrackpadPreferences.KEY) == null) {
            Preference sensitivity = new Preference(screen.getContext()) {
                @Override protected View onCreateView(ViewGroup parent) {
                    // Keep the same card background as adjacent settings, with the slider as its content.
                    LinearLayout card = (LinearLayout) super.onCreateView(parent);
                    card.removeAllViews();
                    FlashLinkTrackpadSlider slider = new FlashLinkTrackpadSlider(getContext(), FlashLinkDesign.of(getContext()));
                    int side = dp(getContext(), 16);
                    slider.setPadding(side, dp(getContext(), 14), side, 0);
                    card.addView(slider);
                    return card;
                }
            };
            sensitivity.setKey(FlashLinkTrackpadPreferences.KEY);
            sensitivity.setTitle(FlashLinkTrackpadSlider.TITLE);
            sensitivity.setPersistent(false);
            ((PreferenceCategory) input).addPreference(sensitivity);
        }
        Preference uiCategory = screen.findPreference("category_ui_settings");
        if (uiCategory instanceof PreferenceCategory) {
            Preference smallIcons = ((PreferenceCategory) uiCategory).findPreference("checkbox_small_icon_mode");
            if (smallIcons != null) {
                ((PreferenceCategory) uiCategory).removePreference(smallIcons);
            }
        }
        // FlashLink manages virtual wheel and virtual gamepad from the in-stream Control Center.
        Preference legacyOsc = screen.findPreference("category_onscreen_controls");
        if (legacyOsc != null) {
            screen.removePreference(legacyOsc);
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

    private static int dp(android.content.Context context, int value) {
        return Math.round(value * context.getResources().getDisplayMetrics().density);
    }
}
