// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.preference.ListPreference;
import android.preference.PreferenceCategory;
import android.preference.PreferenceManager;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.TextView;

/** The settings screen and the player use the same two persisted choices. */
public final class FlashLinkAudio {
    // The player overlay sits on video, so it always uses the dark palette.
    static final String PREFLIGHT = "dev.flashlink.audioPreflight";
    static final String MANAGED = "dev.flashlink.managedAudio";
    private static final String ROUTE = "flashlink_audio_route";
    private static final String AFTER = "flashlink_audio_after";
    static final String CONTROLLER = "controller";
    static final String HOST = "host";
    private static final String BOTH = "both";
    private static final String[] ROUTES = {BOTH, CONTROLLER, HOST};
    private static final String[] DESTINATIONS = {"两端同时播放", "仅手机或平板播放", "仅电脑播放"};
    private static final String[] POLICIES = {"sync", "mute"};
    private static final String[] ACTIONS = {"跟随本机媒体音量", "保持电脑静音"};

    private FlashLinkAudio() { }

    static boolean knownManaged(Context context, String fingerprint) {
        return PreferenceManager.getDefaultSharedPreferences(context)
                .getBoolean("flashlink_has_audio_" + fingerprint, false);
    }

    static void rememberManaged(Context context, String fingerprint) {
        if (!knownManaged(context, fingerprint)) {
            PreferenceManager.getDefaultSharedPreferences(context).edit()
                    .putBoolean("flashlink_has_audio_" + fingerprint, true).apply();
        }
    }

    static String route(Context context) {
        SharedPreferences prefs = PreferenceManager.getDefaultSharedPreferences(context);
        String value = prefs.getString(ROUTE, null);
        if (value == null) {
            // Honor the old "play audio on PC" setting when present. New installs play on both.
            return prefs.getBoolean("checkbox_host_audio", true) ? BOTH : CONTROLLER;
        }
        return CONTROLLER.equals(value) || HOST.equals(value) ? value : BOTH;
    }

    static String after(Context context) {
        String value = PreferenceManager.getDefaultSharedPreferences(context).getString(AFTER, "sync");
        return "mute".equals(value) ? "mute" : "sync";
    }

    public static void addPreferences(PreferenceCategory category) {
        addPreference(category, ROUTE, "声音播放位置", ROUTES, DESTINATIONS, route(category.getContext()));
        addPreference(category, AFTER, "断开后的电脑声音", POLICIES, ACTIONS, after(category.getContext()));
    }

    private static void addPreference(PreferenceCategory category, String key, String title,
                                      String[] values, String[] labels, String current) {
        ListPreference pref = new ListPreference(category.getContext());
        pref.setKey(key);
        pref.setTitle(title);
        pref.setDialogTitle(title);
        pref.setEntries(labels);
        pref.setEntryValues(values);
        pref.setDefaultValue(current);
        pref.setSummary(AFTER.equals(key) ? "%s · 需 Windows 主机支持声音控制" : "%s");
        category.addPreference(pref);
    }

    static void show(FlashLinkGame game) {
        if (!game.getIntent().getBooleanExtra(MANAGED, false)) {
            notice(game, "串流声音",
                    "当前连接使用兼容音频模式。要在串流中切换播放位置或控制断开后的电脑音量，请确认 Windows 主机已更新、声音控制通道可用后重新连接。");
            return;
        }
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(game, true);
        Context context = builder.getContext();
        FlashLinkDesign.Palette palette = FlashLinkDesign.of(context);
        ScrollView scroll = new ScrollView(context);
        LinearLayout panel = new LinearLayout(context);
        panel.setOrientation(LinearLayout.VERTICAL);
        int pad = FlashLinkDesign.dp(game, 20);
        panel.setPadding(pad, FlashLinkDesign.dp(game, 8), pad, FlashLinkDesign.dp(game, 4));
        scroll.addView(panel);
        RadioGroup route = group(context, palette, panel, "声音播放位置", ROUTES, DESTINATIONS, route(game));
        RadioGroup after = group(context, palette, panel, "断开后的电脑声音", POLICIES, ACTIONS, after(game));
        AlertDialog dialog = builder.setTitle("串流声音").setView(scroll)
                .setNegativeButton("取消", null)
                .setPositiveButton("应用", (d, which) -> {
                    String playback = (String) route.findViewById(route.getCheckedRadioButtonId()).getTag();
                    String disconnect = (String) after.findViewById(after.getCheckedRadioButtonId()).getTag();
                    PreferenceManager.getDefaultSharedPreferences(game).edit()
                            .putString(ROUTE, playback).putString(AFTER, disconnect).apply();
                    game.audioChanged();
                }).create();
        dialog.show();
        FlashLinkDesign.styleDialog(dialog, game, palette.surface, FlashLinkDesign.RADIUS_LG, 408);
        FlashLinkDesign.tintDialogButtons(dialog, palette.accentText, palette.muted);
    }

    private static void notice(Context context, String title, String message) {
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(context, true);
        FlashLinkDesign.Palette palette = FlashLinkDesign.of(builder.getContext());
        AlertDialog dialog = builder.setTitle(title).setMessage(message)
                .setPositiveButton("确定", null).create();
        dialog.show();
        FlashLinkDesign.styleDialog(dialog, context, palette.surface, FlashLinkDesign.RADIUS_LG, 408);
        FlashLinkDesign.tintDialogButtons(dialog, palette.accentText, palette.muted);
    }

    private static RadioGroup group(Context context, FlashLinkDesign.Palette palette, LinearLayout panel, String title,
                                    String[] values, String[] labels, String current) {
        TextView heading = new TextView(context);
        heading.setText(title);
        heading.setTextColor(palette.ink);
        heading.setTextSize(15);
        heading.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        heading.setPadding(0, FlashLinkDesign.dp(context, 14), 0, FlashLinkDesign.dp(context, 4));
        panel.addView(heading);
        RadioGroup group = new RadioGroup(context);
        ColorStateList tint = new ColorStateList(
                new int[][]{{android.R.attr.state_checked}, {}},
                new int[]{palette.accent, palette.offline});
        for (int i = 0; i < values.length; i++) {
            RadioButton option = new RadioButton(context);
            option.setId(View.generateViewId());
            option.setTag(values[i]);
            option.setText(labels[i]);
            option.setTextColor(palette.ink);
            option.setTextSize(15);
            option.setButtonTintList(tint);
            option.setMinHeight(FlashLinkDesign.dp(context, 48));
            group.addView(option);
            if (current.equals(values[i])) group.check(option.getId());
        }
        panel.addView(group);
        return group;
    }
}
