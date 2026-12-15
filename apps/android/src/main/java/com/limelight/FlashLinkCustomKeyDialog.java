// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.text.Editable;
import android.text.TextUtils;
import android.text.TextWatcher;
import android.util.DisplayMetrics;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

/**
 * Centered modal editor for creating custom shortcuts with fixed preview/action bars
 * and categorized, responsive key grids.
 */
final class FlashLinkCustomKeyDialog {
    private enum Recording { OFF, CHOOSE, PHONE, COMPUTER }

    interface RecordingListener {
        void recorded(int vk, byte modifiers);

        /** The input method only produced text, which has no key code to record. */
        void unsupported();
        void unavailable(String message);
        void status(String message);
    }

    interface Host {
        Activity activity();
        void startKeyRecording(boolean computer, RecordingListener listener);
        void stopKeyRecording(boolean computer);
        boolean routeRecordingKey(KeyEvent event);
    }

    private static final int WRAP = LinearLayout.LayoutParams.WRAP_CONTENT;
    private static final int MATCH = LinearLayout.LayoutParams.MATCH_PARENT;

    private final Host host;
    private final Activity activity;
    private final FlashLinkCustomKeysStore store;
    private final Runnable onUserClosed;
    private final FlashLinkDesign.Palette palette;

    private EditorDialog dialog;
    private Context dialogContext;
    private BoundedColumn root;
    private LinearLayout keyContainer;
    private ScrollView keyScroll;
    private TextView previewBadge;
    private TextView clearButton;
    private TextView recordButton;
    private LinearLayout sourceRow;
    private String computerStatus;
    private LinearLayout modRow;
    private HorizontalScrollView tabScroll;
    // A computer recording is tentative until the phone confirms it.
    private int recordedVk = FlashLinkVirtualKeyboardLayout.VK_NONE;
    private byte recordedModifiers;
    private EditText recordField;
    private TextView[] modifierToggles;
    private TextView[] categoryTabs;
    private TextView hintView;
    private CheckBox pinCheck;
    private TextView saveButton;

    private final List<KeyTile> keyTiles = new ArrayList<>();
    private final List<PresetTile> presetTiles = new ArrayList<>();

    private FlashLinkCustomKeys.Category activeCategory = FlashLinkCustomKeys.Category.COMMON;
    private int draftVk = FlashLinkVirtualKeyboardLayout.VK_NONE;
    private byte draftModifiers;
    private Recording recording = Recording.OFF;
    private boolean dismissedBySystem;
    private String customHint;
    private int innerWidthDp = 360;

    private static final class KeyTile {
        final int vk;
        final TextView view;

        KeyTile(int vk, TextView view) {
            this.vk = vk;
            this.view = view;
        }
    }

    private static final class PresetTile {
        final FlashLinkCustomKeys.Preset preset;
        final TextView view;

        PresetTile(FlashLinkCustomKeys.Preset preset, TextView view) {
            this.preset = preset;
            this.view = view;
        }
    }

    FlashLinkCustomKeyDialog(Host host, FlashLinkCustomKeysStore store, Runnable onUserClosed) {
        this.host = host;
        this.activity = host.activity();
        this.store = store;
        this.onUserClosed = onUserClosed;
        this.palette = FlashLinkDesign.overVideo(activity);
    }

    void show() {
        if (dialog != null || activity.isFinishing() || activity.isDestroyed()) return;
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(activity, true);
        dialogContext = builder.getContext();
        dialog = new EditorDialog(dialogContext, this);

        View content = buildContent();
        dialog.setView(content, 0, 0, 0, 0);
        dialog.setCancelable(true);
        dialog.setCanceledOnTouchOutside(true);
        dialog.setOnDismissListener(d -> handleDismiss());

        Window window = dialog.getWindow();
        if (window != null) {
            window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN
                    | WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        }
        dialog.show();
        applyWindowLayout();
        rebuildKeyGrid();
        refreshDraft();
    }

    /** Dismisses from Activity lifecycle (pause/PiP/destroy) without reopening the side dock. */
    void dismissForSystem() {
        dismissedBySystem = true;
        stopRecording();
        if (dialog != null) {
            if (dialog.isShowing()) dialog.dismiss();
            dialog = null;
        }
    }

    /** Stops an in-progress recording without closing the editor. */
    void cancelRecording() {
        if (recording == Recording.OFF) return;
        if (recording == Recording.PHONE) hideKeyboard();
        recordedVk = FlashLinkVirtualKeyboardLayout.VK_NONE;
        recordedModifiers = 0;
        recording = Recording.OFF;
        customHint = null;
        refreshDraft();
    }

    /** Re-adapts dialog width, height cap, and responsive key columns after rotation. */
    void reconfigure() {
        if (dialog == null || !dialog.isShowing()) return;
        applyWindowLayout();
        rebuildKeyGrid();
        refreshDraft();
    }

    private void handleDismiss() {
        stopRecording();
        dialog = null;
        if (!dismissedBySystem && onUserClosed != null) {
            onUserClosed.run();
        }
    }

    private void applyWindowLayout() {
        if (dialog == null) return;
        Window window = dialog.getWindow();
        if (window == null) return;
        DisplayMetrics dm = activity.getResources().getDisplayMetrics();
        int screenWidthDp = Math.round(dm.widthPixels / dm.density);
        int dialogWidthDp = Math.min(540, Math.max(280, screenWidthDp - 24));
        int dialogWidthPx = Math.min(dp(dialogWidthDp), dm.widthPixels - dp(16));
        int maxHeightPx = Math.max(dp(240), dm.heightPixels - dp(24));
        innerWidthDp = Math.max(240, Math.round(dialogWidthPx / dm.density) - 28);
        if (root != null) root.setMaxHeight(maxHeightPx);
        window.setBackgroundDrawable(FlashLinkDesign.shape(palette.surface, FlashLinkDesign.RADIUS_LG, activity));
        window.setLayout(dialogWidthPx, WindowManager.LayoutParams.WRAP_CONTENT);
    }

    private View buildContent() {
        LinearLayout header = buildHeader();
        View topRule = divider();
        keyScroll = new ScrollView(dialogContext);
        keyScroll.setFillViewport(false);
        keyScroll.setVerticalScrollBarEnabled(true);
        keyContainer = new LinearLayout(dialogContext);
        keyContainer.setOrientation(LinearLayout.VERTICAL);
        keyContainer.setPadding(dp(14), dp(8), dp(14), dp(8));
        keyScroll.addView(keyContainer, new ScrollView.LayoutParams(MATCH, WRAP));

        View bottomRule = divider();
        LinearLayout footer = buildFooter();

        root = new BoundedColumn(dialogContext, header, topRule, keyScroll, bottomRule, footer);
        return root;
    }

    private LinearLayout buildHeader() {
        LinearLayout header = new LinearLayout(dialogContext);
        header.setOrientation(LinearLayout.VERTICAL);
        header.setPadding(dp(14), dp(12), dp(14), dp(8));

        // Top row: live shortcut preview + record trigger.
        LinearLayout top = new LinearLayout(dialogContext);
        top.setOrientation(LinearLayout.HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);

        previewBadge = new TextView(dialogContext);
        previewBadge.setTextSize(15);
        previewBadge.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        previewBadge.setMaxLines(3);
        previewBadge.setEllipsize(TextUtils.TruncateAt.END);
        previewBadge.setGravity(Gravity.CENTER_VERTICAL);
        previewBadge.setPadding(dp(12), dp(6), dp(12), dp(6));
        previewBadge.setMinHeight(dp(40));
        previewBadge.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        LinearLayout.LayoutParams previewParams = new LinearLayout.LayoutParams(0, WRAP, 1f);
        previewParams.setMarginEnd(dp(8));
        top.addView(previewBadge, previewParams);

        clearButton = chipButton("清空", this::clearDraft);
        clearButton.setContentDescription("清空已选按键");
        clearButton.setTextColor(palette.muted);
        LinearLayout.LayoutParams clearParams = new LinearLayout.LayoutParams(dp(48), dp(40));
        clearParams.setMarginEnd(dp(8));
        top.addView(clearButton, clearParams);

        recordButton = chipButton("录制按键", this::toggleRecording);
        recordButton.setPadding(dp(12), 0, dp(12), 0);
        recordButton.setMinHeight(dp(40));
        top.addView(recordButton, new LinearLayout.LayoutParams(WRAP, dp(40)));
        header.addView(top, new LinearLayout.LayoutParams(MATCH, WRAP));

        // Choosing a source must not open a remote prompt or bring up the IME.
        sourceRow = new LinearLayout(dialogContext);
        View local = sourceButton("手机键盘", R.drawable.fl_keyboard, Recording.PHONE);
        View remote = sourceButton("电脑键盘", R.drawable.fl_display, Recording.COMPUTER);
        sourceRow.addView(local, new LinearLayout.LayoutParams(0, dp(44), 1f));
        LinearLayout.LayoutParams remoteParams = new LinearLayout.LayoutParams(0, dp(44), 1f);
        remoteParams.setMarginStart(dp(8));
        sourceRow.addView(remote, remoteParams);
        LinearLayout.LayoutParams sourceParams = new LinearLayout.LayoutParams(MATCH, WRAP);
        sourceParams.topMargin = dp(8);
        header.addView(sourceRow, sourceParams);

        recordField = new EditText(dialogContext) {
            @Override public boolean onKeyPreIme(int keyCode, KeyEvent event) {
                return handleDialogKey(event) || super.onKeyPreIme(keyCode, event);
            }
        };
        recordField.setHint("按下并松开按键或组合键，或点此调出键盘");
        recordField.setTextSize(13);
        recordField.setTextColor(palette.ink);
        recordField.setHintTextColor(palette.muted);
        recordField.setSingleLine(true);
        recordField.setPadding(dp(10), dp(6), dp(10), dp(6));
        recordField.setBackground(FlashLinkDesign.outlined(palette.soft, palette.accent,
                FlashLinkDesign.RADIUS_SM, activity));
        recordField.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable s) {
                if (s.length() == 0) return;
                s.clear();
                if (recording == Recording.PHONE) {
                    setCustomHint("输入法只发送了文本，无法录出键位。请改用物理/蓝牙键盘或在下方直接点选。");
                }
            }
        });
        LinearLayout.LayoutParams fieldParams = new LinearLayout.LayoutParams(MATCH, dp(42));
        fieldParams.topMargin = dp(8);
        header.addView(recordField, fieldParams);

        // Modifier toggles.
        modRow = new LinearLayout(dialogContext);
        modRow.setOrientation(LinearLayout.HORIZONTAL);
        modRow.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams modRowParams = new LinearLayout.LayoutParams(MATCH, WRAP);
        modRowParams.topMargin = dp(8);
        int[] bits = modifierBits();
        String[] names = {"Ctrl", "Alt", "Shift", "Win"};
        modifierToggles = new TextView[bits.length];
        for (int i = 0; i < bits.length; i++) {
            final int bit = bits[i];
            TextView toggle = chipButton(names[i], () -> setDraft(draftVk, (byte) (draftModifiers ^ bit)));
            modifierToggles[i] = toggle;
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(38), 1f);
            if (i > 0) lp.setMarginStart(dp(6));
            modRow.addView(toggle, lp);
        }
        header.addView(modRow, modRowParams);

        // Category tabs.
        tabScroll = new HorizontalScrollView(dialogContext);
        tabScroll.setHorizontalScrollBarEnabled(false);
        tabScroll.setFillViewport(true);
        LinearLayout tabRow = new LinearLayout(dialogContext);
        tabRow.setOrientation(LinearLayout.HORIZONTAL);
        FlashLinkCustomKeys.Category[] categories = FlashLinkCustomKeys.Category.values();
        categoryTabs = new TextView[categories.length];
        for (int i = 0; i < categories.length; i++) {
            final FlashLinkCustomKeys.Category category = categories[i];
            TextView tab = chipButton(category.label, () -> selectCategory(category));
            tab.setTextSize(13);
            tab.setMinWidth(dp(44));
            tab.setPadding(dp(10), 0, dp(10), 0);
            categoryTabs[i] = tab;
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(WRAP, dp(34), 1f);
            lp.setMarginEnd(i < categories.length - 1 ? dp(4) : 0);
            tabRow.addView(tab, lp);
        }
        tabScroll.addView(tabRow, new HorizontalScrollView.LayoutParams(MATCH, WRAP));
        LinearLayout.LayoutParams tabParams = new LinearLayout.LayoutParams(MATCH, WRAP);
        tabParams.topMargin = dp(8);
        header.addView(tabScroll, tabParams);

        return header;
    }

    private LinearLayout buildFooter() {
        LinearLayout footer = new LinearLayout(dialogContext);
        footer.setOrientation(LinearLayout.VERTICAL);
        footer.setPadding(dp(14), dp(8), dp(14), dp(10));

        hintView = new TextView(dialogContext);
        hintView.setTextSize(12);
        hintView.setTextColor(palette.muted);
        hintView.setPadding(dp(2), 0, dp(2), dp(6));
        hintView.setVisibility(View.GONE);
        hintView.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        footer.addView(hintView, new LinearLayout.LayoutParams(MATCH, WRAP));

        LinearLayout actions = new LinearLayout(dialogContext);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        actions.setGravity(Gravity.CENTER_VERTICAL);

        pinCheck = new CheckBox(dialogContext);
        boolean canPin = store.canPin();
        pinCheck.setText(canPin ? "保存并固定" : "固定已满");
        pinCheck.setContentDescription("保存后立即固定到串流画面");
        pinCheck.setTextSize(13);
        pinCheck.setTextColor(canPin ? palette.muted : palette.offline);
        pinCheck.setEnabled(canPin);
        pinCheck.setButtonTintList(new ColorStateList(
                new int[][]{{-android.R.attr.state_enabled}, {android.R.attr.state_checked}, {}},
                new int[]{palette.offline, palette.accent, palette.muted}));
        pinCheck.setMinHeight(dp(44));
        actions.addView(pinCheck, new LinearLayout.LayoutParams(0, WRAP, 1f));

        TextView cancel = chipButton("取消", () -> {
            if (recording == Recording.COMPUTER) stopRecording();
            else if (dialog != null) dialog.dismiss();
        });
        cancel.setTextColor(palette.muted);
        cancel.setPadding(dp(16), 0, dp(16), 0);
        cancel.setMinWidth(dp(68));
        actions.addView(cancel, new LinearLayout.LayoutParams(WRAP, dp(44)));

        saveButton = new TextView(dialogContext);
        saveButton.setText("保存");
        saveButton.setTextSize(14);
        saveButton.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        saveButton.setGravity(Gravity.CENTER);
        saveButton.setPadding(dp(18), 0, dp(18), 0);
        saveButton.setMinWidth(dp(76));
        saveButton.setFocusable(true);
        saveButton.setOnClickListener(v -> saveDraft());
        LinearLayout.LayoutParams saveParams = new LinearLayout.LayoutParams(WRAP, dp(44));
        saveParams.setMarginStart(dp(8));
        actions.addView(saveButton, saveParams);

        footer.addView(actions, new LinearLayout.LayoutParams(MATCH, WRAP));
        return footer;
    }

    private void selectCategory(FlashLinkCustomKeys.Category category) {
        if (activeCategory == category) return;
        activeCategory = category;
        rebuildKeyGrid();
        refreshDraft();
        if (keyScroll != null) keyScroll.scrollTo(0, 0);
    }

    private void rebuildKeyGrid() {
        if (keyContainer == null) return;
        keyContainer.removeAllViews();
        keyTiles.clear();
        presetTiles.clear();

        if (activeCategory == FlashLinkCustomKeys.Category.COMMON) {
            addSectionLabel("常用组合", false);
            addPresetGrid(FlashLinkCustomKeys.presets(), FlashLinkCustomKeys.presetColumns(innerWidthDp));
            addSectionLabel("常用按键", true);
            addChoiceGrid(FlashLinkCustomKeys.choices(FlashLinkCustomKeys.Category.COMMON),
                    FlashLinkCustomKeys.columnsFor(FlashLinkCustomKeys.Category.COMMON, innerWidthDp));
        } else if (activeCategory == FlashLinkCustomKeys.Category.LETTERS
                && innerWidthDp >= FlashLinkCustomKeys.QWERTY_MIN_WIDTH_DP) {
            addQwertyGrid();
        } else {
            addChoiceGrid(FlashLinkCustomKeys.choices(activeCategory),
                    FlashLinkCustomKeys.columnsFor(activeCategory, innerWidthDp));
        }
    }

    private void addSectionLabel(String title, boolean topGap) {
        TextView label = new TextView(dialogContext);
        label.setText(title);
        label.setTextSize(12);
        label.setTextColor(palette.muted);
        label.setPadding(dp(2), topGap ? dp(8) : dp(2), dp(2), dp(4));
        keyContainer.addView(label, new LinearLayout.LayoutParams(MATCH, WRAP));
    }

    private void addPresetGrid(List<FlashLinkCustomKeys.Preset> presets, int columns) {
        LinearLayout row = null;
        int col = 0;
        for (FlashLinkCustomKeys.Preset preset : presets) {
            if (col == 0) row = gridRow();
            TextView tile = keyButton(preset.label, () -> {
                if (draftVk == preset.vk && draftModifiers == preset.modifiers) clearDraft();
                else setDraft(preset.vk, preset.modifiers);
            });
            presetTiles.add(new PresetTile(preset, tile));
            addGridCell(row, tile, dp(40));
            col = (col + 1) % columns;
        }
        fillTrailingCells(row, col, columns);
    }

    private void addChoiceGrid(List<FlashLinkCustomKeys.Choice> choices, int columns) {
        LinearLayout row = null;
        int col = 0;
        for (FlashLinkCustomKeys.Choice choice : choices) {
            if (col == 0) row = gridRow();
            addKeyTile(row, choice, dp(40));
            col = (col + 1) % columns;
        }
        fillTrailingCells(row, col, columns);
    }

    private void addQwertyGrid() {
        List<List<FlashLinkCustomKeys.Choice>> rows = FlashLinkCustomKeys.qwertyLetterRows();
        int[] horizontalInsetDp = {0, 14, 38};
        for (int r = 0; r < rows.size(); r++) {
            LinearLayout row = gridRow();
            int inset = dp(horizontalInsetDp[r]);
            row.setPadding(inset, 0, inset, 0);
            for (FlashLinkCustomKeys.Choice choice : rows.get(r)) {
                addKeyTile(row, choice, dp(42));
            }
        }
    }

    private void addKeyTile(LinearLayout row, FlashLinkCustomKeys.Choice choice, int heightPx) {
        TextView tile = keyButton(choice.label, () -> setDraft(
                draftVk == choice.vk ? FlashLinkVirtualKeyboardLayout.VK_NONE : choice.vk, draftModifiers));
        keyTiles.add(new KeyTile(choice.vk, tile));
        addGridCell(row, tile, heightPx);
    }

    private LinearLayout gridRow() {
        LinearLayout row = new LinearLayout(dialogContext);
        row.setOrientation(LinearLayout.HORIZONTAL);
        keyContainer.addView(row, new LinearLayout.LayoutParams(MATCH, WRAP));
        return row;
    }

    private void addGridCell(LinearLayout row, View view, int heightPx) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, heightPx, 1f);
        int margin = dp(2);
        lp.setMargins(margin, margin, margin, margin);
        row.addView(view, lp);
    }

    private void fillTrailingCells(LinearLayout row, int col, int columns) {
        if (row == null || col == 0) return;
        for (int i = col; i < columns; i++) {
            View spacer = new View(dialogContext);
            spacer.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            addGridCell(row, spacer, dp(1));
        }
    }

    private void clearDraft() {
        setDraft(FlashLinkVirtualKeyboardLayout.VK_NONE, (byte) 0);
    }

    private void setDraft(int vk, byte modifiers) {
        customHint = null;
        draftVk = vk;
        draftModifiers = modifiers;
        if (recording != Recording.OFF) stopRecording();
        else refreshDraft();
    }

    private void refreshDraft() {
        boolean idle = recording == Recording.OFF;
        boolean computer = recording == Recording.COMPUTER;
        int vk = computer ? recordedVk : draftVk;
        byte modifiers = computer ? recordedModifiers : draftModifiers;
        saveButton.setText(computer ? "确定" : "保存");
        recordButton.setVisibility(computer ? View.GONE : View.VISIBLE);
        modRow.setVisibility(computer ? View.GONE : View.VISIBLE);
        tabScroll.setVisibility(computer ? View.GONE : View.VISIBLE);
        root.setKeysVisible(!computer);
        recordButton.setText(idle ? "录制按键" : "取消录制");
        styleSelectable(recordButton, !idle);
        sourceRow.setVisibility(recording == Recording.CHOOSE ? View.VISIBLE : View.GONE);
        recordField.setVisibility(recording == Recording.PHONE ? View.VISIBLE : View.GONE);

        // Modifier buttons.
        int[] bits = modifierBits();
        for (int i = 0; i < modifierToggles.length; i++) {
            boolean on = (draftModifiers & bits[i]) != 0;
            styleSelectable(modifierToggles[i], on);
        }

        // Category tabs.
        FlashLinkCustomKeys.Category[] categories = FlashLinkCustomKeys.Category.values();
        for (int i = 0; i < categoryTabs.length; i++) {
            boolean active = categories[i] == activeCategory;
            TextView tab = categoryTabs[i];
            tab.setSelected(active);
            tab.setTextColor(active ? palette.onAccent : palette.muted);
            tab.setTypeface(Typeface.DEFAULT, active ? Typeface.BOLD : Typeface.NORMAL);
            tab.setBackground(active
                    ? pillDrawable(palette.accent, Color.TRANSPARENT)
                    : pillDrawable(FlashLinkDesign.alpha(palette.soft, 0.55f), Color.TRANSPARENT));
        }

        // Key tiles and preset tiles.
        for (KeyTile tile : keyTiles) {
            styleSelectable(tile.view, tile.vk == draftVk);
        }
        for (PresetTile tile : presetTiles) {
            boolean selected = tile.preset.vk == draftVk && tile.preset.modifiers == draftModifiers;
            styleSelectable(tile.view, selected);
        }

        // Live preview badge.
        boolean supported = FlashLinkCustomKeys.supported(vk, modifiers);
        clearButton.setVisibility(supported && !computer ? View.VISIBLE : View.GONE);
        if (supported) {
            previewBadge.setText(FlashLinkCustomKeys.label(vk, modifiers));
            previewBadge.setTextColor(palette.accent);
            previewBadge.setBackground(FlashLinkDesign.outlined(palette.soft, palette.accent,
                    FlashLinkDesign.RADIUS_SM, activity));
        } else {
            switch (recording) {
                case CHOOSE: previewBadge.setText("选择录制来源"); break;
                case COMPUTER: previewBadge.setText(computerStatus); break;
                case PHONE: previewBadge.setText("请按下快捷键"); break;
                default: previewBadge.setText("点选单键或组合键");
            }
            previewBadge.setTextColor(palette.muted);
            previewBadge.setBackground(FlashLinkDesign.outlined(FlashLinkDesign.alpha(palette.soft, 0.45f),
                    palette.outline, FlashLinkDesign.RADIUS_SM, activity));
        }

        // Validation hint and Save button state.
        boolean duplicate = supported && FlashLinkCustomKeys.contains(store.entries(), vk, modifiers);
        boolean full = store.full();
        String message = customHint;
        boolean errorTone = false;
        if (computer) {
            errorTone = duplicate || full;
            message = full ? "快捷键已满，请先删除不用的按键。"
                    : duplicate ? "该快捷键已在列表中。" : null;
        }
        if (message == null && idle) {
            if (full) {
                message = "已达到 " + FlashLinkCustomKeys.MAX_ENTRIES + " 个上限，请先删除不用的按键。";
                errorTone = true;
            } else if (duplicate) {
                message = "该快捷键已在列表中。";
                errorTone = true;
            }
        }
        if (message != null && !message.isEmpty()) {
            hintView.setText(message);
            hintView.setTextColor(errorTone ? palette.danger : palette.muted);
            hintView.setVisibility(View.VISIBLE);
        } else {
            hintView.setVisibility(View.GONE);
        }

        boolean canSave = (idle || computer) && supported && !duplicate && !full;
        saveButton.setEnabled(canSave);
        saveButton.setAlpha(canSave ? 1f : 0.42f);
        saveButton.setTextColor(palette.onAccent);
        saveButton.setBackground(FlashLinkDesign.pressable(palette.accent, Color.TRANSPARENT,
                FlashLinkDesign.RADIUS_SM, FlashLinkDesign.alpha(palette.onAccent, 0.24f), activity));
    }

    private void styleSelectable(TextView view, boolean selected) {
        view.setSelected(selected);
        view.setTextColor(selected ? palette.accent : palette.ink);
        view.setTypeface(Typeface.DEFAULT, selected ? Typeface.BOLD : Typeface.NORMAL);
        view.setBackground(selected
                ? pillDrawable(palette.soft, palette.accent)
                : pillDrawable(FlashLinkDesign.mix(palette.surface, palette.ink, 0.05f), palette.outline));
    }

    private void setCustomHint(String message) {
        customHint = message;
        refreshDraft();
    }

    private void saveDraft() {
        if (recording == Recording.COMPUTER) {
            if (!FlashLinkCustomKeys.supported(recordedVk, recordedModifiers)) return;
            draftVk = recordedVk;
            draftModifiers = recordedModifiers;
            stopRecording();
        }
        if (recording != Recording.OFF || !FlashLinkCustomKeys.supported(draftVk, draftModifiers)) return;
        boolean pin = pinCheck != null && pinCheck.isEnabled() && pinCheck.isChecked();
        if (store.add(draftVk, draftModifiers, pin)) {
            if (dialog != null) dialog.dismiss();
            return;
        }
        setCustomHint(store.full()
                ? "已达到 " + FlashLinkCustomKeys.MAX_ENTRIES + " 个上限，请先删除不用的按键。"
                : "该快捷键已在列表中。");
    }

    private View sourceButton(String title, int iconId, Recording source) {
        LinearLayout button = new LinearLayout(dialogContext);
        button.setGravity(Gravity.CENTER);
        button.setFocusable(true);
        button.setOnClickListener(v -> startRecording(source));
        button.setBackground(pillDrawable(FlashLinkDesign.mix(palette.surface, palette.ink, 0.05f), palette.outline));
        TextView label = new TextView(dialogContext);
        label.setText(title);
        label.setTextColor(palette.ink);
        label.setTextSize(13);
        label.setGravity(Gravity.CENTER_VERTICAL);
        Drawable icon = dialogContext.getDrawable(iconId).mutate();
        icon.setTint(palette.accent);
        icon.setBounds(0, 0, dp(18), dp(18));
        label.setCompoundDrawablesRelative(icon, null, null, null);
        label.setCompoundDrawablePadding(dp(6));
        button.addView(label, new LinearLayout.LayoutParams(WRAP, WRAP));
        return button;
    }

    private void toggleRecording() {
        if (recording != Recording.OFF) {
            stopRecording();
            return;
        }
        customHint = null;
        recording = Recording.CHOOSE;
        refreshDraft();
    }

    private void startRecording(Recording source) {
        if (recording != Recording.CHOOSE) return;
        recording = source;
        if (source == Recording.COMPUTER) computerStatus = "正在连接电脑键盘…";
        refreshDraft();
        host.startKeyRecording(source == Recording.COMPUTER, new RecordingListener() {
            @Override public void status(String message) {
                if (recording != source || dialog == null || !dialog.isShowing()) return;
                computerStatus = message;
                refreshDraft();
            }

            @Override public void recorded(int vk, byte modifiers) {
                if (recording != source || dialog == null || !dialog.isShowing()) return;
                if (source == Recording.COMPUTER) {
                    recordedVk = vk;
                    recordedModifiers = modifiers;
                    refreshDraft();
                    return;
                }
                if (!FlashLinkCustomKeys.inCategory(activeCategory, vk)) {
                    FlashLinkCustomKeys.Category target = FlashLinkCustomKeys.categoryOf(vk);
                    if (target != null) {
                        activeCategory = target;
                        rebuildKeyGrid();
                    }
                }
                setDraft(vk, modifiers);
            }

            @Override public void unsupported() {
                setCustomHint("输入法只发送了文本，无法录出键位。请改用物理/蓝牙键盘或在下方直接点选。");
            }

            @Override public void unavailable(String message) {
                if (recording != source || dialog == null || !dialog.isShowing()) return;
                cancelRecording();
                setCustomHint(message);
            }
        });
        if (recording == Recording.PHONE) {
            recordField.requestFocus();
            InputMethodManager input = (InputMethodManager) activity.getSystemService(Context.INPUT_METHOD_SERVICE);
            if (input != null) input.showSoftInput(recordField, InputMethodManager.SHOW_IMPLICIT);
        }
    }

    private void stopRecording() {
        if (recording == Recording.PHONE || recording == Recording.COMPUTER) {
            host.stopKeyRecording(recording == Recording.COMPUTER);
        }
        cancelRecording();
    }

    private void hideKeyboard() {
        if (recordField == null) return;
        InputMethodManager input = (InputMethodManager) activity.getSystemService(Context.INPUT_METHOD_SERVICE);
        if (input != null) input.hideSoftInputFromWindow(recordField.getWindowToken(), 0);
        recordField.clearFocus();
    }

    private boolean handleDialogKey(KeyEvent event) {
        if (event.getKeyCode() == KeyEvent.KEYCODE_BACK && recording != Recording.OFF) {
            if (event.getAction() == KeyEvent.ACTION_UP) stopRecording();
            return true;
        }
        return host.routeRecordingKey(event);
    }

    private boolean handleDialogKeyMultiple() {
        if (recording != Recording.PHONE) return false;
        setCustomHint("输入法只发送了文本，无法录出键位。请改用物理/蓝牙键盘或在下方直接点选。");
        return true;
    }

    private static int[] modifierBits() {
        return new int[]{
                FlashLinkVirtualKeyboardLayout.MOD_CTRL,
                FlashLinkVirtualKeyboardLayout.MOD_ALT,
                FlashLinkVirtualKeyboardLayout.MOD_SHIFT,
                FlashLinkVirtualKeyboardLayout.MOD_META,
        };
    }

    private TextView chipButton(String label, Runnable action) {
        TextView view = new TextView(dialogContext);
        view.setText(label);
        view.setTextSize(13);
        view.setTextColor(palette.ink);
        view.setGravity(Gravity.CENTER);
        view.setSingleLine(true);
        view.setEllipsize(TextUtils.TruncateAt.END);
        view.setFocusable(true);
        view.setBackground(pillDrawable(FlashLinkDesign.mix(palette.surface, palette.ink, 0.05f), palette.outline));
        view.setOnClickListener(v -> action.run());
        return view;
    }

    private TextView keyButton(String label, Runnable action) {
        TextView view = chipButton(label, action);
        view.setTextSize(label.length() > 4 ? 11.5f : 13f);
        view.setPadding(dp(2), 0, dp(2), 0);
        return view;
    }

    private Drawable pillDrawable(int fill, int stroke) {
        return FlashLinkDesign.pressable(fill, stroke, FlashLinkDesign.RADIUS_SM,
                FlashLinkDesign.alpha(palette.accent, 0.24f), activity);
    }

    private View divider() {
        View rule = new View(dialogContext);
        rule.setBackgroundColor(palette.outline);
        return rule;
    }

    private int dp(int value) {
        return FlashLinkDesign.dp(activity, value);
    }

    /**
     * Subclass of AlertDialog that bridges physical/Bluetooth keyboard events into
     * {@link FlashLinkGame#routeRecordingKey(KeyEvent)} while this modal window holds focus.
     */
    private static final class EditorDialog extends AlertDialog {
        private final FlashLinkCustomKeyDialog owner;

        EditorDialog(Context context, FlashLinkCustomKeyDialog owner) {
            super(context, R.style.FlashLinkSessionDialogTheme);
            FlashLinkDesign.applyAccent(getContext());
            this.owner = owner;
        }

        @Override public boolean dispatchKeyEvent(KeyEvent event) {
            if (owner.handleDialogKey(event)) return true;
            return super.dispatchKeyEvent(event);
        }

        @Override public void onWindowFocusChanged(boolean hasFocus) {
            super.onWindowFocusChanged(hasFocus);
            if (!hasFocus && owner.recording == Recording.COMPUTER) owner.stopRecording();
        }

        @Override public boolean onKeyMultiple(int keyCode, int repeatCount, KeyEvent event) {
            if (owner.handleDialogKeyMultiple()) return true;
            return super.onKeyMultiple(keyCode, repeatCount, event);
        }
    }

    /**
     * Measures fixed header and footer first, then gives the middle key ScrollView the remaining
     * bounded height so Cancel/Save and the live preview are never pushed off screen.
     */
    private static final class BoundedColumn extends LinearLayout {
        private final View header, topRule, body, bottomRule, footer;
        private int maxHeightPx;

        BoundedColumn(Context context, View header, View topRule, View body, View bottomRule, View footer) {
            super(context);
            this.header = header;
            this.topRule = topRule;
            this.body = body;
            this.bottomRule = bottomRule;
            this.footer = footer;
            setOrientation(VERTICAL);
            addView(header, new LayoutParams(MATCH, WRAP));
            addView(topRule, new LayoutParams(MATCH, 1));
            addView(body, new LayoutParams(MATCH, WRAP));
            addView(bottomRule, new LayoutParams(MATCH, 1));
            addView(footer, new LayoutParams(MATCH, WRAP));
        }

        void setMaxHeight(int maxHeightPx) {
            this.maxHeightPx = maxHeightPx;
            requestLayout();
        }

        void setKeysVisible(boolean visible) {
            body.setVisibility(visible ? VISIBLE : GONE);
            bottomRule.setVisibility(visible ? VISIBLE : GONE);
        }

        @Override protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int width = MeasureSpec.getSize(widthMeasureSpec);
            int widthExact = MeasureSpec.makeMeasureSpec(width, MeasureSpec.EXACTLY);
            int specMode = MeasureSpec.getMode(heightMeasureSpec);
            int specHeight = MeasureSpec.getSize(heightMeasureSpec);
            int limit = specMode == MeasureSpec.UNSPECIFIED
                    ? maxHeightPx
                    : (maxHeightPx > 0 ? Math.min(specHeight, maxHeightPx) : specHeight);

            int unspec = MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED);
            header.measure(widthExact, unspec);
            topRule.measure(widthExact, MeasureSpec.makeMeasureSpec(1, MeasureSpec.EXACTLY));
            bottomRule.measure(widthExact, MeasureSpec.makeMeasureSpec(1, MeasureSpec.EXACTLY));
            footer.measure(widthExact, unspec);

            boolean keysVisible = body.getVisibility() == VISIBLE;
            int fixed = header.getMeasuredHeight() + footer.getMeasuredHeight() + (keysVisible ? 2 : 1);
            int bodySpec = limit > 0
                    ? MeasureSpec.makeMeasureSpec(Math.max(0, limit - fixed), MeasureSpec.AT_MOST)
                    : unspec;
            if (keysVisible) body.measure(widthExact, bodySpec);

            int total = fixed + (keysVisible ? body.getMeasuredHeight() : 0);
            if (limit > 0) total = Math.min(total, limit);
            setMeasuredDimension(width, total);
        }
    }
}
