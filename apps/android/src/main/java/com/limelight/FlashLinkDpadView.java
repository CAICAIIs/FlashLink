// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.graphics.RectF;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;

/**
 * 8-way virtual D-Pad cross supporting smooth directional sliding and diagonal inputs.
 */
final class FlashLinkDpadView extends View {
    interface FlagsListener {
        void onFlagsChanged(int dpadFlags);
    }

    private final FlashLinkDesign.Palette palette;
    private final FlagsListener listener;
    private final FlashLinkVirtualWheelView.EditTouchDelegate editDelegate;

    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint editPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF arm = new RectF();

    private int activePointer = MotionEvent.INVALID_POINTER_ID;
    private int currentFlags;
    private boolean editing;
    private boolean selected;
    private boolean hapticEnabled = true;
    private float overlayOpacity = FlashLinkGamepadLayout.DEFAULT_OPACITY;

    FlashLinkDpadView(Context context, FlashLinkDesign.Palette palette,
                      FlagsListener listener,
                      FlashLinkVirtualWheelView.EditTouchDelegate editDelegate) {
        super(context);
        this.palette = palette;
        this.listener = listener;
        this.editDelegate = editDelegate;

        setFocusable(false);
        setFocusableInTouchMode(false);
        setContentDescription("虚拟手柄十字方向键");

        fillPaint.setStyle(Paint.Style.FILL);
        strokePaint.setStyle(Paint.Style.STROKE);
        textPaint.setTextAlign(Paint.Align.CENTER);
        editPaint.setStyle(Paint.Style.STROKE);
        editPaint.setPathEffect(new DashPathEffect(new float[]{dp(5), dp(4)}, 0));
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
        applyFlags(0);
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (editing) {
            return editDelegate != null && editDelegate.onEditTouch(this, event);
        }
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN: {
                float cx = getWidth() * 0.5f;
                float cy = getHeight() * 0.5f;
                float r = Math.min(getWidth(), getHeight()) * 0.5f;
                if (Math.hypot(event.getX() - cx, event.getY() - cy) > r * 1.04f) {
                    return false;
                }
                activePointer = event.getPointerId(0);
                applyFlags(FlashLinkGamepadControlsGeometry.hitTestDpad(
                        event.getX(), event.getY(), getWidth(), getHeight()));
                return true;
            }
            case MotionEvent.ACTION_MOVE: {
                if (activePointer == MotionEvent.INVALID_POINTER_ID) return false;
                int index = event.findPointerIndex(activePointer);
                if (index >= 0) {
                    applyFlags(FlashLinkGamepadControlsGeometry.hitTestDpad(
                            event.getX(index), event.getY(index), getWidth(), getHeight()));
                }
                return true;
            }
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

    private void applyFlags(int next) {
        if (next == currentFlags) return;
        int newlyPressed = next & ~currentFlags;
        currentFlags = next;
        if (newlyPressed != 0 && hapticEnabled) {
            performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
        }
        if (listener != null) {
            listener.onFlagsChanged(next);
        }
        invalidate();
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float w = getWidth();
        float h = getHeight();
        float span = Math.min(w, h) - dp(8);
        if (span <= 8f) return;

        float cx = w * 0.5f;
        float cy = h * 0.5f;
        float armW = span * 0.32f;
        float armLen = span * 0.48f;
        float corner = dp(8);
        float alpha = editing ? Math.max(overlayOpacity, 0.80f) : overlayOpacity;

        // Subtle backing circle.
        fillPaint.setColor(FlashLinkDesign.alpha(palette.paper, 0.28f * alpha));
        canvas.drawCircle(cx, cy, span * 0.48f, fillPaint);

        // Draw four directional arms.
        drawArm(canvas, cx - armW * 0.5f, cy - armLen, cx + armW * 0.5f, cy - armW * 0.35f,
                corner, "▲", (currentFlags & FlashLinkGamepadState.UP_FLAG) != 0, alpha);
        drawArm(canvas, cx - armW * 0.5f, cy + armW * 0.35f, cx + armW * 0.5f, cy + armLen,
                corner, "▼", (currentFlags & FlashLinkGamepadState.DOWN_FLAG) != 0, alpha);
        drawArm(canvas, cx - armLen, cy - armW * 0.5f, cx - armW * 0.35f, cy + armW * 0.5f,
                corner, "◀", (currentFlags & FlashLinkGamepadState.LEFT_FLAG) != 0, alpha);
        drawArm(canvas, cx + armW * 0.35f, cy - armW * 0.5f, cx + armLen, cy + armW * 0.5f,
                corner, "▶", (currentFlags & FlashLinkGamepadState.RIGHT_FLAG) != 0, alpha);

        // Center pivot dot.
        fillPaint.setColor(FlashLinkDesign.alpha(palette.surface, 0.65f * alpha));
        canvas.drawCircle(cx, cy, armW * 0.24f, fillPaint);

        if (editing) {
            editPaint.setStrokeWidth(dp(selected ? 2.2f : 1.4f));
            editPaint.setColor(selected ? palette.accent : FlashLinkDesign.alpha(palette.ink, 0.55f));
            canvas.drawCircle(cx, cy, span * 0.50f, editPaint);
        }
    }

    private void drawArm(Canvas canvas, float l, float t, float r, float b,
                         float radius, String symbol, boolean lit, float alpha) {
        arm.set(l, t, r, b);
        fillPaint.setColor(lit
                ? FlashLinkDesign.alpha(FlashLinkDesign.mix(palette.accent, palette.surface, 0.24f), 0.90f * alpha)
                : FlashLinkDesign.alpha(palette.paper, 0.54f * alpha));
        canvas.drawRoundRect(arm, radius, radius, fillPaint);

        strokePaint.setStrokeWidth(dp(lit ? 2f : 1.4f));
        strokePaint.setColor(lit
                ? FlashLinkDesign.alpha(palette.accent, 0.96f * alpha)
                : FlashLinkDesign.alpha(palette.ink, 0.30f * alpha));
        canvas.drawRoundRect(arm, radius, radius, strokePaint);

        textPaint.setTextSize(Math.max(dp(9), Math.min(arm.width(), arm.height()) * 0.36f));
        textPaint.setColor(FlashLinkDesign.alpha(lit ? palette.onAccent : palette.ink, 0.84f * alpha));
        Paint.FontMetrics fm = textPaint.getFontMetrics();
        float baseline = arm.centerY() - (fm.ascent + fm.descent) * 0.5f;
        canvas.drawText(symbol, arm.centerX(), baseline, textPaint);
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
