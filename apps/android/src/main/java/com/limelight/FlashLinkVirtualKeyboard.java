// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.graphics.Rect;
import android.graphics.Region;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Build;
import android.os.SystemClock;
import android.view.DisplayCutout;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowInsets;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;

/**
 * Translucent floating 75% virtual keyboard overlay for the streaming window.
 * Supports drag-to-move, live opacity and size adjustments, side-edge docking/restoring,
 * preference persistence, safe-area clamping, and safe key release on lifecycle events.
 */
final class FlashLinkVirtualKeyboard extends FrameLayout {
    private static final String PREFS = "flashlink_virtual_keyboard";
    private static final String KEY_OPACITY = "opacity";
    private static final String KEY_SCALE = "scale";
    private static final String KEY_POS_X = "pos_x";
    private static final String KEY_POS_Y = "pos_y";
    private static final String KEY_DOCK_RIGHT = "dock_right";
    private static final String KEY_DOCK_Y = "dock_y";

    private enum Mode { HIDDEN, EXPANDED, DOCKED }

    boolean holdsVirtualKey(int vk) {
        return state.holdsVirtualKey(vk);
    }

    interface KeySink {
        void sendVirtualKey(int vk, boolean down, byte modifiers);
    }

    private final FlashLinkDesign.Palette palette;
    private final SharedPreferences preferences;
    private final FlashLinkVirtualKeyboardState state;
    private final Rect safe = new Rect();
    private final int[] location = new int[2];
    private final int[] rootLocation = new int[2];
    private final int slop;

    private final LinearLayout card;
    private final GradientDrawable cardBackground;
    private final LinearLayout dragBar;
    private final TextView statusLabel;
    private final TextView settingsButton;
    private final LinearLayout settingsPanel;
    private final SeekBar opacityBar;
    private final TextView opacityValue;
    private final SeekBar scaleBar;
    private final TextView scaleValue;
    private final FlashLinkVirtualKeyboardView keyGrid;

    private final LinearLayout dockHandle;
    private final GradientDrawable dockBackground;
    private final View dockGrip;
    private final Runnable fadeHandle = () -> fadeDockHandle(0.55f);

    private Mode mode = Mode.HIDDEN;
    private boolean layerVisible = true;
    private boolean settingsOpen;

    private float opacity;
    private float scale;
    private float posXFraction;
    private float posYFraction;
    private boolean dockRight;
    private float dockYFraction;

    private int dragPointer = -1;
    private float dragDownX, dragDownY;
    private int dragInitialLeft, dragInitialTop;
    private boolean draggingCard;
    private boolean draggingHandle;

    FlashLinkVirtualKeyboard(Context context, KeySink sink) {
        super(context);
        this.palette = FlashLinkDesign.overVideo(context);
        this.preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        this.slop = ViewConfiguration.get(context).getScaledTouchSlop();

        opacity = FlashLinkVirtualKeyboardGeometry.clampOpacity(
                preferences.getFloat(KEY_OPACITY, FlashLinkVirtualKeyboardGeometry.DEFAULT_OPACITY));
        scale = FlashLinkVirtualKeyboardGeometry.clampScale(
                preferences.getFloat(KEY_SCALE, FlashLinkVirtualKeyboardGeometry.DEFAULT_SCALE));
        posXFraction = FlashLinkVirtualKeyboardGeometry.clampFraction(
                preferences.getFloat(KEY_POS_X, FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_X),
                FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_X);
        posYFraction = FlashLinkVirtualKeyboardGeometry.clampFraction(
                preferences.getFloat(KEY_POS_Y, FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_Y),
                FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_Y);
        dockRight = preferences.getBoolean(KEY_DOCK_RIGHT, FlashLinkVirtualKeyboardGeometry.DEFAULT_DOCK_RIGHT);
        dockYFraction = FlashLinkVirtualKeyboardGeometry.clampFraction(
                preferences.getFloat(KEY_DOCK_Y, FlashLinkVirtualKeyboardGeometry.DEFAULT_DOCK_Y),
                FlashLinkVirtualKeyboardGeometry.DEFAULT_DOCK_Y);

        state = new FlashLinkVirtualKeyboardState(new FlashLinkVirtualKeyboardState.Output() {
            @Override public void keyEvent(int vk, boolean down, byte modifiers) {
                sink.sendVirtualKey(vk, down, modifiers);
            }
            @Override public void dockRequested() {
                dockToEdge();
            }
            @Override public void stateChanged() {
                refreshKeyboardVisuals();
            }
        }, SystemClock::uptimeMillis);

        card = new LinearLayout(context);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setPadding(dp(5), dp(3), dp(5), dp(5));
        cardBackground = FlashLinkDesign.outlined(
                FlashLinkDesign.alpha(palette.paper, 0.90f),
                palette.outline, 14f, context);
        card.setBackground(cardBackground);
        card.setClipToOutline(true);
        card.setElevation(dp(8));
        card.setClickable(true);
        card.setVisibility(GONE);

        // Top slim drag/control bar.
        dragBar = new LinearLayout(context);
        dragBar.setOrientation(LinearLayout.HORIZONTAL);
        dragBar.setGravity(Gravity.CENTER_VERTICAL);
        dragBar.setPadding(dp(6), 0, dp(2), 0);
        dragBar.setOnTouchListener((v, event) -> touchDragBar(event));

        statusLabel = new TextView(context);
        statusLabel.setText("拖动移动");
        statusLabel.setTextSize(11);
        statusLabel.setTextColor(palette.muted);
        statusLabel.setSingleLine(true);
        dragBar.addView(statusLabel, new LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));

        View gripPill = new View(context);
        gripPill.setBackground(FlashLinkDesign.shape(FlashLinkDesign.alpha(palette.ink, 0.34f), 3f, context));
        LinearLayout.LayoutParams gripParams = new LinearLayout.LayoutParams(dp(34), dp(3.5f));
        gripParams.setMargins(dp(6), 0, dp(6), 0);
        dragBar.addView(gripPill, gripParams);

        LinearLayout barRight = new LinearLayout(context);
        barRight.setOrientation(LinearLayout.HORIZONTAL);
        barRight.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);

        settingsButton = headerButton("⚙", "虚拟键盘设置", this::toggleSettings);
        barRight.addView(settingsButton, new LinearLayout.LayoutParams(dp(32), dp(26)));

        TextView closeButton = headerButton("✕", "关闭虚拟键盘", this::hide);
        barRight.addView(closeButton, new LinearLayout.LayoutParams(dp(32), dp(26)));

        dragBar.addView(barRight, new LinearLayout.LayoutParams(0, LayoutParams.MATCH_PARENT, 1f));
        card.addView(dragBar, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, dp(26)));

        // Inline live settings drawer (opacity + scale + reset).
        settingsPanel = new LinearLayout(context);
        settingsPanel.setOrientation(LinearLayout.VERTICAL);
        settingsPanel.setPadding(dp(10), dp(6), dp(10), dp(6));
        settingsPanel.setBackground(FlashLinkDesign.outlined(
                FlashLinkDesign.alpha(palette.surface, 0.96f),
                palette.outline, 10f, context));
        settingsPanel.setVisibility(GONE);

        opacityBar = createSeekBar(75);
        opacityValue = createValueText();
        settingsPanel.addView(sliderRow("透明度", opacityBar, opacityValue));

        scaleBar = createSeekBar(65);
        scaleValue = createValueText();
        settingsPanel.addView(sliderRow("大小", scaleBar, scaleValue));

        LinearLayout settingsActions = new LinearLayout(context);
        settingsActions.setOrientation(LinearLayout.HORIZONTAL);
        settingsActions.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        settingsActions.setPadding(0, dp(4), 0, 0);

        TextView resetBtn = actionPill("重置默认", palette.muted, this::resetAppearance);
        LinearLayout.LayoutParams resetParams = new LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, dp(30));
        resetParams.setMarginEnd(dp(8));
        settingsActions.addView(resetBtn, resetParams);

        TextView doneBtn = actionPill("完成", palette.accent, () -> setSettingsOpen(false));
        settingsActions.addView(doneBtn, new LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, dp(30)));
        settingsPanel.addView(settingsActions, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT));

        LinearLayout.LayoutParams settingsParams = new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT);
        settingsParams.setMargins(dp(2), dp(2), dp(2), dp(4));
        card.addView(settingsPanel, settingsParams);

        keyGrid = new FlashLinkVirtualKeyboardView(context, palette, state);
        card.addView(keyGrid, new LinearLayout.LayoutParams(LayoutParams.MATCH_PARENT, dp(180)));

        addView(card, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.LEFT));

        // Side-edge dock handle (shown when temporarily collapsed).
        dockHandle = new LinearLayout(context);
        dockHandle.setOrientation(LinearLayout.HORIZONTAL);
        dockHandle.setGravity(Gravity.CENTER);
        dockHandle.setElevation(dp(6));
        dockHandle.setContentDescription("展开虚拟键盘");
        dockBackground = new GradientDrawable();
        dockBackground.setColor(FlashLinkDesign.alpha(palette.surface, 0.90f));
        dockBackground.setStroke(Math.max(1, dp(1)), FlashLinkDesign.alpha(palette.accent, 0.55f));
        dockHandle.setBackground(dockBackground);
        dockHandle.setVisibility(GONE);
        dockHandle.setOnClickListener(v -> expand());
        dockHandle.setOnTouchListener((v, event) -> touchDockHandle(event));

        dockGrip = new View(context);
        dockGrip.setBackground(FlashLinkDesign.shape(FlashLinkDesign.alpha(palette.accent, 0.72f), 2f, context));

        ImageView dockIcon = new ImageView(context);
        Drawable icon = context.getDrawable(R.drawable.fl_keyboard).mutate();
        icon.setTint(palette.accent);
        dockIcon.setImageDrawable(icon);
        dockIcon.setScaleType(ImageView.ScaleType.FIT_CENTER);

        LinearLayout.LayoutParams gripBarParams = new LinearLayout.LayoutParams(dp(3), dp(22));
        gripBarParams.setMargins(dp(2), 0, dp(2), 0);
        LinearLayout.LayoutParams iconParams = new LinearLayout.LayoutParams(dp(20), dp(20));
        iconParams.setMargins(dp(3), 0, dp(3), 0);
        dockHandle.addView(dockGrip, gripBarParams);
        dockHandle.addView(dockIcon, iconParams);

        addView(dockHandle, new LayoutParams(dp(38), dp(58), Gravity.TOP | Gravity.LEFT));

        syncSlidersFromState();
        wireSliders();
        applyOpacity();
        updateDockHandleShape();
        setVisibility(GONE);
    }

    void toggle() {
        if (mode == Mode.EXPANDED) {
            hide();
        } else {
            expand();
        }
    }

    void expand() {
        mode = Mode.EXPANDED;
        updateModeViews();
    }

    void dockToEdge() {
        state.releaseAll();
        if (card.getWidth() > 0 && safe.width() > 0) {
            int handleH = dockHandle.getMeasuredHeight() > 0 ? dockHandle.getMeasuredHeight() : dp(58);
            dockRight = FlashLinkVirtualKeyboardGeometry.chooseDockSide(
                    Math.round(getX()), card.getWidth(), safe.left, safe.width(), dockRight);
            dockYFraction = FlashLinkVirtualKeyboardGeometry.fraction(
                    Math.round(getY()) + card.getHeight() / 2 - handleH / 2,
                    safe.top, safe.height(), handleH, dockYFraction);
            savePreferences();
        }
        setSettingsOpen(false);
        mode = Mode.DOCKED;
        updateDockHandleShape();
        updateModeViews();
        wakeDockHandle();
        scheduleFadeHandle();
    }

    /** Temporarily docks if currently expanded (e.g. when opening system text input dialog). */
    void dockIfExpanded() {
        if (mode == Mode.EXPANDED) {
            dockToEdge();
        } else {
            state.releaseAll();
        }
    }

    void hide() {
        state.releaseAll();
        setSettingsOpen(false);
        mode = Mode.HIDDEN;
        updateModeViews();
    }

    boolean handleBackPressed() {
        if (mode != Mode.EXPANDED) return false;
        if (settingsOpen) {
            setSettingsOpen(false);
            return true;
        }
        hide();
        return true;
    }

    void releaseAll() {
        state.releaseAll();
    }

    void desktopPointerDown() {
        state.desktopPointerDown();
    }

    void setLayerVisible(boolean visible) {
        layerVisible = visible;
        if (!visible) state.releaseAll();
        updateModeViews();
    }

    private void updateModeViews() {
        boolean showLayer = layerVisible && mode != Mode.HIDDEN;
        if (!showLayer || (mode == Mode.EXPANDED ? card : dockHandle).getVisibility() != VISIBLE) {
            dragPointer = -1;
            draggingCard = draggingHandle = false;
        }
        setVisibility(showLayer ? VISIBLE : GONE);
        card.setVisibility(showLayer && mode == Mode.EXPANDED ? VISIBLE : GONE);
        dockHandle.setVisibility(showLayer && mode == Mode.DOCKED ? VISIBLE : GONE);
        if (!showLayer || mode != Mode.DOCKED) {
            dockHandle.removeCallbacks(fadeHandle);
            dockHandle.animate().cancel();
        }
        requestLayout();
    }

    private void toggleSettings() {
        setSettingsOpen(!settingsOpen);
    }

    private void setSettingsOpen(boolean open) {
        if (settingsOpen == open) return;
        settingsOpen = open;
        settingsPanel.setVisibility(open ? VISIBLE : GONE);
        settingsButton.setTextColor(open ? palette.accent : palette.muted);
        applyOpacity();
        requestLayout();
    }

    private void resetAppearance() {
        opacity = FlashLinkVirtualKeyboardGeometry.DEFAULT_OPACITY;
        scale = FlashLinkVirtualKeyboardGeometry.DEFAULT_SCALE;
        posXFraction = FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_X;
        posYFraction = FlashLinkVirtualKeyboardGeometry.DEFAULT_POS_Y;
        syncSlidersFromState();
        applyOpacity();
        savePreferences();
        requestLayout();
    }

    private void syncSlidersFromState() {
        int opacityProgress = Math.round((opacity - FlashLinkVirtualKeyboardGeometry.MIN_OPACITY) * 100f);
        opacityBar.setProgress(Math.max(0, Math.min(opacityBar.getMax(), opacityProgress)));
        setSliderValue(opacityBar, opacityValue, opacity);

        int scaleProgress = Math.round((scale - FlashLinkVirtualKeyboardGeometry.MIN_SCALE) * 100f);
        scaleBar.setProgress(Math.max(0, Math.min(scaleBar.getMax(), scaleProgress)));
        setSliderValue(scaleBar, scaleValue, scale);
    }

    private void wireSliders() {
        opacityBar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar bar, int progress, boolean fromUser) {
                if (!fromUser) return;
                opacity = FlashLinkVirtualKeyboardGeometry.clampOpacity(
                        FlashLinkVirtualKeyboardGeometry.MIN_OPACITY + progress / 100f);
                setSliderValue(opacityBar, opacityValue, opacity);
                applyOpacity();
                preferences.edit().putFloat(KEY_OPACITY, opacity).apply();
            }
            @Override public void onStartTrackingTouch(SeekBar bar) {}
            @Override public void onStopTrackingTouch(SeekBar bar) {}
        });

        scaleBar.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar bar, int progress, boolean fromUser) {
                if (!fromUser) return;
                scale = FlashLinkVirtualKeyboardGeometry.clampScale(
                        FlashLinkVirtualKeyboardGeometry.MIN_SCALE + progress / 100f);
                setSliderValue(scaleBar, scaleValue, scale);
                requestLayout();
                preferences.edit().putFloat(KEY_SCALE, scale).apply();
            }
            @Override public void onStartTrackingTouch(SeekBar bar) {}
            @Override public void onStopTrackingTouch(SeekBar bar) {}
        });
    }

    private void applyOpacity() {
        // Preview exact user opacity on the key grid & drag bar, while keeping the
        // settings drawer readable if open.
        keyGrid.setAlpha(opacity);
        dragBar.setAlpha(settingsOpen ? Math.max(opacity, 0.85f) : opacity);
        float bgAlpha = settingsOpen ? Math.max(opacity * 0.90f, 0.78f) : opacity * 0.90f;
        cardBackground.setColor(FlashLinkDesign.alpha(palette.paper, bgAlpha));
        cardBackground.setStroke(Math.max(1, dp(1)), FlashLinkDesign.alpha(palette.ink, 0.14f * opacity));
        card.invalidate();
    }

    private static void setSliderValue(SeekBar bar, TextView value, float fraction) {
        String percent = Math.round(fraction * 100f) + "%";
        value.setText(percent);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) bar.setStateDescription(percent);
    }

    private void refreshKeyboardVisuals() {
        keyGrid.refreshKeys();
        String summary = state.activeModifierSummary();
        if (summary.isEmpty()) {
            statusLabel.setText("拖动移动");
            statusLabel.setTextColor(palette.muted);
            statusLabel.setTypeface(Typeface.DEFAULT, Typeface.NORMAL);
        } else {
            statusLabel.setText(summary);
            statusLabel.setTextColor(palette.accent);
            statusLabel.setTypeface(Typeface.DEFAULT, Typeface.BOLD);
        }
    }

    private void savePreferences() {
        preferences.edit()
                .putFloat(KEY_OPACITY, opacity)
                .putFloat(KEY_SCALE, scale)
                .putFloat(KEY_POS_X, posXFraction)
                .putFloat(KEY_POS_Y, posYFraction)
                .putBoolean(KEY_DOCK_RIGHT, dockRight)
                .putFloat(KEY_DOCK_Y, dockYFraction)
                .apply();
    }

    private void updateDockHandleShape() {
        float r = dp(14);
        if (dockRight) {
            dockBackground.setCornerRadii(new float[]{r, r, 0, 0, 0, 0, r, r});
        } else {
            dockBackground.setCornerRadii(new float[]{0, 0, r, r, r, r, 0, 0});
        }
        // Keep the grip bar on the inner edge facing the screen center.
        dockHandle.removeView(dockGrip);
        if (dockRight) {
            dockHandle.addView(dockGrip, 0);
        } else {
            dockHandle.addView(dockGrip);
        }
    }

    private void wakeDockHandle() {
        dockHandle.removeCallbacks(fadeHandle);
        dockHandle.animate().cancel();
        dockHandle.setAlpha(1f);
    }

    private void scheduleFadeHandle() {
        dockHandle.removeCallbacks(fadeHandle);
        if (mode == Mode.DOCKED) {
            dockHandle.postDelayed(fadeHandle, 1500);
        }
    }

    private void fadeDockHandle(float alpha) {
        dockHandle.removeCallbacks(fadeHandle);
        dockHandle.animate().cancel();
        if (FlashLinkDesign.reduced(getContext())) {
            dockHandle.setAlpha(alpha);
            return;
        }
        dockHandle.animate().alpha(alpha).setDuration(FlashLinkDesign.MEDIUM).start();
    }

    @Override protected void onDetachedFromWindow() {
        dragPointer = -1;
        draggingCard = draggingHandle = false;
        state.releaseAll();
        dockHandle.removeCallbacks(fadeHandle);
        dockHandle.animate().cancel();
        super.onDetachedFromWindow();
    }

    @Override public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        requestLayout();
        return super.onApplyWindowInsets(insets);
    }

    @Override public boolean gatherTransparentRegion(Region region) {
        boolean opaque = super.gatherTransparentRegion(region);
        if (dragPointer >= 0 && region != null && getParent() instanceof View) {
            // SurfaceView's window transparency hint is recomputed during layout. The keyboard
            // moves by translation between layouts, so reserve its travel area until release.
            // This changes compositor culling only; touch bounds still follow the keyboard.
            ((View) getParent()).getLocationInWindow(location);
            region.op(location[0] + safe.left, location[1] + safe.top,
                    location[0] + safe.right, location[1] + safe.bottom, Region.Op.DIFFERENCE);
        }
        return opaque;
    }

    private void updateSafeArea(int width, int height) {
        View parent = (View) getParent();
        int left = parent.getPaddingLeft(), top = parent.getPaddingTop();
        safe.set(left, top, left + width, top + height);
        WindowInsets insets = getRootWindowInsets();
        if (insets != null) {
            int l = insets.getSystemWindowInsetLeft(), r = insets.getSystemWindowInsetRight();
            int t = insets.getSystemWindowInsetTop(), b = insets.getSystemWindowInsetBottom();
            if (Build.VERSION.SDK_INT >= 28) {
                DisplayCutout cutout = insets.getDisplayCutout();
                if (cutout != null) {
                    l = Math.max(l, cutout.getSafeInsetLeft());
                    r = Math.max(r, cutout.getSafeInsetRight());
                    t = Math.max(t, cutout.getSafeInsetTop());
                    b = Math.max(b, cutout.getSafeInsetBottom());
                }
            }
            View root = getRootView();
            root.getLocationInWindow(rootLocation);
            parent.getLocationInWindow(location);
            int x = location[0] - rootLocation[0], y = location[1] - rootLocation[1];
            if (root.getWidth() > 0 && root.getHeight() > 0) {
                safe.intersect(l - x, t - y, root.getWidth() - r - x, root.getHeight() - b - y);
            }
        }
        if (safe.width() > dp(60) && safe.height() > dp(60)) safe.inset(dp(4), dp(4));
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int measuredW = MeasureSpec.getSize(widthSpec);
        int measuredH = MeasureSpec.getSize(heightSpec);
        updateSafeArea(measuredW, measuredH);

        if (dockHandle.getVisibility() == VISIBLE) {
            dockHandle.measure(
                    MeasureSpec.makeMeasureSpec(dp(38), MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(dp(58), MeasureSpec.EXACTLY));
            setMeasuredDimension(dockHandle.getMeasuredWidth(), dockHandle.getMeasuredHeight());
            return;
        }

        if (card.getVisibility() != VISIBLE) {
            setMeasuredDimension(0, 0);
            return;
        }

        int paddingH = card.getPaddingLeft() + card.getPaddingRight();
        int paddingV = card.getPaddingTop() + card.getPaddingBottom();
        float density = getResources().getDisplayMetrics().density;

        // First compute card width and estimate chrome height (drag bar + optional settings panel).
        FlashLinkVirtualKeyboardGeometry.Size initial = FlashLinkVirtualKeyboardGeometry.measure(
                safe.width(), safe.height(), dp(26) + paddingV, paddingH, density, scale);

        int extraSettingsH = 0;
        if (settingsPanel.getVisibility() == VISIBLE) {
            int innerW = Math.max(1, initial.cardWidth - paddingH - dp(4));
            settingsPanel.measure(
                    MeasureSpec.makeMeasureSpec(innerW, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(Math.max(1, safe.height() / 2), MeasureSpec.AT_MOST));
            extraSettingsH = settingsPanel.getMeasuredHeight() + dp(6);
        }

        FlashLinkVirtualKeyboardGeometry.Size size = FlashLinkVirtualKeyboardGeometry.measure(
                safe.width(), safe.height(), dp(26) + paddingV + extraSettingsH, paddingH, density, scale);

        LinearLayout.LayoutParams gridLp = (LinearLayout.LayoutParams) keyGrid.getLayoutParams();
        gridLp.height = size.gridHeight;

        card.measure(
                MeasureSpec.makeMeasureSpec(size.cardWidth, MeasureSpec.EXACTLY),
                MeasureSpec.makeMeasureSpec(Math.max(1, safe.height()), MeasureSpec.AT_MOST));
        setMeasuredDimension(card.getMeasuredWidth(), card.getMeasuredHeight());
    }

    @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
        // During rotation the root can still have its previous dimensions during measurement.
        View parent = (View) getParent();
        int measuredSafeWidth = safe.width(), measuredSafeHeight = safe.height();
        updateSafeArea(parent.getWidth() - parent.getPaddingLeft() - parent.getPaddingRight(),
                parent.getHeight() - parent.getPaddingTop() - parent.getPaddingBottom());
        if (safe.width() != measuredSafeWidth || safe.height() != measuredSafeHeight) post(this::requestLayout);

        // Android assigns each new pointer to a hit child of the stream's content frame.
        // Keep our hit bounds on the visible keyboard (or handle) even while another key is held.
        boolean docked = mode == Mode.DOCKED;
        View visible = docked ? dockHandle : card;
        int w = r - l, h = b - t;
        visible.layout(0, 0, w, h);
        if (draggingCard || draggingHandle) {
            setX(FlashLinkVirtualKeyboardGeometry.clampPosition(Math.round(getX()), safe.left, safe.right, w));
            setY(FlashLinkVirtualKeyboardGeometry.clampPosition(Math.round(getY()), safe.top, safe.bottom, h));
        } else {
            float horizontal = docked ? (dockRight ? 1f : 0f) : posXFraction;
            setX(FlashLinkVirtualKeyboardGeometry.coordinate(safe.left, safe.width(), w, horizontal));
            setY(FlashLinkVirtualKeyboardGeometry.coordinate(safe.top, safe.height(), h, docked ? dockYFraction : posYFraction));
        }
    }

    private boolean touchDragBar(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                dragPointer = event.getPointerId(0);
                dragDownX = event.getRawX();
                dragDownY = event.getRawY();
                dragInitialLeft = Math.round(getX());
                dragInitialTop = Math.round(getY());
                draggingCard = false;
                requestLayout();
                return true;
            case MotionEvent.ACTION_MOVE: {
                if (dragPointer < 0 || event.getPointerId(0) != dragPointer) return true;
                float dx = event.getRawX() - dragDownX;
                float dy = event.getRawY() - dragDownY;
                if (!draggingCard && Math.hypot(dx, dy) > slop) {
                    draggingCard = true;
                }
                if (draggingCard) {
                    int w = card.getMeasuredWidth();
                    int h = card.getMeasuredHeight();
                    int x = FlashLinkVirtualKeyboardGeometry.clampPosition(
                            dragInitialLeft + Math.round(dx), safe.left, safe.right, w);
                    int y = FlashLinkVirtualKeyboardGeometry.clampPosition(
                            dragInitialTop + Math.round(dy), safe.top, safe.bottom, h);
                    setX(x);
                    setY(y);
                }
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                if (event.getPointerId(event.getActionIndex()) != dragPointer) return true;
                if (draggingCard) {
                    posXFraction = FlashLinkVirtualKeyboardGeometry.fraction(
                            Math.round(getX()), safe.left, safe.width(), card.getWidth(), posXFraction);
                    posYFraction = FlashLinkVirtualKeyboardGeometry.fraction(
                            Math.round(getY()), safe.top, safe.height(), card.getHeight(), posYFraction);
                    savePreferences();
                }
                // fall through
            case MotionEvent.ACTION_CANCEL:
                dragPointer = -1;
                draggingCard = false;
                requestLayout();
                return true;
            default:
                return true;
        }
    }

    private boolean touchDockHandle(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                dragPointer = event.getPointerId(0);
                dragDownX = event.getRawX();
                dragDownY = event.getRawY();
                dragInitialLeft = Math.round(getX());
                dragInitialTop = Math.round(getY());
                draggingHandle = false;
                requestLayout();
                wakeDockHandle();
                dockHandle.setPressed(true);
                return true;
            case MotionEvent.ACTION_MOVE: {
                if (dragPointer < 0 || event.getPointerId(0) != dragPointer) return true;
                float dx = event.getRawX() - dragDownX;
                float dy = event.getRawY() - dragDownY;
                if (!draggingHandle && Math.hypot(dx, dy) > slop) {
                    draggingHandle = true;
                    dockHandle.setPressed(false);
                }
                if (draggingHandle) {
                    int w = dockHandle.getMeasuredWidth();
                    int h = dockHandle.getMeasuredHeight();
                    int x = FlashLinkVirtualKeyboardGeometry.clampPosition(
                            dragInitialLeft + Math.round(dx), safe.left, safe.right, w);
                    int y = FlashLinkVirtualKeyboardGeometry.clampPosition(
                            dragInitialTop + Math.round(dy), safe.top, safe.bottom, h);
                    setX(x);
                    setY(y);
                }
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                if (event.getPointerId(event.getActionIndex()) != dragPointer) return true;
                if (draggingHandle) {
                    dockRight = Math.round(getX()) + dockHandle.getWidth() / 2 >= safe.centerX();
                    dockYFraction = FlashLinkVirtualKeyboardGeometry.fraction(
                            Math.round(getY()), safe.top, safe.height(), dockHandle.getHeight(), dockYFraction);
                    updateDockHandleShape();
                    savePreferences();
                } else {
                    dockHandle.performClick();
                }
                // fall through
            case MotionEvent.ACTION_CANCEL:
                dragPointer = -1;
                draggingHandle = false;
                dockHandle.setPressed(false);
                requestLayout();
                scheduleFadeHandle();
                return true;
            default:
                return true;
        }
    }

    private TextView headerButton(String symbol, String description, Runnable action) {
        TextView btn = new TextView(getContext());
        btn.setText(symbol);
        btn.setTextSize(14);
        btn.setTextColor(palette.muted);
        btn.setGravity(Gravity.CENTER);
        btn.setContentDescription(description);
        btn.setFocusable(false);
        btn.setOnClickListener(v -> action.run());
        return btn;
    }

    private SeekBar createSeekBar(int max) {
        SeekBar bar = new SeekBar(getContext());
        bar.setMax(max);
        bar.setThumbTintList(ColorStateList.valueOf(palette.accent));
        bar.setProgressTintList(ColorStateList.valueOf(palette.accent));
        bar.setProgressBackgroundTintList(ColorStateList.valueOf(palette.outline));
        return bar;
    }

    private TextView createValueText() {
        TextView view = new TextView(getContext());
        view.setTextSize(12);
        view.setTextColor(palette.ink);
        view.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        return view;
    }

    private LinearLayout sliderRow(String title, SeekBar bar, TextView value) {
        LinearLayout row = new LinearLayout(getContext());
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);

        TextView label = new TextView(getContext());
        label.setText(title);
        bar.setId(View.generateViewId());
        label.setLabelFor(bar.getId());
        label.setTextSize(12);
        label.setTextColor(palette.muted);
        row.addView(label, new LinearLayout.LayoutParams(dp(44), LayoutParams.WRAP_CONTENT));
        row.addView(bar, new LinearLayout.LayoutParams(0, dp(32), 1f));
        row.addView(value, new LinearLayout.LayoutParams(dp(40), LayoutParams.WRAP_CONTENT));
        return row;
    }

    private TextView actionPill(String title, int textColor, Runnable action) {
        TextView btn = new TextView(getContext());
        btn.setText(title);
        btn.setTextSize(12);
        btn.setTextColor(textColor);
        btn.setGravity(Gravity.CENTER);
        btn.setPadding(dp(10), 0, dp(10), 0);
        btn.setBackground(FlashLinkDesign.pressable(
                FlashLinkDesign.alpha(palette.paper, 0.65f),
                palette.outline, 8f,
                FlashLinkDesign.alpha(palette.accent, 0.24f), getContext()));
        btn.setOnClickListener(v -> action.run());
        return btn;
    }

    private int dp(float value) {
        return Math.round(getResources().getDisplayMetrics().density * value);
    }
}
