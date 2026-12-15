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
import android.widget.EditText;
import android.widget.CheckBox;
import android.widget.FrameLayout;
import android.widget.ImageButton;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

import java.util.List;

/** In-session controls opened from the floating button. */
final class FlashLinkStreamTools {
    private static final int WRAP = -2, MATCH = -1;
    private final FlashLinkDesign.Palette palette;
    private enum Page { HOME, KEYS, GAMEPAD, DISPLAYS }
    private final FlashLinkGame game;
    private final FlashLinkControlDock layer;
    private final FlashLinkCustomKeysStore customKeys;
    private final FlashLinkCustomKeysOverlay customOverlay;
    private final FlashLinkGamepadStore gamepadStore;
    private final FlashLinkGamepadOverlay gamepadOverlay;
    private final LinearLayout panel;
    private final ScrollView sheet;
    private TextView resetButton;
    private FlashLinkCustomKeyDialog customDialog;
    private Page page;
    private Switch cursorSwitch;
    private Switch privacySwitch;
    private final LinearLayout privacyBanner;
    private final TextView privacyMessage;
    private final TextView reenablePrivacy;
    private LinearLayout displayChoices;
    private TextView privacyReason;
    private CheckBox lockOnExit;
    private TextView gamepadStatusBanner;
    private View qualityTile;
    private TextView qualityValue;
    private boolean zoomed;

    FlashLinkStreamTools(FlashLinkGame game) {
        this.game = game;
        palette = FlashLinkDesign.overVideo(game);
        // Keep the warning above the video even with the menu and metrics badge hidden.
        privacyBanner = new LinearLayout(game);
        privacyBanner.setGravity(Gravity.CENTER_VERTICAL);
        privacyBanner.setPadding(dp(12), dp(4), dp(4), dp(4));
        privacyBanner.setBackground(FlashLinkDesign.outlined(palette.surface, palette.danger,
                FlashLinkDesign.RADIUS_MD, game));
        privacyBanner.setElevation(dp(10));
        privacyBanner.setClickable(true);
        privacyBanner.setFocusable(false);
        privacyBanner.setVisibility(View.GONE);
        privacyMessage = label("", 14, palette.danger);
        privacyMessage.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        privacyMessage.setMaxWidth(dp(256));
        privacyMessage.setPadding(0, 0, dp(8), 0);
        privacyMessage.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_ASSERTIVE);
        privacyBanner.addView(privacyMessage, new LinearLayout.LayoutParams(WRAP, WRAP, 1f));
        reenablePrivacy = button("重新开启", game.privacy()::reenable);
        reenablePrivacy.setTextColor(palette.accentText);
        privacyBanner.addView(reenablePrivacy, new LinearLayout.LayoutParams(dp(76), dp(48)));
        TextView disconnect = button("断开连接", game::leaveStream);
        LinearLayout.LayoutParams exit = new LinearLayout.LayoutParams(dp(76), dp(48));
        exit.leftMargin = dp(4);
        privacyBanner.addView(disconnect, exit);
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
        customOverlay = new FlashLinkCustomKeysOverlay(game, customKeys, game.shortcutKeys);
        gamepadStore = new FlashLinkGamepadStore(game);
        gamepadOverlay = new FlashLinkGamepadOverlay(game, gamepadStore, new FlashLinkGamepadOverlay.HostSink() {
            @Override public void sendVirtualKey(int vk, boolean down) {
                game.shortcutKeys.key(vk, down);
            }

            @Override public void sendGamepadState(int buttonFlags,
                                                   short leftStickX, short leftStickY,
                                                   short rightStickX, short rightStickY,
                                                   byte leftTrigger, byte rightTrigger) {
                game.sendOverlayGamepadState(buttonFlags, leftStickX, leftStickY,
                        rightStickX, rightStickY, leftTrigger, rightTrigger);
            }
        });
    }

    void attachOverlays() {
        // Mount each gamepad control directly into the touch-splitting FrameLayout alongside
        // backgroundTouchView so holding a wheel/button never blocks another finger from rotating
        // the camera or dragging the stream view.
        View bg = game.findViewById(R.id.backgroundTouchView);
        FrameLayout host = bg != null && bg.getParent() instanceof FrameLayout
                ? (FrameLayout) bg.getParent()
                : game.findViewById(android.R.id.content);
        gamepadOverlay.attachTo(host);
        game.addContentView(customOverlay, new FrameLayout.LayoutParams(MATCH, MATCH));
    }

    void attachDock() {
        game.addContentView(layer, new FrameLayout.LayoutParams(MATCH, MATCH));
        FrameLayout.LayoutParams position = new FrameLayout.LayoutParams(WRAP, WRAP,
                Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        position.setMargins(dp(8), dp(40), dp(8), 0);
        game.addContentView(privacyBanner, position);
        privacyBanner.setOnApplyWindowInsetsListener((view, insets) -> {
            int[] safe = FlashLinkDesign.safeInsets(insets);
            int left = safe[0] + dp(8), top = safe[1] + dp(40), right = safe[2] + dp(8);
            if (position.leftMargin != left || position.topMargin != top || position.rightMargin != right) {
                position.setMargins(left, top, right, 0);
                view.setLayoutParams(position);
            }
            return insets;
        });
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
        customOverlay.setEditing(false);
        gamepadOverlay.setEditing(false);
        layer.clearModeHint();
        this.page = page;
        panel.removeAllViews();
        resetButton = null;
        cursorSwitch = null;
        privacySwitch = null;
        displayChoices = null;
        gamepadStatusBanner = null;
        qualityTile = null;
        qualityValue = null;
        LinearLayout header = row();
        if (page != Page.HOME) {
            TextView back = button("‹", () -> open(Page.HOME));
            back.setTextSize(24);
            back.setContentDescription("返回控制中心");
            header.addView(back, new LinearLayout.LayoutParams(dp(48), dp(48)));
        }
        TextView title = label(page == Page.KEYS ? "快捷键" :
                page == Page.GAMEPAD ? "虚拟操控" :
                page == Page.DISPLAYS ? "切换显示器" : "控制中心", 18, palette.ink);
        title.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        title.setPadding(dp(6), 0, 0, 0);
        header.addView(title, new LinearLayout.LayoutParams(WRAP, dp(48)));
        if (page == Page.HOME) homePanel();
        else if (page == Page.GAMEPAD) {
            gamepadPanel();
            game.refreshGamepadStatus();
        }
        else if (page == Page.DISPLAYS) {
            displayChoices = new LinearLayout(game);
            displayChoices.setOrientation(LinearLayout.VERTICAL);
            panel.addView(displayChoices);
        }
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
        layer.clearModeHint();
        page = null;
        cursorSwitch = null;
        privacySwitch = null;
        displayChoices = null;
        gamepadStatusBanner = null;
        qualityTile = null;
        qualityValue = null;
        layer.setPanelOpen(false);
        game.controlMenuChanged();
        game.restoreStreamFocus();
        return true;
    }

    /** Physical keyboard and mouse input has to keep reaching the stream, not this overlay. */
    private void keepStreamFocus() {
        unfocusable(panel);
        unfocusable(sheet);
    }

    private static void unfocusable(View view) {
        if (view instanceof EditText) return;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) unfocusable(group.getChildAt(i));
        }
        view.setFocusable(false);
        view.setFocusableInTouchMode(false);
    }

    void setVisible(boolean visible) {
        if (!visible) {
            collapse();
            dismissCustomDialog();
        }
        layer.setVisibility(visible ? View.VISIBLE : View.GONE);
        refreshPrivacy();
        customOverlay.setLayerVisible(visible);
        gamepadOverlay.setLayerVisible(visible);
    }

    void releaseOverlayControls() {
        customOverlay.releaseAll();
        gamepadOverlay.releaseAll();
    }

    boolean handleGamepadBack() {
        return gamepadOverlay.exitEditing();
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
        if (game.currentQuality() != null) {
            qualityValue = primary(first, "画面设置", game.qualityShortcutMode(), R.drawable.fl_display, () -> {
                collapse();
                game.showQualitySettings();
            });
            qualityTile = (View) qualityValue.getParent();
        }
        LinearLayout actions = row();
        tool(actions, "快捷键", R.drawable.fl_keys, () -> open(Page.KEYS));
        tool(actions, "虚拟键盘", R.drawable.fl_keyboard, () -> { collapse(); game.toggleKeyboard(); });
        tool(actions, "输入文字", R.drawable.fl_text, this::textDialog);
        actions = row();
        tool(actions, "声音", R.drawable.fl_sound, () -> { collapse(); FlashLinkAudio.show(game); });
        tool(actions, "切换显示器", R.drawable.fl_display, () -> open(Page.DISPLAYS));
        resetButton = tool(actions, "复位视图", R.drawable.fl_fit, () -> { game.resetViewport(); collapse(); });
        showViewReset(zoomed);

        LinearLayout gamepadQuickRow = row();
        LinearLayout gamepadCard = new LinearLayout(game);
        gamepadCard.setOrientation(LinearLayout.HORIZONTAL);
        gamepadCard.setGravity(Gravity.CENTER_VERTICAL);
        gamepadCard.setPadding(dp(10), dp(4), dp(6), dp(4));
        gamepadCard.setBackground(tileBackground(gamepadStore.overlayActive() ? palette.soft : palette.surface));
        gamepadCard.setFocusable(false);
        gamepadCard.setOnClickListener(v -> open(Page.GAMEPAD));

        LinearLayout gamepadMeta = new LinearLayout(game);
        gamepadMeta.setOrientation(LinearLayout.VERTICAL);
        TextView gamepadTitle = label("虚拟操控", 13, palette.muted);
        gamepadTitle.setCompoundDrawablesRelative(icon(R.drawable.fl_gamepad, 16, palette.accent), null, null, null);
        gamepadTitle.setCompoundDrawablePadding(dp(5));
        gamepadMeta.addView(gamepadTitle);
        TextView gamepadStateLabel = label(gamepadStore.statusSummary(), 14,
                gamepadStore.overlayActive() ? palette.accent : palette.ink);
        gamepadStateLabel.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        gamepadMeta.addView(gamepadStateLabel);
        gamepadCard.addView(gamepadMeta, new LinearLayout.LayoutParams(0, WRAP, 1f));

        ImageButton settings = new ImageButton(game);
        settings.setContentDescription("打开虚拟操控设置");
        settings.setImageDrawable(icon(R.drawable.fl_settings, 20, palette.accent));
        settings.setScaleType(ImageButton.ScaleType.CENTER_INSIDE);
        settings.setPadding(dp(14), dp(14), dp(14), dp(14));
        settings.setBackground(FlashLinkDesign.pressable(0, 0, FlashLinkDesign.RADIUS_SM,
                FlashLinkDesign.alpha(palette.accent, 0.26f), game));
        settings.setOnClickListener(v -> open(Page.GAMEPAD));
        gamepadCard.addView(settings, new LinearLayout.LayoutParams(dp(48), dp(48)));

        Switch quickGamepad = new Switch(game);
        styleSwitch(quickGamepad);
        quickGamepad.setChecked(gamepadStore.overlayActive());
        quickGamepad.setContentDescription("一键开关虚拟操控");
        quickGamepad.setOnCheckedChangeListener((v, checked) -> {
            gamepadStore.toggleOverlay(checked);
            gamepadStateLabel.setText(gamepadStore.statusSummary());
            gamepadStateLabel.setTextColor(gamepadStore.overlayActive() ? palette.accent : palette.ink);
            gamepadCard.setBackground(tileBackground(gamepadStore.overlayActive() ? palette.soft : palette.surface));
            if (checked) game.refreshGamepadStatus();
        });
        gamepadCard.addView(quickGamepad, new LinearLayout.LayoutParams(WRAP, dp(44)));
        addCell(gamepadQuickRow, gamepadCard, 54);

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
        FlashLinkPrivacyControl control = game.privacy();
        FlashLinkPrivacyControl.Notice notice = control.notice();
        if (notice == FlashLinkPrivacyControl.Notice.NONE || layer.getVisibility() != View.VISIBLE) {
            privacyBanner.setVisibility(View.GONE);
        } else {
            if (!notice.message.contentEquals(privacyMessage.getText())) privacyMessage.setText(notice.message);
            reenablePrivacy.setVisibility(notice.retry ? View.VISIBLE : View.GONE);
            if (privacyBanner.getVisibility() != View.VISIBLE) {
                privacyBanner.setVisibility(View.VISIBLE);
                privacyBanner.requestApplyInsets();
            }
        }
        if (privacySwitch == null) return;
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

    void refreshQuality() {
        if (qualityValue == null || game.currentQuality() == null) return;
        String mode = game.qualityShortcutMode();
        if (mode.contentEquals(qualityValue.getText())) return;
        qualityValue.setText(mode);
        if (qualityTile != null) qualityTile.setContentDescription("画面设置，" + mode);
    }

    private TextView primary(LinearLayout row, String title, String value, int icon, Runnable action) {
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
        selection.setMaxLines(1);
        selection.setEllipsize(TextUtils.TruncateAt.END);
        selection.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        tile.addView(selection);
        addCell(row, tile, 62);
        return selection;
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

    private void gamepadPanel() {
        sectionLabel("操控预设");
        LinearLayout presetRow1 = row();
        addChoiceCell(presetRow1, FlashLinkGamepadLayout.Preset.OFF.label,
                gamepadStore.preset() == FlashLinkGamepadLayout.Preset.OFF, () -> {
                    gamepadStore.setPreset(FlashLinkGamepadLayout.Preset.OFF);
                    open(Page.GAMEPAD);
                });
        addChoiceCell(presetRow1, FlashLinkGamepadLayout.Preset.WHEEL_ONLY.label,
                gamepadStore.preset() == FlashLinkGamepadLayout.Preset.WHEEL_ONLY, () -> {
                    gamepadStore.setPreset(FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
                    open(Page.GAMEPAD);
                });
        LinearLayout presetRow2 = row();
        addChoiceCell(presetRow2, FlashLinkGamepadLayout.Preset.COMPACT.label,
                gamepadStore.preset() == FlashLinkGamepadLayout.Preset.COMPACT, () -> {
                    gamepadStore.setPreset(FlashLinkGamepadLayout.Preset.COMPACT);
                    open(Page.GAMEPAD);
                });
        addChoiceCell(presetRow2, FlashLinkGamepadLayout.Preset.FULL.label,
                gamepadStore.preset() == FlashLinkGamepadLayout.Preset.FULL, () -> {
                    gamepadStore.setPreset(FlashLinkGamepadLayout.Preset.FULL);
                    open(Page.GAMEPAD);
                });

        sectionLabel("虚拟轮盘映射");
        LinearLayout modeRow = row();
        for (FlashLinkVirtualWheelLogic.MappingMode mode : FlashLinkVirtualWheelLogic.MappingMode.values()) {
            boolean selected = gamepadStore.wheelMode() == mode;
            addChoiceCell(modeRow, mode.label, selected, () -> {
                gamepadStore.setWheelMode(mode);
                if (!gamepadStore.overlayActive()) {
                    gamepadStore.setPreset(FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
                }
                open(Page.GAMEPAD);
            });
        }

        gamepadStatusBanner = label("", 12, palette.muted);
        gamepadStatusBanner.setPadding(dp(6), dp(6), dp(6), dp(4));
        panel.addView(gamepadStatusBanner);
        refreshGamepadStatus();

        sectionLabel("外观与手感");
        panel.addView(gamepadSliderRow("透明度",
                Math.round((gamepadStore.opacity() - FlashLinkGamepadLayout.MIN_OPACITY) * 100f),
                Math.round((FlashLinkGamepadLayout.MAX_OPACITY - FlashLinkGamepadLayout.MIN_OPACITY) * 100f),
                Math.round(gamepadStore.opacity() * 100f) + "%",
                (progress, valueView) -> {
                    float opacity = FlashLinkGamepadLayout.MIN_OPACITY + progress / 100f;
                    gamepadStore.setOpacity(opacity);
                    valueView.setText(Math.round(gamepadStore.opacity() * 100f) + "%");
                }), new LinearLayout.LayoutParams(MATCH, WRAP));

        panel.addView(gamepadSliderRow("整体尺寸",
                Math.round((gamepadStore.globalScale() - FlashLinkGamepadLayout.MIN_GLOBAL_SCALE) * 100f),
                Math.round((FlashLinkGamepadLayout.MAX_GLOBAL_SCALE - FlashLinkGamepadLayout.MIN_GLOBAL_SCALE) * 100f),
                Math.round(gamepadStore.globalScale() * 100f) + "%",
                (progress, valueView) -> {
                    float scale = FlashLinkGamepadLayout.MIN_GLOBAL_SCALE + progress / 100f;
                    gamepadStore.setGlobalScale(scale);
                    valueView.setText(Math.round(gamepadStore.globalScale() * 100f) + "%");
                }), new LinearLayout.LayoutParams(MATCH, WRAP));

        Switch haptic = new Switch(game);
        haptic.setText("触感反馈");
        styleSwitch(haptic);
        haptic.setChecked(gamepadStore.hapticEnabled());
        haptic.setOnCheckedChangeListener((v, checked) -> gamepadStore.setHapticEnabled(checked));
        panel.addView(haptic, new LinearLayout.LayoutParams(MATCH, dp(48)));

        boolean canEdit = gamepadStore.overlayActive();
        TextView arrange = button("调整布局与单键尺寸", () -> {
            if (!gamepadStore.overlayActive()) return;
            collapse();
            customOverlay.setEditing(false);
            gamepadOverlay.setEditing(true);
        });
        arrange.setEnabled(canEdit);
        arrange.setAlpha(canEdit ? 1f : 0.45f);
        LinearLayout.LayoutParams actionParams = new LinearLayout.LayoutParams(MATCH, dp(46));
        actionParams.setMargins(dp(2), dp(4), dp(2), dp(2));
        panel.addView(arrange, actionParams);

        TextView reset = button("恢复默认布局", () -> {
            gamepadStore.resetLayout();
            open(Page.GAMEPAD);
        });
        panel.addView(reset, actionParams);

        TextView tip = label("WASD / 方向键模式无需手柄驱动即可游玩键鼠游戏；手柄模式支持与右侧快捷键或画面触控多指并行操作。",
                12, palette.muted);
        tip.setPadding(dp(6), dp(4), dp(6), dp(6));
        panel.addView(tip);
    }

    void refreshGamepadStatus() {
        if (gamepadStatusBanner == null) return;
        boolean needsDriver = gamepadStore.profile().usesHostGamepad();
        if (!needsDriver) {
            gamepadStatusBanner.setVisibility(View.GONE);
            return;
        }
        FlashLinkGamepadStatus.Reply reply = game.gamepadStatus();
        if (reply == null || reply.state == FlashLinkGamepadStatus.State.UNKNOWN
                || reply.state == FlashLinkGamepadStatus.State.LEGACY) {
            gamepadStatusBanner.setText("当前使用手柄映射，需电脑端安装并启用 ViGEmBus 虚拟手柄驱动（可在 Windows 主机「设置 → 常规设置」安装）。");
            gamepadStatusBanner.setTextColor(palette.muted);
            gamepadStatusBanner.setVisibility(View.VISIBLE);
        } else if (reply.state == FlashLinkGamepadStatus.State.READY) {
            gamepadStatusBanner.setText("✓ 电脑端虚拟手柄驱动已就绪。");
            gamepadStatusBanner.setTextColor(palette.accent);
            gamepadStatusBanner.setVisibility(View.VISIBLE);
        } else {
            gamepadStatusBanner.setText("⚠ " + reply.reason);
            gamepadStatusBanner.setTextColor(palette.danger);
            gamepadStatusBanner.setVisibility(View.VISIBLE);
        }
    }

    private interface SliderConsumer {
        void onChanged(int progress, TextView valueView);
    }

    private LinearLayout gamepadSliderRow(String title, int initial, int max, String initialText,
                                          SliderConsumer consumer) {
        LinearLayout line = new LinearLayout(game);
        line.setOrientation(LinearLayout.HORIZONTAL);
        line.setGravity(Gravity.CENTER_VERTICAL);
        line.setPadding(dp(4), dp(2), dp(4), dp(2));

        TextView name = label(title, 13, palette.muted);
        line.addView(name, new LinearLayout.LayoutParams(dp(58), WRAP));

        SeekBar bar = new SeekBar(game);
        bar.setMax(max);
        bar.setProgress(Math.max(0, Math.min(max, initial)));
        bar.setThumbTintList(ColorStateList.valueOf(palette.accent));
        bar.setProgressTintList(ColorStateList.valueOf(palette.accent));
        bar.setProgressBackgroundTintList(ColorStateList.valueOf(palette.outline));
        bar.setFocusable(false);

        TextView value = label(initialText, 12, palette.ink);
        value.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);

        bar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                if (!fromUser) return;
                consumer.onChanged(progress, value);
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) {}
            @Override public void onStopTrackingTouch(SeekBar seekBar) {}
        });

        line.addView(bar, new LinearLayout.LayoutParams(0, dp(36), 1f));
        line.addView(value, new LinearLayout.LayoutParams(dp(42), WRAP));
        return line;
    }

    private void addChoiceCell(LinearLayout row, String text, boolean selected, Runnable action) {
        TextView view = button(text, action);
        view.setTextSize(13);
        view.setSingleLine(true);
        view.setSelected(selected);
        if (selected) {
            view.setTextColor(palette.accent);
            view.setBackground(FlashLinkDesign.pressable(palette.soft, palette.accent,
                    FlashLinkDesign.RADIUS_SM, FlashLinkDesign.alpha(palette.accent, 0.26f), game));
        }
        addCell(row, view, 42);
    }

    private void keyPanel() {
        LinearLayout row = row();
        item(row, "空格", () -> key(KeyEvent.KEYCODE_SPACE));
        item(row, "回车", () -> key(KeyEvent.KEYCODE_ENTER));
        item(row, "Esc", () -> key(KeyEvent.KEYCODE_ESCAPE));
        row = row();
        item(row, "上一页", () -> key(KeyEvent.KEYCODE_PAGE_UP));
        item(row, "下一页", () -> key(KeyEvent.KEYCODE_PAGE_DOWN));

        sectionLabel("自定义按键");
        List<FlashLinkCustomKeys.Entry> entries = customKeys.entries();
        LinearLayout actions = row();
        TextView add = button("＋ 添加按键", this::openCustomKeyDialog);
        add.setTextColor(palette.accentText);
        add.setBackground(tileBackground(palette.soft));
        add.setEnabled(!customKeys.full());
        add.setAlpha(customKeys.full() ? 0.45f : 1f);
        addCell(actions, add, 46);

        Switch shown = new Switch(game);
        styleSwitch(shown);
        shown.setChecked(customKeys.shown());
        shown.setOnCheckedChangeListener((v, checked) -> customKeys.setShown(checked));

        TextView arrange = button("调整位置", () -> {
            if (!customKeys.hasPinned()) return;
            collapse();
            gamepadOverlay.setEditing(false);
            customOverlay.setEditing(true);
        });
        addCell(actions, arrange, 46);
        if (!entries.isEmpty()) panel.addView(shown, new LinearLayout.LayoutParams(MATCH, dp(48)));
        Runnable refreshPinControls = () -> {
            boolean hasPinned = customKeys.hasPinned();
            shown.setText("显示固定按键  " + FlashLinkCustomKeys.pinnedCount(entries)
                    + " / " + FlashLinkCustomKeys.MAX_PINNED);
            shown.setEnabled(hasPinned);
            arrange.setEnabled(hasPinned);
            arrange.setAlpha(hasPinned ? 1f : 0.45f);
        };
        refreshPinControls.run();
        for (FlashLinkCustomKeys.Entry entry : entries) {
            customRow(entry, refreshPinControls);
        }

        if (customKeys.full()) {
            TextView full = label("已保存 " + FlashLinkCustomKeys.MAX_ENTRIES + " 个按键，删除后可继续添加。", 12, palette.muted);
            full.setPadding(dp(6), dp(6), dp(6), dp(6));
            panel.addView(full);
        }
    }

    private void customRow(FlashLinkCustomKeys.Entry entry, Runnable refreshPinControls) {
        LinearLayout line = row();
        TextView send = button(entry.label, () -> game.shortcutKeys.tap(entry.vk, entry.modifiers));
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
        LinearLayout.LayoutParams pinParams = new LinearLayout.LayoutParams(WRAP, dp(48));
        pinParams.setMarginEnd(dp(10));
        line.addView(pin, pinParams);

        TextView remove = button("✕", () -> {
            customKeys.remove(entry.id);
            open(Page.KEYS);
        });
        remove.setContentDescription("删除 " + entry.label);
        line.addView(remove, new LinearLayout.LayoutParams(dp(44), dp(48)));
    }

    private void openCustomKeyDialog() {
        if (customKeys.full()) return;
        collapse();
        dismissCustomDialog();
        FlashLinkCustomKeyDialog.Host host = new FlashLinkCustomKeyDialog.Host() {
            @Override public android.app.Activity activity() { return game; }
            @Override public void startKeyRecording(boolean computer, FlashLinkCustomKeyDialog.RecordingListener listener) {
                FlashLinkGame.KeyRecordingListener bridge = new FlashLinkGame.KeyRecordingListener() {
                    @Override public void recorded(int vk, byte modifiers) { listener.recorded(vk, modifiers); }
                    @Override public void unsupported() { listener.unsupported(); }
                    @Override public void unavailable(String message) { listener.unavailable(message); }
                    @Override public void status(String message) { listener.status(message); }
                };
                if (computer) game.startComputerRecording(bridge);
                else game.startKeyRecording(bridge);
            }
            @Override public void stopKeyRecording(boolean computer) {
                if (computer) game.stopComputerRecording();
                else game.stopKeyRecording();
            }
            @Override public boolean routeRecordingKey(KeyEvent event) { return game.routeRecordingKey(event); }
        };
        customDialog = new FlashLinkCustomKeyDialog(host, customKeys, () -> {
            customDialog = null;
            if (!game.isFinishing() && !game.isDestroyed()) open(Page.KEYS);
        });
        customDialog.show();
    }

    void dismissCustomDialog() {
        if (customDialog != null) {
            customDialog.dismissForSystem();
            customDialog = null;
        }
    }

    void reconfigureCustomDialog() {
        if (customDialog != null) customDialog.reconfigure();
    }

    /** The game already stopped recording (focus loss, pause); drop the editor state only. */
    void cancelKeyRecording() {
        if (customDialog != null) customDialog.cancelRecording();
    }

    /** Back key: leaves the position-editing mode when active. */
    boolean handleCustomKeysBack() {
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
