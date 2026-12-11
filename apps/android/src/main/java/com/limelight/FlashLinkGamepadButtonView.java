// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;

/**
 * Press-and-hold virtual gamepad pill button (LB, RB, LT, RT, Start, Back, L3, R3).
 */
final class FlashLinkGamepadButtonView extends View {
    enum Variant { TRIGGER, BUMPER, COMPACT }

    interface PressListener {
        void onPressedChanged(boolean pressed);
    }

    private final FlashLinkDesign.Palette palette;
    private final String label;
    private final Variant variant;
    private final PressListener pressListener;
    private final FlashLinkVirtualWheelView.EditTouchDelegate editDelegate;

    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint editPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF bounds = new RectF();

    private int activePointer = MotionEvent.INVALID_POINTER_ID;
    private boolean pressed;
    private boolean editing;
    private boolean selected;
    private boolean hapticEnabled = true;
    private float overlayOpacity = FlashLinkGamepadLayout.DEFAULT_OPACITY;

    FlashLinkGamepadButtonView(Context context, FlashLinkDesign.Palette palette,
                               String label, Variant variant, PressListener pressListener,
                               FlashLinkVirtualWheelView.EditTouchDelegate editDelegate) {
        super(context);
        this.palette = palette;
        this.label = label;
        this.variant = variant;
        this.pressListener = pressListener;
        this.editDelegate = editDelegate;

        setFocusable(false);
        setFocusableInTouchMode(false);
        setContentDescription(label + "，虚拟手柄按键");

        fillPaint.setStyle(Paint.Style.FILL);
        strokePaint.setStyle(Paint.Style.STROKE);
        textPaint.setTextAlign(Paint.Align.CENTER);
        textPaint.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        editPaint.setStyle(Paint.Style.STROKE);
        editPaint.setPathEffect(new DashPathEffect(new float[]{dp(4), dp(3)}, 0));
    }

    void setAppearance(float opacity, boolean haptic) {
        overlayOpacity = FlashLinkGamepadLayout.clampOpacity(opacity);
        hapticEnabled = haptic;
        invalidate();
    }

    void setEditState(boolean editing, boolean selected) {
        boolean changed = this.editing != editing || this.selected != selected;
        if (editing && !this.editing) cancelTouch();
        this.editing = editing;
        this.selected = selected;
        if (changed) invalidate();
    }

    void cancelTouch() {
        activePointer = MotionEvent.INVALID_POINTER_ID;
        setButtonPressed(false);
    }

    private void setButtonPressed(boolean next) {
        if (pressed == next) return;
        pressed = next;
        if (next && hapticEnabled) {
            performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        }
        if (pressListener != null) {
            pressListener.onPressedChanged(next);
        }
        invalidate();
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (editing) {
            return editDelegate != null && editDelegate.onEditTouch(this, event);
        }
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                activePointer = event.getPointerId(0);
                setButtonPressed(true);
                return true;
            case MotionEvent.ACTION_MOVE:
                return activePointer != MotionEvent.INVALID_POINTER_ID;
            case MotionEvent.ACTION_POINTER_UP:
            case MotionEvent.ACTION_UP: {
                if (activePointer == MotionEvent.INVALID_POINTER_ID) return false;
                if (event.getPointerId(event.getActionIndex()) == activePointer) {
                    cancelTouch();
                }
                return true;
            }
            case MotionEvent.ACTION_CANCEL:
                if (activePointer != MotionEvent.INVALID_POINTER_ID) {
                    cancelTouch();
                    return true;
                }
                return false;
            default:
                return activePointer != MotionEvent.INVALID_POINTER_ID;
        }
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float inset = dp(3);
        float w = getWidth();
        float h = getHeight();
        if (w <= inset * 2 || h <= inset * 2) return;

        float alpha = editing ? Math.max(overlayOpacity, 0.80f) : overlayOpacity;
        bounds.set(inset, inset, w - inset, h - inset);
        float radius = variant == Variant.COMPACT ? bounds.height() * 0.5f : dp(12);

        fillPaint.setColor(pressed
                ? FlashLinkDesign.alpha(FlashLinkDesign.mix(palette.accent, palette.surface, 0.25f), 0.88f * alpha)
                : FlashLinkDesign.alpha(palette.paper, (variant == Variant.TRIGGER ? 0.56f : 0.48f) * alpha));
        canvas.drawRoundRect(bounds, radius, radius, fillPaint);

        strokePaint.setStrokeWidth(dp(pressed ? 2f : 1.4f));
        strokePaint.setColor(pressed
                ? FlashLinkDesign.alpha(palette.accent, 0.96f * alpha)
                : FlashLinkDesign.alpha(palette.ink, 0.30f * alpha));
        canvas.drawRoundRect(bounds, radius, radius, strokePaint);

        if (variant == Variant.TRIGGER) {
            float barW = bounds.width() * 0.42f;
            float barY = bounds.top + dp(4.5f);
            strokePaint.setStrokeWidth(dp(2f));
            strokePaint.setStrokeCap(Paint.Cap.ROUND);
            strokePaint.setColor(pressed
                    ? FlashLinkDesign.alpha(palette.onAccent, 0.85f * alpha)
                    : FlashLinkDesign.alpha(palette.accent, 0.65f * alpha));
            canvas.drawLine(bounds.centerX() - barW * 0.5f, barY,
                    bounds.centerX() + barW * 0.5f, barY, strokePaint);
        }

        float textSize = variant == Variant.COMPACT
                ? Math.max(dp(10), bounds.height() * 0.38f)
                : Math.max(dp(12), bounds.height() * 0.36f);
        textPaint.setTextSize(textSize);
        textPaint.setColor(FlashLinkDesign.alpha(pressed ? palette.onAccent : palette.ink, 0.94f * alpha));
        Paint.FontMetrics fm = textPaint.getFontMetrics();
        float baseline = bounds.centerY() - (fm.ascent + fm.descent) * 0.5f
                + (variant == Variant.TRIGGER ? dp(2f) : 0f);
        canvas.drawText(label, bounds.centerX(), baseline, textPaint);

        if (editing) {
            bounds.inset(-dp(1.5f), -dp(1.5f));
            editPaint.setStrokeWidth(dp(selected ? 2f : 1.3f));
            editPaint.setColor(selected ? palette.accent : FlashLinkDesign.alpha(palette.ink, 0.55f));
            canvas.drawRoundRect(bounds, radius + dp(1.5f), radius + dp(1.5f), editPaint);
        }
    }

    @Override protected void onVisibilityChanged(View changedView, int visibility) {
        super.onVisibilityChanged(changedView, visibility);
        if (visibility != VISIBLE) cancelTouch();
    }

    @Override protected void onDetachedFromWindow() {
        cancelTouch();
        super.onDetachedFromWindow();
    }

    private float dp(float value) {
        return getResources().getDisplayMetrics().density * value;
    }
}
