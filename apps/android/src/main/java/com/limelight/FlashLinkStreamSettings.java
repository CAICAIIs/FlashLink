// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Vibrator;
import android.preference.CheckBoxPreference;
import android.preference.DialogPreference;
import android.preference.ListPreference;
import android.preference.Preference;
import android.preference.PreferenceCategory;
import android.preference.PreferenceFragment;
import android.preference.PreferenceGroup;
import android.view.Display;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.ListView;
import android.widget.LinearLayout;
import android.widget.TextView;

import com.limelight.preferences.PreferenceConfiguration;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;

/** Playback defaults shared with the in-stream controls. Each page has its own back stack entry. */
public final class FlashLinkStreamSettings extends Activity {
    private static final int MAX_LIST_WIDTH_DP = 760;
    private static final String PAGE = "dev.flashlink.settingsPage";

    @Override protected void onCreate(Bundle state) {
        FlashLinkDesign.applyAccent(this);
        super.onCreate(state);
        setContentView(R.layout.activity_stream_settings);
        configureActivity(this);
        if (state == null) {
            getFragmentManager().beginTransaction().add(R.id.stream_settings, new Page()).commit();
        }
    }

    public static final class Page extends PreferenceFragment {
        private AlertDialog qualityDialog;
        private Preference picture;

        @Override public void onCreate(Bundle state) {
            super.onCreate(state);
            Activity activity = getActivity();
            // Preserve the last confirmed automatic size when merely viewing settings.
            // Game recalculates Auto for the current display before the next connection.
            if (FlashLinkDisplaySettings.tier(activity) != FlashLinkVideoMode.Tier.AUTO) {
                FlashLinkDisplaySettings.refresh(activity);
            }
            // Run Moonlight's legacy value migrations before inflating any XML defaults.
            PreferenceConfiguration.readPreferences(activity);
            String page = activity.getIntent().getStringExtra(PAGE);
            if ("peripherals".equals(page)) {
                activity.setTitle(R.string.fl_peripherals);
                addPreferencesFromResource(R.xml.fl_playback_peripherals);
                configurePeripherals();
            } else if ("advanced".equals(page)) {
                activity.setTitle(R.string.fl_advanced);
                addPreferencesFromResource(R.xml.fl_playback_advanced);
                configureAdvanced();
            } else {
                activity.setTitle(R.string.fl_settings_title);
                addPreferencesFromResource(R.xml.fl_playback);
                configurePlayback();
            }
            styleGroup(getPreferenceScreen());
        }

        @Override public void onResume() {
            super.onResume();
            // The in-stream controls can update these preferences while this page is away.
            if (picture != null) updatePictureSummary();
        }

        @Override public void onViewCreated(View view, Bundle state) {
            super.onViewCreated(view, state);
            TextView title = getActivity().findViewById(R.id.fl_settings_title);
            title.setText(getActivity().getTitle());
            styleList(view);
        }

        @Override public void onDestroyView() {
            if (qualityDialog != null) {
                qualityDialog.dismiss();
                qualityDialog = null;
            }
            super.onDestroyView();
        }

        private void updatePictureSummary() {
            Activity activity = getActivity();
            FlashLinkQuality current = FlashLinkDisplaySettings.quality(activity);
            FlashLinkVideoMode.Choice choice = new FlashLinkVideoMode.Choice(FlashLinkDisplaySettings.tier(activity),
                    new FlashLinkVideoMode(current.width, current.height), false);
            picture.setSummary(current.playbackSummary(choice.label()));
        }

        private void configurePlayback() {
            picture = findPreference("quality");
            picture.setOnPreferenceClickListener(pref -> {
                Activity activity = getActivity();
                FlashLinkQuality active = FlashLinkDisplaySettings.quality(activity);
                qualityDialog = new FlashLinkQualityDialog(activity, active, selected -> {
                    PreferenceConfiguration.saveStreamQuality(activity, selected.width, selected.height,
                            selected.fps, selected.bitrateKbps);
                }).show();
                // Refresh after the dialog has persisted both the dimensions and the selected tier.
                qualityDialog.setOnDismissListener(dialog -> {
                    if (dialog != qualityDialog) return;
                    qualityDialog = null;
                    updatePictureSummary();
                });
                return true;
            });
            FlashLinkAudio.addPreferences((PreferenceCategory) findPreference("picture_and_sound"));
            addSensitivity((PreferenceCategory) findPreference("touch"));
            for (String key : new String[]{"peripherals", "advanced"}) {
                findPreference(key).setOnPreferenceClickListener(pref -> {
                    startActivity(new Intent(getActivity(), FlashLinkStreamSettings.class).putExtra(PAGE, pref.getKey()));
                    return true;
                });
            }
        }

        private void configureAdvanced() {
            Activity activity = getActivity();
            PackageManager pm = activity.getPackageManager();
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
                    !pm.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE) ||
                    pm.hasSystemFeature("com.amazon.software.fireos")) {
                remove("playback", "checkbox_enable_pip");
            }

            Display display = activity.getWindowManager().getDefaultDisplay();
            FlashLinkVideoCapabilities codecs = FlashLinkVideoCapabilities.read();
            configureFormats((ListPreference) findPreference("video_format"), codecs);
            if ((codecs.hevcHdr || codecs.av1Hdr) && supportsHdr10(display) &&
                    !PreferenceConfiguration.isShieldAtvFirmwareWithBrokenHdr()) {
                enableFor("video_format", "checkbox_enable_hdr", codecs::supportsHdr);
            } else {
                remove("video", "checkbox_enable_hdr");
            }
            enableFor("frame_pacing", "checkbox_reduce_refresh_rate", "balanced"::equals);
            if (!FlashLinkQuality.hasExtraRates(getResources().getStringArray(R.array.fps_values),
                    FlashLinkQualityDialog.maxRefreshRate(display))) {
                remove("smoothness", "checkbox_unlock_fps");
            }
        }

        private static void configureFormats(ListPreference formats, FlashLinkVideoCapabilities codecs) {
            List<CharSequence> entries = new ArrayList<>();
            List<CharSequence> values = new ArrayList<>();
            for (int i = 0; i < formats.getEntryValues().length; i++) {
                String value = formats.getEntryValues()[i].toString();
                boolean available = !("forceav1".equals(value) && !codecs.av1 ||
                        "forceh265".equals(value) && !codecs.hevc);
                // Preserve a saved choice from another device and make its fallback explicit.
                if (!available && !value.equals(formats.getValue())) continue;
                entries.add(formats.getEntries()[i] + (available ? "" : "（本机不支持，将回退）"));
                values.add(value);
            }
            formats.setEntries(entries.toArray(new CharSequence[0]));
            formats.setEntryValues(values.toArray(new CharSequence[0]));
        }

        private static boolean supportsHdr10(Display display) {
            Display.HdrCapabilities caps = display.getHdrCapabilities();
            if (caps == null) return false;
            for (int type : caps.getSupportedHdrTypes()) {
                if (type == Display.HdrCapabilities.HDR_TYPE_HDR10) return true;
            }
            return false;
        }

        private void enableFor(String listKey, String dependentKey, Predicate<String> enabled) {
            ListPreference list = (ListPreference) findPreference(listKey);
            Preference dependent = findPreference(dependentKey);
            dependent.setEnabled(enabled.test(list.getValue()));
            list.setOnPreferenceChangeListener((pref, next) -> {
                dependent.setEnabled(enabled.test((String) next));
                return true;
            });
        }

        private void configurePeripherals() {
            PackageManager pm = getActivity().getPackageManager();
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || pm.hasSystemFeature("com.nvidia.feature.shield")) {
                remove("mouse", "checkbox_absolute_mouse_mode");
            }
            if (!pm.hasSystemFeature(PackageManager.FEATURE_USB_HOST)) {
                getPreferenceScreen().removePreference(findPreference("usb"));
            }
            // ControllerHandler skips InputDevice sensors on Android 12L (API 32).
            if (Build.VERSION.SDK_INT != Build.VERSION_CODES.S && Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                remove("feedback", "checkbox_gamepad_motion_sensors");
            } else if (Build.VERSION.SDK_INT == Build.VERSION_CODES.S) {
                findPreference("checkbox_gamepad_motion_sensors").setSummary("Android 12 仅尝试读取索尼和任天堂手柄的体感数据");
            }
            if (!pm.hasSystemFeature(PackageManager.FEATURE_SENSOR_ACCELEROMETER) &&
                    !pm.hasSystemFeature(PackageManager.FEATURE_SENSOR_GYROSCOPE)) {
                remove("feedback", "checkbox_gamepad_motion_fallback");
            }
            Vibrator vibrator = getActivity().getSystemService(Vibrator.class);
            if (vibrator == null || !vibrator.hasVibrator()) {
                remove("feedback", "seekbar_vibrate_fallback_strength");
                remove("feedback", "checkbox_vibrate_fallback");
                remove("feedback", "checkbox_vibrate_osc");
            } else if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || !vibrator.hasAmplitudeControl()) {
                remove("feedback", "seekbar_vibrate_fallback_strength");
            }
            PreferenceGroup feedback = (PreferenceGroup) findPreference("feedback");
            if (feedback.getPreferenceCount() == 0) getPreferenceScreen().removePreference(feedback);
        }

        private void remove(String group, String key) {
            ((PreferenceGroup) findPreference(group)).removePreference(findPreference(key));
        }
    }

    private static void configureActivity(Activity activity) {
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

    private static void styleList(View fragmentView) {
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

    private static void addSensitivity(PreferenceCategory input) {
        Preference sensitivity = new Preference(input.getContext()) {
            @Override protected View onCreateView(ViewGroup parent) {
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
        input.addPreference(sensitivity);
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
                if (pref instanceof DialogPreference) {
                    ((DialogPreference) pref).setNegativeButtonText("取消");
                    ((DialogPreference) pref).setPositiveButtonText("确定");
                }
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
