// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Build;
import android.text.Editable;
import android.text.InputType;
import android.text.SpannableString;
import android.text.Spanned;
import android.text.TextWatcher;
import android.text.style.RelativeSizeSpan;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.DisplayCutout;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.ScrollView;
import android.widget.Spinner;
import android.widget.TextView;

import com.limelight.preferences.PreferenceConfiguration;

import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.Supplier;

/** One editor for the next connection and for negotiated changes to a live stream. */
final class FlashLinkQualityDialog {
    private final FlashLinkDesign.Palette palette;
    private final Activity activity;
    private final Consumer<FlashLinkQuality> apply;
    private final Function<FlashLinkQuality, String> liveRestriction;
    private final FlashLinkQuality active;
    private final AlertDialog.Builder builder;
    private final LinearLayout form;

    FlashLinkQualityDialog(FlashLinkGame game, FlashLinkQuality active) {
        this(game, active, game::applyQuality, game::liveQualityRestriction);
    }

    FlashLinkQualityDialog(Activity activity, FlashLinkQuality active, Consumer<FlashLinkQuality> save) {
        this(activity, active, save, null);
    }

    private FlashLinkQualityDialog(Activity activity, FlashLinkQuality active, Consumer<FlashLinkQuality> apply,
                                   Function<FlashLinkQuality, String> liveRestriction) {
        this.activity = activity;
        this.apply = apply;
        this.liveRestriction = liveRestriction;
        this.active = active;
        builder = FlashLinkDesign.dialogBuilder(activity, liveRestriction != null);
        palette = FlashLinkDesign.of(builder.getContext());
        form = new LinearLayout(builder.getContext());
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(dp(24), dp(12), dp(24), 0);
    }

    static float maxRefreshRate(Display display) {
        float maxRefresh = display.getRefreshRate();
        for (Display.Mode mode : display.getSupportedModes()) {
            maxRefresh = Math.max(maxRefresh, mode.getRefreshRate());
        }
        return maxRefresh;
    }

    private static void addNativeSize(Set<String> sizes, int width, int height) {
        int w = Math.max(width, height), h = Math.min(width, height);
        if (h <= 0) return;
        sizes.add(w + "x" + h);
        if (w != h && PreferenceConfiguration.isSquarishScreen(w, h)) sizes.add(h + "x" + w);
    }

    private List<String> resolutions(String current) {
        Display display = activity.getWindowManager().getDefaultDisplay();
        Set<String> nativeSizes = new LinkedHashSet<>();
        int maxWidth = 1280;
        for (Display.Mode mode : display.getSupportedModes()) {
            int w = mode.getPhysicalWidth(), h = mode.getPhysicalHeight();
            maxWidth = Math.max(maxWidth, Math.max(w, h));
            addNativeSize(nativeSizes, w, h);
        }
        // Preserve cutout-safe and foldable choices from the original settings screen.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowInsets insets = activity.getWindow().getDecorView().getRootWindowInsets();
            DisplayCutout cutout = insets == null ? null : insets.getDisplayCutout();
            if (cutout != null) {
                DisplayMetrics metrics = new DisplayMetrics();
                display.getRealMetrics(metrics);
                addNativeSize(nativeSizes,
                        metrics.widthPixels - cutout.getSafeInsetLeft() - cutout.getSafeInsetRight(),
                        metrics.heightPixels - cutout.getSafeInsetTop() - cutout.getSafeInsetBottom());
            }
        }
        if (liveRestriction == null) {
            // Decoder ranges can be unreliable. Never filter out panel modes or a saved value.
            maxWidth = Math.max(maxWidth, FlashLinkVideoCapabilities.read().maxWidth);
        }
        Set<String> sizes = new LinkedHashSet<>();
        for (String size : activity.getResources().getStringArray(R.array.resolution_values)) {
            if (liveRestriction != null || Integer.parseInt(size.split("x")[0]) <= maxWidth) sizes.add(size);
        }
        sizes.addAll(nativeSizes);
        sizes.add(current);
        return new ArrayList<>(sizes);
    }

    AlertDialog show() {
        RadioGroup quality = qualityOptions();
        EditText custom = new EditText(builder.getContext());
        custom.setSingleLine();
        custom.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_DECIMAL);
        custom.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        custom.setHint("0.5–150 Mbps");
        custom.setContentDescription("自定义码率，单位 Mbps");
        custom.setTextColor(palette.ink);
        custom.setHintTextColor(palette.muted);
        custom.setText(FlashLinkQuality.mbps(active.bitrateKbps));
        custom.setSelectAllOnFocus(true);
        LinearLayout customRow = row("码率 (Mbps)", custom);
        customRow.setVisibility(active.preset() == FlashLinkQuality.Preset.CUSTOM ? View.VISIBLE : View.GONE);

        String currentSize = active.width + "x" + active.height;
        List<String> sizes = resolutions(currentSize);
        Display.Mode mode = activity.getWindowManager().getDefaultDisplay().getMode();
        int longEdge = Math.max(mode.getPhysicalWidth(), mode.getPhysicalHeight());
        int shortEdge = Math.min(mode.getPhysicalWidth(), mode.getPhysicalHeight());
        String nativeSize = longEdge + "x" + shortEdge;
        List<String> labels = new ArrayList<>();
        for (String size : sizes) {
            labels.add(size.replace("x", " × ") + (size.equals(nativeSize) ? "（本机）" : ""));
        }
        Spinner resolution = selector("分辨率", labels, sizes.indexOf(currentSize));

        List<Integer> rates = active.frameRates(activity.getResources().getStringArray(R.array.fps_values),
                maxRefreshRate(activity.getWindowManager().getDefaultDisplay()),
                PreferenceConfiguration.readPreferences(activity).unlockFps);
        labels = new ArrayList<>();
        for (int rate : rates) labels.add(rate + " 帧/秒");
        Spinner fps = selector("帧率", labels, rates.indexOf(active.fps));

        TextView reason = new TextView(builder.getContext());
        reason.setTextColor(palette.muted);
        reason.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        form.addView(reason);

        ScrollView scroll = new ScrollView(builder.getContext());
        scroll.addView(form);
        AlertDialog dialog = builder.setTitle("画面设置").setView(scroll)
                .setNegativeButton("取消", null).setPositiveButton("应用", null).create();
        dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN |
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        dialog.show();
        dialog.getWindow().setBackgroundDrawable(shape(palette.surface, (int) FlashLinkDesign.RADIUS_LG));
        int width = Math.min(dp(408), activity.getWindow().getDecorView().getWidth() - dp(24));
        if (width > 0) dialog.getWindow().setLayout(width, WindowManager.LayoutParams.WRAP_CONTENT);
        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).setTextColor(palette.muted);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setTextColor(new ColorStateList(
                new int[][]{{-android.R.attr.state_enabled}, {}}, new int[]{palette.offline, palette.accentText}));
        Supplier<FlashLinkQuality> selection = () -> {
            RadioButton checked = quality.findViewById(quality.getCheckedRadioButtonId());
            FlashLinkQuality.Preset preset = (FlashLinkQuality.Preset) checked.getTag();
            int kbps = preset.kbps;
            if (preset == FlashLinkQuality.Preset.CUSTOM) {
                try {
                    kbps = new BigDecimal(custom.getText().toString().trim().replace(',', '.'))
                            .movePointRight(3).intValueExact();
                    if (!FlashLinkLiveSetting.Kind.BITRATE.valid(kbps)) return null;
                } catch (ArithmeticException | NumberFormatException invalid) {
                    return null;
                }
            }
            String[] size = sizes.get(resolution.getSelectedItemPosition()).split("x");
            return new FlashLinkQuality(Integer.parseInt(size[0]), Integer.parseInt(size[1]),
                    rates.get(fps.getSelectedItemPosition()), kbps);
        };
        Runnable updateAction = () -> {
            FlashLinkQuality target = selection.get();
            String message = target == null ? "请输入 0.5–150 Mbps，最多三位小数"
                    : liveRestriction == null ? null : liveRestriction.apply(target);
            reason.setText(message);
            reason.setVisibility(message == null ? View.GONE : View.VISIBLE);
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(message == null && !active.equals(target));
        };
        AdapterView.OnItemSelectedListener changed = new AdapterView.OnItemSelectedListener() {
            @Override public void onItemSelected(AdapterView<?> parent, View view, int index, long id) {
                updateAction.run();
            }
            @Override public void onNothingSelected(AdapterView<?> parent) {}
        };
        resolution.setOnItemSelectedListener(changed);
        fps.setOnItemSelectedListener(changed);
        quality.setOnCheckedChangeListener((group, id) -> {
            boolean customSelected = group.findViewById(id).getTag() == FlashLinkQuality.Preset.CUSTOM;
            if (!customSelected && custom.hasFocus()) {
                activity.getSystemService(InputMethodManager.class).hideSoftInputFromWindow(custom.getWindowToken(), 0);
                custom.clearFocus();
            }
            customRow.setVisibility(customSelected ? View.VISIBLE : View.GONE);
            updateAction.run();
        });
        custom.addTextChangedListener(new TextWatcher() {
            @Override public void afterTextChanged(Editable text) { updateAction.run(); }
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
        });
        updateAction.run();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            FlashLinkQuality selected = selection.get();
            if (selected == null) {
                custom.setError("请输入 0.5–150 Mbps，最多三位小数");
                return;
            }
            dialog.dismiss();
            apply.accept(selected);
        });
        return dialog;
    }

    private RadioGroup qualityOptions() {
        Context context = builder.getContext();
        TextView title = new TextView(context);
        title.setText("画质");
        title.setTextColor(palette.accentText);
        title.setTextSize(14);
        title.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        form.addView(title);
        RadioGroup choices = new RadioGroup(context);
        choices.setId(View.generateViewId());
        title.setLabelFor(choices.getId());
        choices.setOrientation(LinearLayout.HORIZONTAL);
        choices.setBaselineAligned(false);
        LinearLayout.LayoutParams size = new LinearLayout.LayoutParams(-1, -2);
        size.setMargins(0, dp(6), 0, dp(6));
        form.addView(choices, size);
        for (FlashLinkQuality.Preset preset : FlashLinkQuality.Preset.values()) {
            RadioButton chip = new RadioButton(context);
            chip.setId(View.generateViewId());
            chip.setTag(preset);
            if (preset == FlashLinkQuality.Preset.CUSTOM) {
                chip.setText(preset.label);
            } else {
                SpannableString label = new SpannableString(preset.label + "\n" + FlashLinkQuality.mbps(preset.kbps) + " Mbps");
                label.setSpan(new RelativeSizeSpan(0.8f), preset.label.length() + 1, label.length(),
                        Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
                chip.setText(label);
            }
            chip.setButtonDrawable(null);
            chip.setPadding(0, dp(6), 0, dp(6));
            chip.setGravity(Gravity.CENTER);
            chip.setMinimumHeight(dp(48));
            chip.setTextColor(palette.ink);
            chip.setTextSize(14);
            StateListDrawable background = new StateListDrawable();
            GradientDrawable selected = shape(palette.soft, (int) FlashLinkDesign.RADIUS_SM);
            selected.setStroke(dp(1), palette.accent);
            background.addState(new int[]{android.R.attr.state_checked}, selected);
            background.addState(new int[]{}, shape(FlashLinkDesign.mix(palette.surface, palette.accent, 0.10f), (int) FlashLinkDesign.RADIUS_SM));
            chip.setBackground(new RippleDrawable(
                    ColorStateList.valueOf(FlashLinkDesign.alpha(palette.accent, 0.20f)), background, null));
            RadioGroup.LayoutParams params = new RadioGroup.LayoutParams(0, LinearLayout.LayoutParams.MATCH_PARENT, 1);
            if (choices.getChildCount() > 0) params.setMarginStart(dp(4));
            choices.addView(chip, params);
            if (active.preset() == preset) choices.check(chip.getId());
        }
        return choices;
    }

    private GradientDrawable shape(int color, int radius) {
        return FlashLinkDesign.shape(color, radius, activity);
    }

    private LinearLayout row(String name, View control) {
        Context context = builder.getContext();
        LinearLayout row = new LinearLayout(context);
        row.setGravity(Gravity.CENTER_VERTICAL);
        form.addView(row);
        TextView label = new TextView(context);
        label.setText(name);
        label.setTextColor(palette.muted);
        label.setTextSize(14);
        row.addView(label, new LinearLayout.LayoutParams(dp(86), -2));
        control.setId(View.generateViewId());
        label.setLabelFor(control.getId());
        control.setMinimumHeight(dp(48));
        row.addView(control, new LinearLayout.LayoutParams(0, -2, 1f));
        return row;
    }

    private Spinner selector(String name, List<String> choices, int selected) {
        Context context = builder.getContext();
        Spinner spinner = new Spinner(context, Spinner.MODE_DROPDOWN);
        spinner.setContentDescription(name);
        ArrayAdapter<String> adapter = new ArrayAdapter<>(context, android.R.layout.simple_spinner_item, choices);
        adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
        spinner.setAdapter(adapter);
        spinner.setSelection(selected);
        row(name, spinner);
        return spinner;
    }

    private int dp(int value) {
        return Math.round(value * activity.getResources().getDisplayMetrics().density);
    }
}
