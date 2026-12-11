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
 * Circular virtual directional wheel / analog stick rendered in FlashLink's over-video palette.
 *
 * Tracks a single pointer independently so thumb movement remains smooth even outside the view
 * bounds while other fingers interact with shortcut buttons or the stream surface underneath.
 */
final class FlashLinkVirtualWheelView extends View {
    interface EditTouchDelegate {
        boolean onEditTouch(View view, MotionEvent event);
    }

    private final FlashLinkDesign.Palette palette;
    private final FlashLinkVirtualWheelLogic logic;
    private final boolean rightStickVariant;
    private final EditTouchDelegate editDelegate;

    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint arcPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint editPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF arcBounds = new RectF();

    private int activePointer = MotionEvent.INVALID_POINTER_ID;
    private boolean editing;
    private boolean selected;
    private boolean hapticEnabled = true;
    private float overlayOpacity = FlashLinkGamepadLayout.DEFAULT_OPACITY;
    private int lastHapticMask;

    FlashLinkVirtualWheelView(Context context, FlashLinkDesign.Palette palette,
                              FlashLinkVirtualWheelLogic logic, boolean rightStickVariant,
                              EditTouchDelegate editDelegate) {
        super(context);
        this.palette = palette;
        this.logic = logic;
        this.rightStickVariant = rightStickVariant;
        this.editDelegate = editDelegate;

        setFocusable(false);
        setFocusableInTouchMode(false);
        setContentDescription(rightStickVariant ? "虚拟右摇杆" : "虚拟方向轮盘");

        fillPaint.setStyle(Paint.Style.FILL);
        strokePaint.setStyle(Paint.Style.STROKE);
        arcPaint.setStyle(Paint.Style.STROKE);
        arcPaint.setStrokeCap(Paint.Cap.ROUND);
        textPaint.setTextAlign(Paint.Align.CENTER);
        textPaint.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        editPaint.setStyle(Paint.Style.STROKE);
        editPaint.setPathEffect(new DashPathEffect(new float[]{dp(5), dp(4)}, 0));
    }

    void setOverlayOpacity(float opacity) {
        overlayOpacity = FlashLinkGamepadLayout.clampOpacity(opacity);
        invalidate();
    }

    void setHapticEnabled(boolean enabled) {
        hapticEnabled = enabled;
    }

    void setEditState(boolean editing, boolean selected) {
        boolean changed = this.editing != editing || this.selected != selected;
        if (editing && !this.editing) {
            cancelTouch();
        }
        this.editing = editing;
        this.selected = selected;
        if (changed) invalidate();
    }

    void cancelTouch() {
        activePointer = MotionEvent.INVALID_POINTER_ID;
        lastHapticMask = 0;
        logic.release();
        invalidate();
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (editing) {
            return editDelegate != null && editDelegate.onEditTouch(this, event);
        }
        int action = event.getActionMasked();
        switch (action) {
            case MotionEvent.ACTION_DOWN: {
                if (!isInsideCaptureCircle(event.getX(), event.getY())) {
                    return false;
                }
                activePointer = event.getPointerId(0);
                lastHapticMask = 0;
                updateFromPoint(event.getX(), event.getY());
                return true;
            }
            case MotionEvent.ACTION_MOVE: {
                if (activePointer == MotionEvent.INVALID_POINTER_ID) return false;
                int index = event.findPointerIndex(activePointer);
                if (index >= 0) {
                    updateFromPoint(event.getX(index), event.getY(index));
                }
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP:
            case MotionEvent.ACTION_UP: {
                if (activePointer == MotionEvent.INVALID_POINTER_ID) return false;
                int index = event.getActionIndex();
                if (event.getPointerId(index) == activePointer) {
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

    private boolean isInsideCaptureCircle(float x, float y) {
        float cx = getWidth() * 0.5f;
        float cy = getHeight() * 0.5f;
        float r = outerRadius();
        // Slight generous touch halo prevents thumb misses along the wheel rim.
        return Math.hypot(x - cx, y - cy) <= r * 1.18f;
    }

    private void updateFromPoint(float x, float y) {
        float cx = getWidth() * 0.5f;
        float cy = getHeight() * 0.5f;
        float travel = travelRadius();
        if (travel <= 1f) return;
        float normX = (x - cx) / travel;
        float normY = (y - cy) / travel;
        int prevMask = logic.directionMask();
        logic.update(normX, normY);
        int nextMask = logic.directionMask();
        if (hapticEnabled && prevMask == 0 && nextMask != 0 && lastHapticMask == 0) {
            performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
            lastHapticMask = nextMask;
        } else if (nextMask == 0) {
            lastHapticMask = 0;
        }
        invalidate();
    }

    private float outerRadius() {
        return Math.min(getWidth(), getHeight()) * 0.5f - dp(4);
    }

    private float thumbRadius() {
        return Math.max(dp(14), outerRadius() * 0.36f);
    }

    private float travelRadius() {
        return Math.max(1f, outerRadius() - thumbRadius() * 0.72f);
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        float cx = getWidth() * 0.5f;
        float cy = getHeight() * 0.5f;
        float outerR = outerRadius();
        if (outerR <= 4f) return;

        float alpha = editing ? Math.max(overlayOpacity, 0.80f) : overlayOpacity;
        boolean active = logic.engaged();
        int mask = logic.directionMask();

        // Outer translucent disc.
        fillPaint.setColor(FlashLinkDesign.alpha(palette.paper, (active ? 0.56f : 0.42f) * alpha));
        canvas.drawCircle(cx, cy, outerR, fillPaint);

        // Outer ring border.
        strokePaint.setStrokeWidth(dp(active ? 2f : 1.5f));
        strokePaint.setColor(active
                ? FlashLinkDesign.alpha(palette.accent, 0.85f * alpha)
                : FlashLinkDesign.alpha(palette.ink, 0.28f * alpha));
        canvas.drawCircle(cx, cy, outerR, strokePaint);

        // Subtle deadzone guide ring.
        strokePaint.setStrokeWidth(dp(1f));
        strokePaint.setColor(FlashLinkDesign.alpha(palette.ink, 0.14f * alpha));
        canvas.drawCircle(cx, cy, outerR * 0.26f, strokePaint);

        // Directional highlight arc when engaged beyond deadzone.
        if (active && mask != FlashLinkVirtualWheelLogic.DIR_NONE) {
            float arcR = outerR - dp(2.5f);
            arcBounds.set(cx - arcR, cy - arcR, cx + arcR, cy + arcR);
            arcPaint.setStrokeWidth(dp(3.5f));
            arcPaint.setColor(FlashLinkDesign.alpha(palette.accent, 0.92f * alpha));
            float centerDeg = (float) Math.toDegrees(Math.atan2(logic.knobY(), logic.knobX()));
            canvas.drawArc(arcBounds, centerDeg - 28f, 56f, false, arcPaint);
        }

        // Mode labels or analog crosshair ticks.
        FlashLinkVirtualWheelLogic.MappingMode mode = logic.mode();
        if (!rightStickVariant && !mode.isAnalog()) {
            drawDigitalLabels(canvas, cx, cy, outerR, alpha, mask,
                    mode == FlashLinkVirtualWheelLogic.MappingMode.ARROWS);
        } else {
            drawAnalogGuides(canvas, cx, cy, outerR, alpha);
        }

        // Thumb knob position.
        float travel = travelRadius();
        float knobCenterX = cx + logic.knobX() * travel;
        float knobCenterY = cy + logic.knobY() * travel;
        float knobR = thumbRadius();

        // Radial guide vector when displaced in analog mode.
        if (active && (rightStickVariant || mode.isAnalog())) {
            strokePaint.setStrokeWidth(dp(2f));
            strokePaint.setColor(FlashLinkDesign.alpha(palette.accent, 0.45f * alpha));
            canvas.drawLine(cx, cy, knobCenterX, knobCenterY, strokePaint);
        }

        // Knob fill + outline.
        fillPaint.setColor(active
                ? FlashLinkDesign.alpha(FlashLinkDesign.mix(palette.accent, palette.surface, 0.28f), 0.88f * alpha)
                : FlashLinkDesign.alpha(palette.surface, 0.78f * alpha));
        canvas.drawCircle(knobCenterX, knobCenterY, knobR, fillPaint);

        strokePaint.setStrokeWidth(dp(active ? 2f : 1.5f));
        strokePaint.setColor(active
                ? FlashLinkDesign.alpha(palette.accent, 0.96f * alpha)
                : FlashLinkDesign.alpha(palette.ink, 0.36f * alpha));
        canvas.drawCircle(knobCenterX, knobCenterY, knobR, strokePaint);

        // Center tag on thumb knob for analog sticks.
        if (rightStickVariant || mode.isAnalog()) {
            textPaint.setTextSize(Math.max(dp(10), knobR * 0.56f));
            textPaint.setColor(FlashLinkDesign.alpha(active ? palette.onAccent : palette.muted, 0.90f * alpha));
            Paint.FontMetrics fm = textPaint.getFontMetrics();
            float baseline = knobCenterY - (fm.ascent + fm.descent) * 0.5f;
            canvas.drawText(rightStickVariant ? "R" : "L", knobCenterX, baseline, textPaint);
        }

        // Edit selection border.
        if (editing) {
            editPaint.setStrokeWidth(dp(selected ? 2.2f : 1.4f));
            editPaint.setColor(selected ? palette.accent : FlashLinkDesign.alpha(palette.ink, 0.55f));
            canvas.drawCircle(cx, cy, outerR + dp(2), editPaint);
        }
    }

    private void drawDigitalLabels(Canvas canvas, float cx, float cy, float outerR,
                                   float alpha, int mask, boolean arrows) {
        String up = arrows ? "↑" : "W";
        String down = arrows ? "↓" : "S";
        String left = arrows ? "←" : "A";
        String right = arrows ? "→" : "D";
        float labelR = outerR * 0.74f;
        textPaint.setTextSize(Math.max(dp(11), outerR * 0.20f));
        Paint.FontMetrics fm = textPaint.getFontMetrics();
        float dy = -(fm.ascent + fm.descent) * 0.5f;

        drawGlyph(canvas, up, cx, cy - labelR + dy, (mask & FlashLinkVirtualWheelLogic.DIR_UP) != 0, alpha);
        drawGlyph(canvas, down, cx, cy + labelR + dy, (mask & FlashLinkVirtualWheelLogic.DIR_DOWN) != 0, alpha);
        drawGlyph(canvas, left, cx - labelR, cy + dy, (mask & FlashLinkVirtualWheelLogic.DIR_LEFT) != 0, alpha);
        drawGlyph(canvas, right, cx + labelR, cy + dy, (mask & FlashLinkVirtualWheelLogic.DIR_RIGHT) != 0, alpha);
    }

    private void drawGlyph(Canvas canvas, String text, float x, float y, boolean lit, float alpha) {
        textPaint.setColor(lit
                ? FlashLinkDesign.alpha(palette.accent, 0.98f * alpha)
                : FlashLinkDesign.alpha(palette.ink, 0.52f * alpha));
        canvas.drawText(text, x, y, textPaint);
    }

    private void drawAnalogGuides(Canvas canvas, float cx, float cy, float outerR, float alpha) {
        strokePaint.setStrokeWidth(dp(1.4f));
        strokePaint.setColor(FlashLinkDesign.alpha(palette.ink, 0.22f * alpha));
        float inner = outerR * 0.72f;
        float outer = outerR * 0.86f;
        canvas.drawLine(cx, cy - outer, cx, cy - inner, strokePaint);
        canvas.drawLine(cx, cy + inner, cx, cy + outer, strokePaint);
        canvas.drawLine(cx - outer, cy, cx - inner, cy, strokePaint);
        canvas.drawLine(cx + inner, cy, cx + outer, cy, strokePaint);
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
