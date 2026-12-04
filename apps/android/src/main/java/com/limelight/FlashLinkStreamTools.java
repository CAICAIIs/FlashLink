// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.AlertDialog;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.SystemClock;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.CheckBox;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import com.limelight.binding.input.evdev.EvdevListener;

/** In-session controls opened from the floating button. */
final class FlashLinkStreamTools {
    private static final int WRAP = -2, MATCH = -1;
    private final FlashLinkDesign.Palette palette;
    private enum Page { HOME, MOUSE, KEYS, DISPLAYS }
    private final FlashLinkGame game;
    private final FlashLinkControlDock layer;
    private final LinearLayout panel;
    private final ScrollView sheet;
    private TextView resetButton, dragButton;
    private Page page;
    private Switch cursorSwitch;
    private Switch privacySwitch;
    private LinearLayout displayChoices;
    private TextView privacyReason;
    private CheckBox lockOnExit;
    private boolean zoomed, drag;
    private float lastX, lastY;
    private int trackingPointer = -1;

    FlashLinkStreamTools(FlashLinkGame game) {
        this.game = game;
        palette = FlashLinkDesign.overVideo(game);
        panel = new LinearLayout(game);
        panel.setOrientation(LinearLayout.VERTICAL);
        panel.setPadding(dp(12), dp(6), dp(12), dp(6));
        sheet = new ScrollView(game);
        sheet.setBackground(shape(FlashLinkDesign.alpha(palette.surface, 0.96f), (int) FlashLinkDesign.RADIUS_LG));
        sheet.setClipToOutline(true);
        sheet.setFillViewport(false);
        sheet.setElevation(dp(8));
        sheet.setClickable(true);
        sheet.addView(panel);
        layer = new FlashLinkControlDock(game, palette, sheet, () -> {
            if (!collapse()) open(Page.HOME);
        }, this::collapse);
    }

    void attach() {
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
        game.cancelTouchscreenInput();
        release();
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
        TextView title = label(page == Page.MOUSE ? "虚拟鼠标" : page == Page.KEYS ? "快捷键" :
                page == Page.DISPLAYS ? "切换显示器" : "控制中心", 18, palette.ink);
        title.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        title.setPadding(dp(6), 0, 0, 0);
        header.addView(title, new LinearLayout.LayoutParams(WRAP, dp(48)));
        if (page == Page.HOME) homePanel();
        else if (page == Page.MOUSE) mousePanel();
        else if (page == Page.DISPLAYS) {
            displayChoices = new LinearLayout(game);
            displayChoices.setOrientation(LinearLayout.VERTICAL);
            panel.addView(displayChoices);
        }
        else keyPanel();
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

    boolean mousePanelOpen() { return page == Page.MOUSE; }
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
        release();
        boolean wasMouse = mousePanelOpen();
        page = null;
        cursorSwitch = null;
        privacySwitch = null;
        displayChoices = null;
        layer.setPanelOpen(false);
        game.controlMenuChanged();
        if (wasMouse) game.refreshCursor();
        return true;
    }

    void setVisible(boolean visible) {
        if (!visible) collapse();
        layer.setVisibility(visible ? View.VISIBLE : View.GONE);
    }

    void release() {
        layer.clearModeHint();
        trackingPointer = -1;
        if (drag) {
            game.mouseButtonEvent(EvdevListener.BUTTON_LEFT, false);
            drag = false;
            dragButton.setText("拖动");
        }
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
        tool(actions, "虚拟鼠标", R.drawable.fl_mouse, () -> open(Page.MOUSE));
        tool(actions, "快捷键", R.drawable.fl_keys, () -> open(Page.KEYS));
        tool(actions, "系统键盘", R.drawable.fl_keyboard, () -> { collapse(); game.toggleKeyboard(); });
        actions = row();
        tool(actions, "输入文字", R.drawable.fl_text, this::textDialog);
        tool(actions, "声音", R.drawable.fl_sound, () -> { collapse(); FlashLinkAudio.show(game); });
        resetButton = tool(actions, "复位视图", R.drawable.fl_fit, () -> { game.resetViewport(); collapse(); });
        showViewReset(zoomed);

        TextView displays = button("切换显示器", () -> open(Page.DISPLAYS));
        displays.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
        displays.setPadding(dp(10), 0, dp(8), 0);
        displays.setCompoundDrawablePadding(dp(8));
        displays.setCompoundDrawablesRelative(icon(R.drawable.fl_display, 18, palette.accent), null,
                icon(R.drawable.fl_chevron_right, 16, palette.muted), null);
        addCell(row(), displays, 48);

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
        if (!game.isTouchscreenTrackpad()) {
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
        tile.setFocusable(true);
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

    private void mousePanel() {
        TextView pad = button("触控板", () -> click(EvdevListener.BUTTON_LEFT));
        pad.setContentDescription("滑动以移动指针，轻点以单击");
        pad.setBackground(shape(palette.soft, (int) FlashLinkDesign.RADIUS_SM));
        pad.setOnTouchListener(new View.OnTouchListener() {
            private float startX, startY;
            private boolean moved;
            @Override public boolean onTouch(View view, MotionEvent event) {
                int action = event.getActionMasked();
                if (action == MotionEvent.ACTION_DOWN) {
                    view.getParent().requestDisallowInterceptTouchEvent(true);
                    trackingPointer = event.getPointerId(0);
                    lastX = startX = event.getX();
                    lastY = startY = event.getY();
                    moved = false;
                } else if (action == MotionEvent.ACTION_MOVE) {
                    int i = event.findPointerIndex(trackingPointer);
                    if (i >= 0) {
                        float x = event.getX(i), y = event.getY(i);
                        if (!moved) moved = Math.hypot(x - startX, y - startY) > dp(3);
                        if (moved) {
                            int dx = Math.round(x - lastX), dy = Math.round(y - lastY);
                            if (dx != 0 || dy != 0) game.mouseMove(dx, dy);
                            lastX += dx;
                            lastY += dy;
                        }
                    }
                } else if (action == MotionEvent.ACTION_CANCEL) {
                    release();
                } else if ((action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP)
                        && event.getPointerId(event.getActionIndex()) == trackingPointer) {
                    if (!moved && !drag) view.performClick();
                    trackingPointer = -1;
                }
                return true;
            }
        });
        panel.addView(pad, new LinearLayout.LayoutParams(MATCH, dp(90)));
        LinearLayout row = row();
        item(row, "左键", () -> click(EvdevListener.BUTTON_LEFT));
        item(row, "中键", () -> click(EvdevListener.BUTTON_MIDDLE));
        item(row, "右键", () -> click(EvdevListener.BUTTON_RIGHT));
        row = row();
        item(row, "上滚", () -> game.mouseVScroll((byte)1));
        item(row, "下滚", () -> game.mouseVScroll((byte)-1));
        dragButton = item(row, "拖动", () -> {
            drag = !drag;
            game.mouseButtonEvent(EvdevListener.BUTTON_LEFT, drag);
            dragButton.setText(drag ? "松开" : "拖动");
        });
    }

    private void click(int button) {
        release();
        game.mouseButtonEvent(button, true);
        game.mouseButtonEvent(button, false);
    }

    private void keyPanel() {
        LinearLayout row = row();
        item(row, "空格", () -> key(KeyEvent.KEYCODE_SPACE));
        item(row, "回车", () -> key(KeyEvent.KEYCODE_ENTER));
        item(row, "Esc", () -> key(KeyEvent.KEYCODE_ESCAPE));
        row = row();
        item(row, "上一页", () -> key(KeyEvent.KEYCODE_PAGE_UP));
        item(row, "下一页", () -> key(KeyEvent.KEYCODE_PAGE_DOWN));
    }

    private void key(int code) {
        game.keyboardEvent(true, (short)code);
        game.keyboardEvent(false, (short)code);
    }

    private void textDialog() {
        collapse();
        EditText entry = new EditText(game);
        entry.setHint("发送到电脑");
        entry.setTextColor(palette.ink);
        entry.setHintTextColor(palette.muted);
        entry.setSingleLine(true);
        entry.setImeOptions(EditorInfo.IME_ACTION_SEND);
        entry.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(1024)});
        AlertDialog dialog = new AlertDialog.Builder(game).setTitle("输入文字").setView(entry)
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
        FlashLinkDesign.tintDialogButtons(dialog, palette.accent, palette.muted);
        entry.requestFocus();
    }

    private LinearLayout row() {
        LinearLayout row = new LinearLayout(game);
        panel.addView(row, new LinearLayout.LayoutParams(MATCH, WRAP));
        return row;
    }

    private TextView item(LinearLayout row, String label, Runnable action) {
        TextView view = button(label, action);
        addCell(row, view, 48);
        return view;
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
        view.setFocusable(true);
        return view;
    }

    private RippleDrawable tileBackground(int color) {
        return FlashLinkDesign.pressable(color, palette.outline, FlashLinkDesign.RADIUS_SM,
                FlashLinkDesign.alpha(palette.accent, 0.26f), game);
    }

    private GradientDrawable shape(int color, int radius) {
        return FlashLinkDesign.shape(color, radius, game);
    }

    private int dp(int size) {
        return Math.round(game.getResources().getDisplayMetrics().density * size);
    }
}
