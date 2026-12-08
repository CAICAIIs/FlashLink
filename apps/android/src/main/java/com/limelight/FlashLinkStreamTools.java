// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.AlertDialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.RippleDrawable;
import android.os.SystemClock;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.CheckBox;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

import java.util.List;

/** In-session controls opened from the floating button. */
final class FlashLinkStreamTools {
    private static final int WRAP = -2, MATCH = -1;
    private final FlashLinkDesign.Palette palette;
    private enum Page { HOME, KEYS, CUSTOM, DISPLAYS }
    private final FlashLinkGame game;
    private final FlashLinkControlDock layer;
    private final FlashLinkCustomKeysStore customKeys;
    private final FlashLinkCustomKeysOverlay customOverlay;
    private final LinearLayout panel;
    private final ScrollView sheet;
    private TextView resetButton;
    private boolean recording;
    private int draftVk = FlashLinkVirtualKeyboardLayout.VK_NONE;
    private byte draftModifiers;
    private TextView[] draftToggles;
    private TextView draftPreview, draftHint, draftSave, recordButton;
    private EditText recordField;
    private Page page;
    private Switch cursorSwitch;
    private Switch privacySwitch;
    private LinearLayout displayChoices;
    private TextView privacyReason;
    private CheckBox lockOnExit;
    private boolean zoomed;

    FlashLinkStreamTools(FlashLinkGame game) {
        this.game = game;
        palette = FlashLinkDesign.overVideo(game);
        panel = new LinearLayout(game);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(dp(12), dp(6), dp(12), dp(6));
        sheet = new ScrollView(game);
        sheet.setBackground(FlashLinkDesign.shape(FlashLinkDesign.alpha(palette.surface, 0.96f),
                FlashLinkDesign.RADIUS_LG, game));
        sheet.setClipToOutline(true);
        sheet.setFillViewport(false);
        sheet.setElevation(dp(8));
        sheet.setClickable(true);
        sheet.addView(panel);
        layer = new FlashLinkControlDock(game, palette, sheet, () -> {
            if (!collapse()) open(Page.HOME);
        }, this::collapse);
        customKeys = new FlashLinkCustomKeysStore(game);
        customOverlay = new FlashLinkCustomKeysOverlay(game, customKeys, game.shortcutSender);
    }

    void attach() {
        // The pinned keys stay under the dock so the panel and its orb keep working above them.
        game.addContentView(customOverlay, new FrameLayout.LayoutParams(MATCH, MATCH));
        game.addContentView(layer, new FrameLayout.LayoutParams(MATCH, MATCH));
    }

    void showViewReset(boolean zoomed) {
        this.zoomed = zoomed;
        if (resetButton != null) {
            resetButton.setEnabled(zoomed);
            resetButton.setAlpha(zoomed ? 1f : 0.45f);
        }
    }

    private void open(Page page) {
        // The panel opens inside the same window, so a key that is already down keeps driving
        // the game while the panel is up.
        game.releasePhysicalKeys();
        game.releaseControls();
        stopRecording();
        customOverlay.setEditing(false);
        clearDraftViews();
        layer.clearModeHint();
        this.page = page;
        panel.removeAllViews();
        resetButton = null;
        cursorSwitch = null;
        privacySwitch = null;
        displayChoices = null;
        LinearLayout header = row();
        if (page != Page.HOME) {
            TextView back = button("‹", () -> open(Page.HOME));
            back.setTextSize(24);
            back.setContentDescription("返回控制中心");
            header.addView(back, new LinearLayout.LayoutParams(dp(48), dp(48)));
        }
        TextView title = label(page == Page.KEYS ? "快捷键" : page == Page.CUSTOM ? "自定义按键" :
                page == Page.DISPLAYS ? "切换显示器" : "控制中心", 18, palette.ink);
        title.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        title.setPadding(dp(6), 0, 0, 0);
        header.addView(title, new LinearLayout.LayoutParams(WRAP, dp(48)));
        if (page == Page.HOME) homePanel();
        else if (page == Page.DISPLAYS) {
            displayChoices = new LinearLayout(game);
            displayChoices.setOrientation(LinearLayout.VERTICAL);
            panel.addView(displayChoices);
        }
        else if (page == Page.CUSTOM) customPanel();
        else keyPanel();
        keepStreamFocus();
        boolean fresh = sheet.getVisibility() != View.VISIBLE;
        layer.setPanelOpen(true);
        if (fresh) animateOpen();
        else {
            sheet.setAlpha(1f);
            sheet.setScaleX(1f);
            sheet.setScaleY(1f);
        }
        game.refreshCursor();
        if (cursorSwitch != null) game.cursor().inspect();
        game.controlMenuChanged();
        sheet.scrollTo(0, 0);
    }

    boolean homeOpen() { return page == Page.HOME; }
    boolean displaysOpen() { return page == Page.DISPLAYS; }

    private void animateOpen() {
        if (FlashLinkDesign.reduced(game)) return;
        sheet.setAlpha(0f);
        sheet.setScaleX(0.96f);
        sheet.setScaleY(0.96f);
        sheet.animate().alpha(1f).scaleX(1f).scaleY(1f)
                .setDuration(FlashLinkDesign.MEDIUM)
                .setInterpolator(new android.view.animation.DecelerateInterpolator(1.6f))
                .start();
    }

    boolean collapse() {
        if (sheet.getVisibility() != View.VISIBLE) return false;
        stopRecording();
        layer.clearModeHint();
        page = null;
        cursorSwitch = null;
        privacySwitch = null;
        displayChoices = null;
        layer.setPanelOpen(false);
        game.controlMenuChanged();
        game.restoreStreamFocus();
        return true;
    }

    /** Physical keyboard and mouse input has to keep reaching the stream, not this overlay. */
    private void keepStreamFocus() {
        unfocusable(panel, recordField);
        unfocusable(sheet, recordField);
    }

    private static void unfocusable(View view, View keep) {
        if (view == keep || view instanceof EditText) return;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) unfocusable(group.getChildAt(i), keep);
        }
        view.setFocusable(false);
        view.setFocusableInTouchMode(false);
    }

    void setVisible(boolean visible) {
        if (!visible) {
            collapse();
            stopRecording();
        }
        layer.setVisibility(visible ? View.VISIBLE : View.GONE);
        customOverlay.setLayerVisible(visible);
    }

    void clearModeHint() {
        layer.clearModeHint();
    }

    private void homePanel() {
        LinearLayout first = row();
        primary(first, "触控模式", game.isTouchscreenTrackpad() ? "触控板" : "直接触控", R.drawable.fl_touch, () -> {
            game.toggleTouchMode();
            collapse();
            layer.showModeHint(game.isTouchscreenTrackpad());
        });
        FlashLinkQuality quality = game.currentQuality();
        if (quality != null) primary(first, "画面设置", quality.presetLabel(), R.drawable.fl_display, () -> {
            collapse();
            game.showQualitySettings();
        });
        LinearLayout actions = row();
        tool(actions, "快捷键", R.drawable.fl_keys, () -> open(Page.KEYS));
        tool(actions, "虚拟键盘", R.drawable.fl_keyboard, () -> { collapse(); game.toggleKeyboard(); });
        tool(actions, "输入文字", R.drawable.fl_text, this::textDialog);
        actions = row();
        tool(actions, "声音", R.drawable.fl_sound, () -> { collapse(); FlashLinkAudio.show(game); });
        tool(actions, "切换显示器", R.drawable.fl_display, () -> open(Page.DISPLAYS));
        resetButton = tool(actions, "复位视图", R.drawable.fl_fit, () -> { game.resetViewport(); collapse(); });
        showViewReset(zoomed);

        View divider = new View(game);
        divider.setBackgroundColor(palette.outline);
        LinearLayout.LayoutParams rule = new LinearLayout.LayoutParams(MATCH, dp(1));
        rule.setMargins(dp(3), dp(7), dp(3), 0);
        panel.addView(divider, rule);
        privacySwitch = new Switch(game);
        styleSwitch(privacySwitch);
        panel.addView(privacySwitch, new LinearLayout.LayoutParams(MATCH, dp(48)));
        privacyReason = label("", 13, palette.muted);
        privacyReason.setPadding(dp(4), 0, dp(4), dp(5));
        panel.addView(privacyReason);
        lockOnExit = new CheckBox(game);
        lockOnExit.setText("防窥中主动断开时先锁定电脑");
        lockOnExit.setTextSize(13);
        lockOnExit.setTextColor(palette.muted);
        lockOnExit.setButtonTintList(controlTint());
        lockOnExit.setMinHeight(dp(48));
        lockOnExit.setChecked(game.lockOnPrivacyExit());
        lockOnExit.setOnCheckedChangeListener((v, lock) -> game.lockOnPrivacyExit(lock));
        panel.addView(lockOnExit);
        refreshPrivacy();
        if (game.isTouchscreenTrackpad()) {
            panel.addView(new FlashLinkTrackpadSlider(game, palette), new LinearLayout.LayoutParams(MATCH, WRAP));
        } else {
            cursorSwitch = new Switch(game);
            styleSwitch(cursorSwitch);
            panel.addView(cursorSwitch, new LinearLayout.LayoutParams(MATCH, dp(48)));
        }
        LinearLayout footer = row();
        Switch status = new Switch(game);
        status.setText("串流状态");
        styleSwitch(status);
        status.setChecked(game.isStatusOverlayEnabled());
        status.setOnCheckedChangeListener((v, enabled) -> game.setStatusOverlayEnabled(enabled));
        footer.addView(status, new LinearLayout.LayoutParams(0, dp(48), 1f));
        TextView leave = button("断开连接", game::leaveStream);
        leave.setTextColor(palette.danger);
        leave.setBackground(FlashLinkDesign.pressable(FlashLinkDesign.alpha(palette.surface, 0.4f),
                palette.outline, FlashLinkDesign.RADIUS_SM,
                FlashLinkDesign.alpha(palette.danger, 0.20f), game));
        footer.addView(leave, new LinearLayout.LayoutParams(dp(76), dp(48)));
    }

    void refreshDisplays() {
        if (displayChoices == null) return;
        FlashLinkDisplayControl control = game.displays();
        FlashLinkDisplayControl.Reply reply = control.reply();
        displayChoices.removeAllViews();
        if (!control.notice().isEmpty()) {
            TextView message = label(control.notice(), 14, palette.muted);
            message.setPadding(dp(6), dp(8), dp(6), dp(8));
            displayChoices.addView(message);
        }
        if (reply != null && reply.status == FlashLinkDisplayControl.Status.OK) {
            for (String id : control.visibleIds()) {
                String name = control.label(id);
                boolean selected = id.equals(reply.current);
                TextView choice = button(name, () -> control.select(id));
                choice.setSingleLine();
                choice.setEllipsize(TextUtils.TruncateAt.END);
                choice.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
                choice.setPadding(dp(8), 0, dp(8), 0);
                choice.setSelected(selected);
                choice.setEnabled(!selected);
                if (selected) {
                    choice.setText("✓  " + name);
                    choice.setTextColor(palette.accent);
                    choice.setContentDescription(name + "，当前显示器");
                }
                displayChoices.addView(choice, new LinearLayout.LayoutParams(MATCH, dp(48)));
            }
            if (reply.names.size() > 1) {
                TextView shared = label("切换后，其他已连接设备也会看到所选屏幕。", 13, palette.muted);
                shared.setPadding(dp(6), dp(8), dp(6), dp(4));
                displayChoices.addView(shared);
            }
        }
        if (!control.pending() && (reply == null || reply.status != FlashLinkDisplayControl.Status.LEGACY)) {
            displayChoices.addView(button("刷新", control::refresh), new LinearLayout.LayoutParams(MATCH, dp(48)));
        }
        keepStreamFocus();
    }

    private ColorStateList controlTint() {
        return new ColorStateList(new int[][]{{-android.R.attr.state_enabled},
                {android.R.attr.state_checked}, {}},
                new int[]{palette.offline, palette.accent, palette.muted});
    }

    private void styleSwitch(Switch toggle) {
        toggle.setThumbTintList(controlTint());
        toggle.setTextColor(palette.ink);
        toggle.setTextSize(14);
        toggle.setPadding(dp(4), 0, dp(8), 0);
    }

    void refreshPrivacy() {
        if (privacySwitch == null) return;
        FlashLinkPrivacyControl control = game.privacy();
        boolean on = control.state() == FlashLinkPrivacyControl.State.ON;
        privacySwitch.setOnCheckedChangeListener(null);
        privacySwitch.setChecked(on);
        privacySwitch.setText("防窥模式 · " + control.state().label);
        privacySwitch.setEnabled(control.canToggle());
        privacySwitch.setOnCheckedChangeListener((v, checked) -> control.set(checked));
        privacyReason.setText(control.reason());
        privacyReason.setVisibility(control.reason().isEmpty() ? View.GONE : View.VISIBLE);
        lockOnExit.setVisibility(on ? View.VISIBLE : View.GONE);
    }

    void refreshCursorSwitch() {
        if (cursorSwitch == null) return;
        FlashLinkCursor cursor = game.cursor();
        cursorSwitch.setOnCheckedChangeListener(null);
        cursorSwitch.setEnabled(cursor.supported());
        cursorSwitch.setChecked(cursor.shown());
        String label = "显示鼠标指针";
        if (!cursor.supported()) label += cursor.checking() ? "（检测中）" : "（电脑端暂不支持）";
        cursorSwitch.setText(label);
        cursorSwitch.setOnCheckedChangeListener((v, checked) -> game.setDirectCursorVisible(checked));
    }

    private void primary(LinearLayout row, String title, String value, int icon, Runnable action) {
        LinearLayout tile = new LinearLayout(game);
        tile.setOrientation(LinearLayout.VERTICAL);
        tile.setGravity(Gravity.CENTER_VERTICAL);
        tile.setPadding(dp(10), dp(6), dp(6), dp(6));
        tile.setBackground(tileBackground(palette.soft));
        tile.setFocusable(false);
        tile.setContentDescription(title + "，" + value);
        tile.setOnClickListener(v -> action.run());
        TextView name = label(title, 13, palette.muted);
        name.setCompoundDrawablesRelative(icon(icon, 16, palette.accent), null, null, null);
        name.setCompoundDrawablePadding(dp(5));
        tile.addView(name);
        TextView selection = label(value, 16, palette.accent);
        selection.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        tile.addView(selection);
        addCell(row, tile, 62);
    }

    private TextView tool(LinearLayout row, String title, int icon, Runnable action) {
        TextView view = button(title, action);
        view.setTextSize(12);
        view.setPadding(0, dp(7), 0, dp(5));
        view.setCompoundDrawables(null, icon(icon, 20, palette.accent), null, null);
        view.setCompoundDrawablePadding(dp(2));
        addCell(row, view, 52);
        return view;
    }

    private Drawable icon(int resource, int size, int tint) {
        Drawable icon = game.getDrawable(resource).mutate();
        icon.setBounds(0, 0, dp(size), dp(size));
        icon.setTint(tint);
        return icon;
    }

    private void keyPanel() {
        LinearLayout row = row();
        item(row, "空格", () -> key(KeyEvent.KEYCODE_SPACE));
        item(row, "回车", () -> key(KeyEvent.KEYCODE_ENTER));
        item(row, "Esc", () -> key(KeyEvent.KEYCODE_ESCAPE));
        row = row();
        item(row, "上一页", () -> key(KeyEvent.KEYCODE_PAGE_UP));
        item(row, "下一页", () -> key(KeyEvent.KEYCODE_PAGE_DOWN));

        sectionLabel("自定义");
        List<FlashLinkCustomKeys.Entry> entries = customKeys.entries();
        if (entries.isEmpty()) {
            TextView empty = label("还没有自定义按键。添加后可以固定到串流画面。", 13, palette.muted);
            empty.setPadding(dp(6), dp(2), dp(6), dp(6));
            panel.addView(empty);
        }
        Switch shown = new Switch(game);
        shown.setText("在画面上显示自定义按键");
        styleSwitch(shown);
        shown.setChecked(customKeys.shown());
        shown.setOnCheckedChangeListener((v, checked) -> customKeys.setShown(checked));

        TextView arrange = button("调整位置", () -> {
            if (!customKeys.hasPinned()) return;
            collapse();
            customOverlay.setEditing(true);
        });
        Runnable refreshPinControls = () -> {
            boolean hasPinned = customKeys.hasPinned();
            shown.setEnabled(hasPinned);
            arrange.setEnabled(hasPinned);
            arrange.setAlpha(hasPinned ? 1f : 0.45f);
        };
        refreshPinControls.run();
        for (FlashLinkCustomKeys.Entry entry : entries) {
            customRow(entry, refreshPinControls);
        }

        TextView add = button("＋ 添加自定义按键", () -> open(Page.CUSTOM));
        add.setEnabled(!customKeys.full());
        add.setAlpha(customKeys.full() ? 0.45f : 1f);
        panel.addView(add, new LinearLayout.LayoutParams(MATCH, dp(48)));
        panel.addView(shown, new LinearLayout.LayoutParams(MATCH, dp(48)));
        panel.addView(arrange, new LinearLayout.LayoutParams(MATCH, dp(48)));

        TextView hint = label("长按画面上的按键也能进入调整位置。最多保存 "
                + FlashLinkCustomKeys.MAX_ENTRIES + " 个，最多固定 "
                + FlashLinkCustomKeys.MAX_PINNED + " 个。", 12, palette.muted);
        hint.setPadding(dp(6), dp(2), dp(6), dp(6));
        panel.addView(hint);
    }

    private void customRow(FlashLinkCustomKeys.Entry entry, Runnable refreshPinControls) {
        LinearLayout line = row();
        TextView send = button(entry.label,
                () -> FlashLinkCustomKeys.send(entry.vk, entry.modifiers, game.shortcutSender));
        send.setSingleLine(true);
        send.setEllipsize(TextUtils.TruncateAt.END);
        LinearLayout.LayoutParams sendParams = new LinearLayout.LayoutParams(0, dp(48), 1f);
        sendParams.setMargins(dp(2), dp(2), dp(2), dp(2));
        line.addView(send, sendParams);

        CheckBox pin = new CheckBox(game);
        pin.setText("固定");
        pin.setTextSize(13);
        pin.setTextColor(palette.muted);
        pin.setButtonTintList(controlTint());
        pin.setMinHeight(dp(48));
        pin.setChecked(entry.pinned);
        pin.setOnCheckedChangeListener((v, checked) -> {
            if (customKeys.setPinned(entry.id, checked)) {
                refreshPinControls.run();
            } else {
                pin.setChecked(!checked);
                toast("最多固定 " + FlashLinkCustomKeys.MAX_PINNED + " 个按键");
            }
        });
        line.addView(pin, new LinearLayout.LayoutParams(WRAP, dp(48)));

        TextView remove = button("✕", () -> {
            customKeys.remove(entry.id);
            open(Page.KEYS);
        });
        remove.setContentDescription("删除 " + entry.label);
        line.addView(remove, new LinearLayout.LayoutParams(dp(44), dp(48)));
    }

    private void customPanel() {
        draftVk = FlashLinkVirtualKeyboardLayout.VK_NONE;
        draftModifiers = 0;
        int[] bits = modifierBits();
        String[] names = {"Ctrl", "Alt", "Shift", "Win"};
        LinearLayout mods = row();
        draftToggles = new TextView[bits.length];
        for (int i = 0; i < bits.length; i++) {
            final int bit = bits[i];
            TextView toggle = button(names[i], () -> {
                draftModifiers ^= bit;
                refreshDraft();
            });
            draftToggles[i] = toggle;
            addCell(mods, toggle, 44);
        }

        draftPreview = label("", 16, palette.accent);
        draftPreview.setPadding(dp(6), dp(6), dp(6), dp(2));
        panel.addView(draftPreview);

        recordButton = button("录制按键", this::toggleRecording);
        panel.addView(recordButton, new LinearLayout.LayoutParams(MATCH, dp(48)));

        recordField = new EditText(game) {
            @Override public boolean onKeyPreIme(int keyCode, KeyEvent event) {
                return game.routeRecordingKey(event) || super.onKeyPreIme(keyCode, event);
            }
        };
        recordField.setHint("录制时点此调出系统键盘，按下要录制的按键或组合键");
        recordField.setTextColor(palette.ink);
        recordField.setHintTextColor(palette.muted);
        recordField.setSingleLine(true);
        recordField.addTextChangedListener(new android.text.TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(android.text.Editable s) {
                if (s.length() == 0) return;
                s.clear();
                if (recording) {
                    draftMessage("输入法只发送了文本，无法录出键位。请改用物理键盘、蓝牙键盘或下方预设按键。");
                }
            }
        });
        panel.addView(recordField, new LinearLayout.LayoutParams(MATCH, dp(48)));

        draftHint = label("可选下方预设按键，再用 Ctrl / Alt / Shift / Win 组合；也可以直接录制。", 12, palette.muted);
        draftHint.setPadding(dp(6), dp(2), dp(6), dp(6));
        panel.addView(draftHint);

        LinearLayout grid = row();
        int count = 0;
        for (FlashLinkCustomKeys.Choice choice : FlashLinkCustomKeys.catalog()) {
            TextView key = button(choice.label, () -> {
                draftVk = choice.vk;
                refreshDraft();
            });
            key.setTextSize(13);
            key.setSingleLine(true);
            addCell(grid, key, 44);
            if (++count % 3 == 0) grid = row();
        }

        LinearLayout actions = row();
        addCell(actions, button("取消", () -> open(Page.KEYS)), 48);
        draftSave = button("保存", this::saveDraft);
        addCell(actions, draftSave, 48);
        refreshDraft();
        refreshRecording();
    }

    private static int[] modifierBits() {
        return new int[]{FlashLinkVirtualKeyboardLayout.MOD_CTRL, FlashLinkVirtualKeyboardLayout.MOD_ALT,
                FlashLinkVirtualKeyboardLayout.MOD_SHIFT, FlashLinkVirtualKeyboardLayout.MOD_META};
    }

    private void refreshDraft() {
        if (draftToggles != null) {
            int[] bits = modifierBits();
            for (int i = 0; i < draftToggles.length; i++) {
                boolean on = (draftModifiers & bits[i]) != 0;
                draftToggles[i].setSelected(on);
                draftToggles[i].setTextColor(on ? palette.accent : palette.ink);
            }
        }
        if (draftPreview != null) {
            draftPreview.setText(FlashLinkCustomKeys.supported(draftVk)
                    ? FlashLinkCustomKeys.label(draftVk, draftModifiers) : "请选择按键");
        }
        if (draftSave != null) {
            boolean ready = FlashLinkCustomKeys.supported(draftVk);
            draftSave.setEnabled(ready);
            draftSave.setAlpha(ready ? 1f : 0.45f);
        }
    }

    private void draftMessage(String message) {
        if (draftHint != null) draftHint.setText(message);
    }

    private void saveDraft() {
        if (!FlashLinkCustomKeys.supported(draftVk)) return;
        if (customKeys.add(draftVk, draftModifiers)) {
            open(Page.KEYS);
            return;
        }
        draftMessage(customKeys.full()
                ? "已达到 " + FlashLinkCustomKeys.MAX_ENTRIES + " 个上限，请先删除不用的按键。"
                : "这个按键已经在列表里了。");
    }

    private void toggleRecording() {
        if (recording) {
            stopRecording();
            return;
        }
        recording = true;
        game.startKeyRecording(new FlashLinkGame.KeyRecordingListener() {
            @Override public void recorded(int vk, byte modifiers) {
                draftVk = vk;
                draftModifiers = modifiers;
                stopRecording();
                refreshDraft();
            }

            @Override public void unsupported() {
                draftMessage("输入法只发送了文本，无法录出键位。请改用物理键盘、蓝牙键盘或下方预设按键。");
            }
        });
        if (recordField != null) {
            recordField.requestFocus();
            InputMethodManager input = (InputMethodManager) game.getSystemService(Context.INPUT_METHOD_SERVICE);
            if (input != null) input.showSoftInput(recordField, InputMethodManager.SHOW_IMPLICIT);
        }
        refreshRecording();
    }

    private void stopRecording() {
        if (!recording) return;
        recording = false;
        game.stopKeyRecording();
        hideKeyboard();
        refreshRecording();
    }

    /** The game already stopped recording (focus loss, pause); drop the editor state only. */
    void cancelKeyRecording() {
        if (!recording) return;
        recording = false;
        hideKeyboard();
        refreshRecording();
    }

    private void hideKeyboard() {
        if (recordField == null) return;
        InputMethodManager input = (InputMethodManager) game.getSystemService(Context.INPUT_METHOD_SERVICE);
        if (input != null) input.hideSoftInputFromWindow(recordField.getWindowToken(), 0);
        recordField.clearFocus();
    }

    private void refreshRecording() {
        if (recordButton != null) recordButton.setText(recording ? "停止录制" : "录制按键");
    }

    private void clearDraftViews() {
        draftToggles = null;
        draftPreview = null;
        draftHint = null;
        draftSave = null;
        recordButton = null;
        recordField = null;
    }

    /** Back key: stops recording first, then leaves the position-editing mode. */
    boolean handleCustomKeysBack() {
        if (recording) {
            stopRecording();
            return true;
        }
        return customOverlay.exitEditing();
    }

    private void sectionLabel(String text) {
        TextView view = label(text, 12, palette.muted);
        view.setPadding(dp(6), dp(10), dp(6), dp(2));
        panel.addView(view);
    }

    private void toast(String message) {
        Toast.makeText(game, message, Toast.LENGTH_SHORT).show();
    }

    private void key(int code) {
        game.keyboardEvent(true, (short)code);
        game.keyboardEvent(false, (short)code);
    }

    private void textDialog() {
        collapse();
        game.dockVirtualKeyboardForTextInput();
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(game, true);
        EditText entry = new EditText(builder.getContext());
        entry.setHint("发送到电脑");
        entry.setTextColor(palette.ink);
        entry.setHintTextColor(palette.muted);
        entry.setSingleLine(true);
        entry.setImeOptions(EditorInfo.IME_ACTION_SEND);
        entry.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(1024)});
        AlertDialog dialog = builder.setTitle("输入文字").setView(entry)
                .setNegativeButton("取消", null)
                .setPositiveButton("发送", (d, which) -> {
                    String value = entry.getText().toString();
                    if (!value.isEmpty() && !game.isFinishing()) {
                        game.onKeyMultiple(KeyEvent.KEYCODE_UNKNOWN, 1,
                                new KeyEvent(SystemClock.uptimeMillis(), value, 0, 0));
                    }
                }).create();
        entry.setOnEditorActionListener((v, action, key) -> {
            if (action != EditorInfo.IME_ACTION_SEND) return false;
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).performClick();
            return true;
        });
        dialog.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
        dialog.show();
        FlashLinkDesign.styleDialog(dialog, game, palette.surface, FlashLinkDesign.RADIUS_LG, 408);
        FlashLinkDesign.tintDialogButtons(dialog, palette.accentText, palette.muted);
        entry.requestFocus();
    }

    private LinearLayout row() {
        LinearLayout row = new LinearLayout(game);
        panel.addView(row, new LinearLayout.LayoutParams(MATCH, WRAP));
        return row;
    }

    private void item(LinearLayout row, String label, Runnable action) {
        TextView view = button(label, action);
        addCell(row, view, 48);
    }

    private void addCell(LinearLayout row, View view, int minimumHeight) {
        view.setMinimumHeight(dp(minimumHeight));
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(0, WRAP, 1f);
        p.setMargins(dp(2), dp(2), dp(2), dp(2));
        row.addView(view, p);
    }

    private TextView label(String text, int size, int color) {
        TextView view = new TextView(game);
        view.setText(text);
        view.setGravity(Gravity.CENTER_VERTICAL);
        view.setTextColor(color);
        view.setTextSize(size);
        return view;
    }

    private TextView button(String text, Runnable action) {
        TextView view = label(text, 14, palette.ink);
        view.setGravity(Gravity.CENTER);
        view.setBackground(tileBackground(palette.surface));
        view.setOnClickListener(v -> action.run());
        view.setFocusable(false);
        return view;
    }

    private RippleDrawable tileBackground(int color) {
        return FlashLinkDesign.pressable(color, palette.outline, FlashLinkDesign.RADIUS_SM,
                FlashLinkDesign.alpha(palette.accent, 0.26f), game);
    }

    private int dp(int size) {
        return Math.round(game.getResources().getDisplayMetrics().density * size);
    }
}
