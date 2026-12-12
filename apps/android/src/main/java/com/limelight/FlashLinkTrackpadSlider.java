// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.os.Build;
import android.preference.PreferenceManager;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;

/** Live sensitivity control shared by playback settings and the streaming overlay. */
public final class FlashLinkTrackpadSlider extends LinearLayout
        implements SharedPreferences.OnSharedPreferenceChangeListener {
    static final String TITLE = "触控板灵敏度";
    private final SeekBar slider;
    private final TextView value;

    public FlashLinkTrackpadSlider(Context context, FlashLinkDesign.Palette palette) {
        super(context);
        setOrientation(VERTICAL);
        LinearLayout header = new LinearLayout(context);
        header.setGravity(Gravity.CENTER_VERTICAL);
        TextView label = new TextView(context);
        label.setText(TITLE);
        label.setTextColor(palette.ink);
        label.setTextSize(15);
        label.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        header.addView(label, new LayoutParams(0, LayoutParams.WRAP_CONTENT, 1));
        value = new TextView(context);
        value.setTextColor(palette.accentText);
        value.setTextSize(14);
        value.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        header.addView(value);
        addView(header);

        slider = new SeekBar(context);
        slider.setMax(FlashLinkTrackpadPreferences.MAX - FlashLinkTrackpadPreferences.MIN);
        slider.setKeyProgressIncrement(1);
        ColorStateList tint = ColorStateList.valueOf(palette.accent);
        slider.setThumbTintList(tint);
        slider.setProgressTintList(tint);
        slider.setProgressBackgroundTintList(ColorStateList.valueOf(palette.outline));
        slider.setContentDescription(TITLE);
        addView(slider, new LayoutParams(LayoutParams.MATCH_PARENT, FlashLinkDesign.dp(context, 48)));
        slider.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar bar, int progress, boolean fromUser) {
                if (fromUser) {
                    FlashLinkTrackpadPreferences.write(context, progress + FlashLinkTrackpadPreferences.MIN);
                }
            }
            @Override public void onStartTrackingTouch(SeekBar bar) {}
            @Override public void onStopTrackingTouch(SeekBar bar) {}
        });
        refresh();
    }

    private void refresh() {
        int tenths = FlashLinkTrackpadPreferences.read(getContext());
        slider.setProgress(tenths - FlashLinkTrackpadPreferences.MIN);
        String multiplier = FlashLinkTrackpadPreferences.format(tenths);
        value.setText(multiplier);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            slider.setStateDescription(multiplier);
        } else {
            slider.setContentDescription(TITLE + " " + multiplier);
        }
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        PreferenceManager.getDefaultSharedPreferences(getContext()).registerOnSharedPreferenceChangeListener(this);
        refresh();
    }

    @Override protected void onDetachedFromWindow() {
        PreferenceManager.getDefaultSharedPreferences(getContext()).unregisterOnSharedPreferenceChangeListener(this);
        super.onDetachedFromWindow();
    }

    @Override public void onSharedPreferenceChanged(SharedPreferences prefs, String key) {
        if (key == null || FlashLinkTrackpadPreferences.KEY.equals(key)) refresh();
    }
}
