// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.DashPathEffect;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.util.SparseIntArray;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;

/**
 * Xbox-layout ABXY face button diamond supporting multi-finger chords and smooth thumb rolling.
 *
 * Only hits inside the four circular buttons are consumed on ACTION_DOWN; touches in empty
 * corners fall through to the underlying stream surface.
 */
final class FlashLinkFaceButtonsView extends View {
    interface FlagsListener {
        void onFlagsChanged(int buttonFlags);
    }

    private final FlashLinkDesign.Palette palette;
    private final FlagsListener listener;
    private final FlashLinkVirtualWheelView.EditTouchDelegate editDelegate;

    private final SparseIntArray pointerFlags = new SparseIntArray();
    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint textPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint editPaint = new Paint(Paint.ANTI_ALIAS_FLAG);

    private int combinedFlags;
    private boolean editing;
    private boolean selected;
    private boolean hapticEnabled = true;
    private float overlayOpacity = FlashLinkGamepadLayout.DEFAULT_OPACITY;

    FlashLinkFaceButtonsView(Context context, FlashLinkDesign.Palette palette,
                             FlagsListener listener,
                             FlashLinkVirtualWheelView.EditTouchDelegate editDelegate) {
        super(context);
        this.palette = palette;
        this.listener = listener;
        this.editDelegate = editDelegate;

        setFocusable(false);
        setFocusableInTouchMode(false);
        setContentDescription("虚拟手柄 ABXY 按键");

        fillPaint.setStyle(Paint.Style.FILL);
        strokePaint.setStyle(Paint.Style.STROKE);
        textPaint.setTextAlign(Paint.Align.CENTER);
        textPaint.setTypeface(Typeface.create("sans-serif-medium", Typeface.BOLD));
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
        if (pointerFlags.size() == 0 && combinedFlags == 0) return;
        pointerFlags.clear();
        applyCombinedFlags(0);
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        if (editing) {
            return editDelegate != null && editDelegate.onEditTouch(this, event);
        }
        int action = event.getActionMasked();
        switch (action) {
            case MotionEvent.ACTION_DOWN: {
                int flag = FlashLinkGamepadControlsGeometry.hitTestFaceButton(
                        event.getX(), event.getY(), getWidth(), getHeight(), 1.15f);
                if (flag == 0) return false;
                pointerFlags.put(event.getPointerId(0), flag);
                recomputeFlags();
                return true;
            }
            case MotionEvent.ACTION_POINTER_DOWN: {
                int index = event.getActionIndex();
                int flag = FlashLinkGamepadControlsGeometry.hitTestFaceButton(
                        event.getX(index), event.getY(index), getWidth(), getHeight(), 1.15f);
                if (flag != 0) {
                    pointerFlags.put(event.getPointerId(index), flag);
                    recomputeFlags();
                }
                return true;
            }
            case MotionEvent.ACTION_MOVE: {
                if (pointerFlags.size() == 0) return false;
                for (int i = 0; i < event.getPointerCount(); i++) {
                    int pid = event.getPointerId(i);
                    if (pointerFlags.indexOfKey(pid) < 0) continue;
                    int flag = FlashLinkGamepadControlsGeometry.hitTestFaceButton(
                            event.getX(i), event.getY(i), getWidth(), getHeight(), 1.25f);
                    pointerFlags.put(pid, flag);
                }
                recomputeFlags();
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP: {
                int pid = event.getPointerId(event.getActionIndex());
                pointerFlags.delete(pid);
                recomputeFlags();
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL:
                cancelTouch();
                return true;
            default:
                return pointerFlags.size() > 0;
        }
    }

    private void recomputeFlags() {
        int mask = 0;
        for (int i = 0; i < pointerFlags.size(); i++) {
            mask |= pointerFlags.valueAt(i);
        }
        applyCombinedFlags(mask);
    }

    private void applyCombinedFlags(int next) {
        int newlyPressed = next & ~combinedFlags;
        if (next == combinedFlags) return;
        combinedFlags = next;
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
        float r = FlashLinkGamepadControlsGeometry.faceButtonRadius(w, h);
        if (r <= 4f) return;

        float alpha = editing ? Math.max(overlayOpacity, 0.80f) : overlayOpacity;
        textPaint.setTextSize(Math.max(dp(12), r * 0.78f));
        Paint.FontMetrics fm = textPaint.getFontMetrics();
        float dy = -(fm.ascent + fm.descent) * 0.5f;

        for (int i = 0; i < FlashLinkGamepadControlsGeometry.FACE_FLAGS.length; i++) {
            int flag = FlashLinkGamepadControlsGeometry.FACE_FLAGS[i];
            boolean lit = (combinedFlags & flag) != 0;
            float cx = FlashLinkGamepadControlsGeometry.faceButtonCenterX(i, w, h);
            float cy = FlashLinkGamepadControlsGeometry.faceButtonCenterY(i, w, h);

            fillPaint.setColor(lit
                    ? FlashLinkDesign.alpha(FlashLinkDesign.mix(palette.accent, palette.surface, 0.22f), 0.90f * alpha)
                    : FlashLinkDesign.alpha(palette.paper, 0.52f * alpha));
            canvas.drawCircle(cx, cy, r, fillPaint);

            strokePaint.setStrokeWidth(dp(lit ? 2.2f : 1.5f));
            strokePaint.setColor(lit
                    ? FlashLinkDesign.alpha(palette.accent, 0.98f * alpha)
                    : FlashLinkDesign.alpha(palette.ink, 0.34f * alpha));
            canvas.drawCircle(cx, cy, r, strokePaint);

            textPaint.setColor(FlashLinkDesign.alpha(lit ? palette.onAccent : palette.ink, 0.95f * alpha));
            canvas.drawText(FlashLinkGamepadControlsGeometry.FACE_LABELS[i], cx, cy + dy, textPaint);
        }

        if (editing) {
            float outer = Math.min(w, h) * 0.5f - dp(2);
            editPaint.setStrokeWidth(dp(selected ? 2.2f : 1.4f));
            editPaint.setColor(selected ? palette.accent : FlashLinkDesign.alpha(palette.ink, 0.55f));
            canvas.drawCircle(w * 0.5f, h * 0.5f, outer, editPaint);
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
