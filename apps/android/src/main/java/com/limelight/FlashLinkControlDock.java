// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.ColorStateList;
import android.graphics.Rect;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.InsetDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Build;
import android.view.DisplayCutout;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowInsets;
import android.widget.FrameLayout;
import android.widget.ImageButton;
import android.widget.ScrollView;
import android.widget.TextView;

/** A dock in the player's window. When closed, only the orb participates in hit testing. */
final class FlashLinkControlDock extends FrameLayout {
    private final SharedPreferences preferences;
    private final View outside;
    private final ImageButton orb;
    private final ScrollView sheet;
    private final TextView modeHint;
    private final Rect safe = new Rect();
    private final int[] location = new int[2];
    private final int[] rootLocation = new int[2];
    private final int slop;
    private float widthFraction, heightFraction;
    private int pointer = -1;
    private float downX, downY;
    private int initialLeft, initialTop;
    private boolean dragging;
    private final Runnable fade;
    private final Runnable fadeModeHint = this::fadeModeHint;

    FlashLinkControlDock(Context context, FlashLinkDesign.Palette palette, ScrollView sheet, Runnable toggle, Runnable dismiss) {
        super(context);
        this.sheet = sheet;
        slop = ViewConfiguration.get(context).getScaledTouchSlop();
        preferences = context.getSharedPreferences("flashlink_control_dock", Context.MODE_PRIVATE);
        // Earlier versions saved just the nearest edge along the horizontal axis.
        widthFraction = preferences.getFloat("width_fraction", preferences.getBoolean("right", true) ? 1f : 0f);
        heightFraction = preferences.getFloat("height_fraction", 0.35f);

        // Keyboard focus has to stay on the stream view while the dock is attached.
        setFocusable(false);
        setFocusableInTouchMode(false);

        outside = new View(context);
        outside.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        outside.setFocusable(false);
        outside.setFocusableInTouchMode(false);
        outside.setOnClickListener(v -> dismiss.run());
        outside.setVisibility(GONE);
        addView(outside, new LayoutParams(-1, -1));
        sheet.setVisibility(GONE);
        addView(sheet);

        modeHint = new TextView(context);
        modeHint.setTextSize(14);
        modeHint.setTextColor(palette.ink);
        modeHint.setGravity(Gravity.CENTER);
        modeHint.setPadding(dp(12), dp(5), dp(12), dp(5));
        modeHint.setBackground(FlashLinkDesign.shape(FlashLinkDesign.alpha(palette.surface, 0.92f),
                FlashLinkDesign.RADIUS_MD, context));
        modeHint.setAccessibilityLiveRegion(ACCESSIBILITY_LIVE_REGION_POLITE);
        modeHint.setVisibility(GONE);
        addView(modeHint, new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT));

        orb = new ImageButton(context);
        orb.setContentDescription("打开控制中心");
        orb.setScaleType(ImageButton.ScaleType.CENTER);
        orb.setPadding(0, 0, 0, 0);
        orb.setImageResource(R.drawable.fl_bolt);
        orb.setColorFilter(palette.onAccent);
        GradientDrawable disc = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                new int[]{FlashLinkDesign.mix(palette.accent, palette.surface, 0.15f), palette.accent});
        disc.setShape(GradientDrawable.OVAL);
        disc.setStroke(dp(1), 0x66ffffff);
        RippleDrawable ripple = new RippleDrawable(ColorStateList.valueOf(0x40ffffff), disc, null);
        orb.setBackground(new InsetDrawable(ripple, dp(7)));
        orb.setElevation(dp(3));
        orb.setFocusable(false);
        orb.setFocusableInTouchMode(false);
        orb.setOnClickListener(v -> toggle.run());
        orb.setOnTouchListener((v, event) -> touchOrb(event));
        addView(orb, new LayoutParams(dp(48), dp(48), Gravity.TOP | Gravity.LEFT));
        fade = () -> fadeOrb(0.40f);
        scheduleFade();
    }

    private void fadeOrb(float alpha) {
        orb.removeCallbacks(fade);
        orb.animate().cancel();
        if (FlashLinkDesign.reduced(getContext())) {
            orb.setAlpha(alpha);
            return;
        }
        orb.animate().alpha(alpha).setDuration(FlashLinkDesign.MEDIUM).start();
    }

    void setPanelOpen(boolean open) {
        outside.setVisibility(open ? VISIBLE : GONE);
        sheet.setVisibility(open ? VISIBLE : GONE);
        orb.setContentDescription(open ? "收起控制中心" : "打开控制中心");
        wakeOrb();
        if (!open) scheduleFade();
    }

    private void wakeOrb() {
        orb.removeCallbacks(fade);
        orb.animate().cancel();
        orb.setAlpha(1f);
    }

    void showModeHint(boolean trackpad) {
        clearModeHint();
        modeHint.setAlpha(1f);
        modeHint.setText(trackpad ? "已切换至触控板模式" : "已切换至直接触控");
        modeHint.setVisibility(VISIBLE);
        modeHint.postDelayed(fadeModeHint, 1200);
    }

    private void fadeModeHint() {
        if (FlashLinkDesign.reduced(getContext())) {
            modeHint.setVisibility(GONE);
        } else {
            modeHint.animate().alpha(0f).setDuration(FlashLinkDesign.MEDIUM)
                    .withEndAction(() -> modeHint.setVisibility(GONE)).start();
        }
    }

    void clearModeHint() {
        if (modeHint.getVisibility() != VISIBLE) return;
        modeHint.removeCallbacks(fadeModeHint);
        modeHint.animate().cancel();
        modeHint.setVisibility(GONE);
    }

    private void scheduleFade() {
        orb.removeCallbacks(fade);
        if (sheet.getVisibility() != VISIBLE) orb.postDelayed(fade, 1500);
    }

    @Override protected void onDetachedFromWindow() {
        clearModeHint();
        orb.removeCallbacks(fade);
        orb.animate().cancel();
        super.onDetachedFromWindow();
    }

    @Override public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        requestLayout();
        return super.onApplyWindowInsets(insets);
    }

    // Express window insets in layer coordinates. Some devices already inset the content view.
    private void updateSafeArea(int width, int height) {
        safe.set(0, 0, width, height);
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
            getLocationInWindow(location);
            int x = location[0] - rootLocation[0], y = location[1] - rootLocation[1];
            if (root.getWidth() > 0 && root.getHeight() > 0) {
                safe.intersect(l - x, t - y, root.getWidth() - r - x, root.getHeight() - b - y);
            }
        }
        if (safe.width() > dp(60) && safe.height() > dp(60)) safe.inset(dp(4), dp(4));
    }

    @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
        if (outside.getVisibility() == VISIBLE) outside.layout(0, 0, r - l, b - t);
        updateSafeArea(r - l, b - t);
        int x = safe.left + FlashLinkOrbLayout.offset(widthFraction, safe.width() - orb.getMeasuredWidth());
        int y = safe.top + FlashLinkOrbLayout.offset(heightFraction, safe.height() - orb.getMeasuredHeight());
        // Keep the orb under the finger if a layout pass happens during a drag.
        placeOrb(dragging ? orb.getLeft() : x, dragging ? orb.getTop() : y);
        if (modeHint.getVisibility() == VISIBLE) {
            modeHint.measure(MeasureSpec.makeMeasureSpec(safe.width(), MeasureSpec.AT_MOST),
                    MeasureSpec.makeMeasureSpec(safe.height(), MeasureSpec.AT_MOST));
            int hintWidth = modeHint.getMeasuredWidth(), hintHeight = modeHint.getMeasuredHeight();
            int left = safe.centerX() - hintWidth / 2;
            int top = Math.max(safe.top, Math.min(safe.top + dp(8), safe.bottom - hintHeight));
            modeHint.layout(left, top, left + hintWidth, top + hintHeight);
        }
        if (sheet.getVisibility() == VISIBLE) {
            FlashLinkOrbLayout panel = new FlashLinkOrbLayout(safe.width(), safe.height(),
                    orb.getLeft() - safe.left, orb.getTop() - safe.top, orb.getWidth(), dp(4), dp(240), dp(302));
            sheet.measure(MeasureSpec.makeMeasureSpec(panel.width, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(panel.maxHeight, MeasureSpec.AT_MOST));
            int left = safe.left + panel.left;
            int top = safe.top + panel.top(sheet.getMeasuredHeight());
            sheet.layout(left, top, left + panel.width, top + sheet.getMeasuredHeight());
        }
    }

    private void placeOrb(int x, int y) {
        int w = orb.getMeasuredWidth(), h = orb.getMeasuredHeight();
        x = clamp(x, safe.left, safe.right - w);
        y = clamp(y, safe.top, safe.bottom - h);
        orb.layout(x, y, x + w, y + h);
    }

    private boolean touchOrb(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                pointer = event.getPointerId(0);
                dragging = false;
                downX = event.getRawX();
                downY = event.getRawY();
                initialLeft = orb.getLeft();
                initialTop = orb.getTop();
                wakeOrb();
                orb.setPressed(true);
                break;
            case MotionEvent.ACTION_MOVE:
            case MotionEvent.ACTION_POINTER_UP:
            case MotionEvent.ACTION_UP:
                if (pointer < 0 || (event.getActionMasked() == MotionEvent.ACTION_POINTER_UP &&
                        event.getPointerId(event.getActionIndex()) != pointer)) break;
                int index = event.findPointerIndex(pointer);
                if (index < 0) break;
                // Indexed raw coordinates only exist from API 29; the orb has no scale or rotation.
                float dx = event.getRawX() - downX + (event.getX(index) - event.getX());
                float dy = event.getRawY() - downY + (event.getY(index) - event.getY());
                if (!dragging && Math.hypot(dx, dy) > slop) {
                    dragging = true;
                    // Moving an open dock also dismisses its menu and releases held buttons.
                    if (sheet.getVisibility() == VISIBLE) outside.performClick();
                    wakeOrb();
                    orb.setPressed(false);
                }
                if (dragging) placeOrb(initialLeft + Math.round(dx), initialTop + Math.round(dy));
                if (event.getActionMasked() == MotionEvent.ACTION_MOVE) break;
                if (dragging) {
                    widthFraction = FlashLinkOrbLayout.fraction(orb.getLeft() - safe.left,
                            safe.width() - orb.getWidth(), widthFraction);
                    heightFraction = FlashLinkOrbLayout.fraction(orb.getTop() - safe.top,
                            safe.height() - orb.getHeight(), heightFraction);
                    preferences.edit().putFloat("width_fraction", widthFraction)
                            .putFloat("height_fraction", heightFraction).apply();
                } else {
                    orb.performClick();
                }
                // fall through to clear the gesture; a cancel restores the last saved position.
            case MotionEvent.ACTION_CANCEL:
                pointer = -1;
                dragging = false;
                orb.setPressed(false);
                requestLayout();
                scheduleFade();
                break;
            default:
                break;
        }
        return true;
    }

    private static int clamp(int value, int min, int max) {
        return Math.max(min, Math.min(value, max));
    }

    private int dp(int value) {
        return Math.round(getResources().getDisplayMetrics().density * value);
    }
}
