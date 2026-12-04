// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.os.Build;
import android.text.TextUtils;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;

import com.limelight.FlashLinkVirtualKeyboardLayout.Action;
import com.limelight.FlashLinkVirtualKeyboardLayout.Key;
import com.limelight.FlashLinkVirtualKeyboardLayout.Style;
import com.limelight.FlashLinkVirtualKeyboardState.LatchState;

import java.util.List;

/**
 * Single-canvas multi-touch 75% mechanical keyboard grid.
 * Draws all 80 PC keys plus the top-right dock utility slot at exact 16.00U proportions.
 */
final class FlashLinkVirtualKeyboardView extends ViewGroup {
    // Android pointer IDs are non-negative. Keep accessibility activations separate from fingers.
    private static final int ACCESSIBILITY_POINTER = -1;
    private final FlashLinkDesign.Palette palette;
    private final FlashLinkVirtualKeyboardState state;
    private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint labelPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint subLabelPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint indicatorPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF keyRect = new RectF();
    private final float density;

    private final int primaryFill;
    private final int secondaryFill;
    private final int accentFill;
    private final int utilityFill;
    private final int pressedFill;
    private final int stickyFill;
    private final int keyStroke;
    private final int accentStroke;

    FlashLinkVirtualKeyboardView(Context context, FlashLinkDesign.Palette palette,
                                 FlashLinkVirtualKeyboardState state) {
        super(context);
        this.palette = palette;
        this.state = state;
        this.density = context.getResources().getDisplayMetrics().density;

        primaryFill = FlashLinkDesign.mix(palette.surface, palette.ink, 0.10f);
        secondaryFill = FlashLinkDesign.mix(palette.surface, palette.accent, 0.18f);
        accentFill = FlashLinkDesign.mix(palette.surface, palette.accent, 0.34f);
        utilityFill = FlashLinkDesign.mix(palette.surface, palette.ink, 0.05f);
        pressedFill = FlashLinkDesign.mix(palette.surface, palette.accent, 0.56f);
        stickyFill = FlashLinkDesign.mix(palette.surface, palette.accent, 0.42f);
        keyStroke = FlashLinkDesign.alpha(palette.ink, 0.16f);
        accentStroke = FlashLinkDesign.alpha(palette.accent, 0.48f);

        fillPaint.setStyle(Paint.Style.FILL);
        strokePaint.setStyle(Paint.Style.STROKE);

        labelPaint.setTextAlign(Paint.Align.CENTER);
        labelPaint.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));

        subLabelPaint.setTextAlign(Paint.Align.CENTER);
        subLabelPaint.setTypeface(Typeface.create("sans-serif", Typeface.NORMAL));

        indicatorPaint.setStyle(Paint.Style.FILL);

        setWillNotDraw(false);
        setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        for (Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            addView(new AccessibleKey(context, key));
        }
        refreshKeys();
    }

    // Each key has its own native accessibility node. Fingers still go through the shared
    // multi-touch state machine, including when a contact moves out of its original key.
    @Override public boolean onInterceptTouchEvent(MotionEvent event) { return true; }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        super.onMeasure(widthSpec, heightSpec);
        for (Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            int left = columnX(key.xU), right = columnX(key.xU + key.widthU);
            getChildAt(key.index).measure(MeasureSpec.makeMeasureSpec(right - left, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(rowY(key.row + 1) - rowY(key.row), MeasureSpec.EXACTLY));
        }
    }

    @Override protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
        for (Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            getChildAt(key.index).layout(columnX(key.xU), rowY(key.row), columnX(key.xU + key.widthU), rowY(key.row + 1));
        }
    }

    private int columnX(float units) {
        return Math.round(units * getMeasuredWidth() / FlashLinkVirtualKeyboardLayout.TOTAL_UNITS);
    }

    private int rowY(int row) {
        return Math.round((float) row * getMeasuredHeight() / FlashLinkVirtualKeyboardLayout.ROWS);
    }

    void refreshKeys() {
        boolean fn = state.isFnActive(), shift = state.isShiftActive();
        for (int i = 0; i < getChildCount(); i++) ((AccessibleKey) getChildAt(i)).refresh(fn, shift);
        invalidate();
    }

    private final class AccessibleKey extends View {
        private final Key key;

        AccessibleKey(Context context, Key key) {
            super(context);
            this.key = key;
            setWillNotDraw(true);
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_YES);
            setOnClickListener(v -> {
                state.pointerDown(ACCESSIBILITY_POINTER, key.index);
                state.pointerUp(ACCESSIBILITY_POINTER, key.index);
            });
            if (key.action == Action.FN || key.action == Action.MODIFIER) {
                setOnLongClickListener(v -> {
                    state.toggleModifierLock(key.index);
                    return true;
                });
            }
            // Keep physical keyboard input directed to the remote desktop.
            setFocusable(false);
        }

        void refresh(boolean fn, boolean shift) {
            boolean remapped = fn && key.hasFnAlternate();
            String label = key.label;
            if (remapped) label = key.fnLabel;
            else if (key.vk == FlashLinkVirtualKeyboardLayout.VK_LSHIFT) label = "左 Shift";
            else if (key.vk == FlashLinkVirtualKeyboardLayout.VK_RSHIFT) label = "右 Shift";
            else if (key.vk == FlashLinkVirtualKeyboardLayout.VK_LMENU) label = "左 Alt";
            else if (key.vk == FlashLinkVirtualKeyboardLayout.VK_RMENU) label = "右 Alt";
            else if (shift && key.shiftLabel != null) label = key.shiftLabel;
            LatchState latch = state.modifierLatch(key.index);
            if (latch == LatchState.STICKY) label += "，已选中一次";
            else if (latch == LatchState.LOCKED) label += "，已锁定";
            if (!TextUtils.equals(label, getContentDescription())) {
                setContentDescription(label);
            }
            setLongClickable(!remapped && (key.action == Action.MODIFIER || key.action == Action.FN));
        }

        @Override public CharSequence getAccessibilityClassName() { return Button.class.getName(); }

        @Override public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            if (isLongClickable()) {
                info.addAction(new AccessibilityNodeInfo.AccessibilityAction(AccessibilityNodeInfo.ACTION_LONG_CLICK,
                        state.modifierLatch(key.index) == LatchState.LOCKED ? "解除锁定" : "锁定"));
            }
        }
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        int width = getWidth();
        int height = getHeight();
        if (width <= 0 || height <= 0) return;

        float unitW = width / FlashLinkVirtualKeyboardLayout.TOTAL_UNITS;
        float rowH = height / (float) FlashLinkVirtualKeyboardLayout.ROWS;
        float gap = Math.max(1f, Math.min(2.2f * density, Math.min(unitW, rowH) * 0.06f));
        float cornerRadius = Math.max(3f * density, Math.min(7f * density, Math.min(unitW, rowH) * 0.22f));
        float baseStroke = Math.max(1f, 0.9f * density);
        float activeStroke = Math.max(1.5f, 1.5f * density);

        boolean shiftActive = state.isShiftActive();
        boolean fnActive = state.isFnActive();

        List<Key> keys = FlashLinkVirtualKeyboardLayout.KEYS;
        for (int i = 0; i < keys.size(); i++) {
            Key key = keys.get(i);
            float left = key.xU * unitW + gap;
            float top = key.row * rowH + gap;
            float right = (key.xU + key.widthU) * unitW - gap;
            float bottom = (key.row + 1) * rowH - gap;
            if (right <= left || bottom <= top) continue;
            keyRect.set(left, top, right, bottom);

            boolean pressed = state.isKeyPressed(i);
            LatchState latch = state.modifierLatch(i);
            boolean fnRemapped = fnActive && key.hasFnAlternate();

            int fill;
            int border;
            float borderWidth = baseStroke;
            int textColor = palette.ink;

            if (pressed) {
                fill = pressedFill;
                border = palette.accent;
                borderWidth = activeStroke;
            } else if (latch == LatchState.LOCKED) {
                fill = palette.accent;
                border = palette.accent;
                borderWidth = activeStroke;
                textColor = palette.onAccent;
            } else if (latch == LatchState.STICKY) {
                fill = stickyFill;
                border = palette.accent;
                borderWidth = activeStroke;
            } else {
                fill = baseFill(key.style);
                border = (key.style == Style.ACCENT || fnRemapped) ? accentStroke : keyStroke;
            }

            fillPaint.setColor(fill);
            canvas.drawRoundRect(keyRect, cornerRadius, cornerRadius, fillPaint);

            strokePaint.setColor(border);
            strokePaint.setStrokeWidth(borderWidth);
            canvas.drawRoundRect(keyRect, cornerRadius, cornerRadius, strokePaint);

            drawKeyLegend(canvas, key, keyRect, unitW, rowH, shiftActive, fnRemapped, textColor);

            // Indicator dot/bar for sticky/locked modifiers.
            if (latch == LatchState.LOCKED) {
                float barW = Math.min(keyRect.width() * 0.34f, 12f * density);
                float barH = Math.max(2f, 2f * density);
                float bx = keyRect.centerX() - barW * 0.5f;
                float by = keyRect.bottom - barH - 2.5f * density;
                indicatorPaint.setColor(palette.onAccent);
                canvas.drawRoundRect(bx, by, bx + barW, by + barH, barH, barH, indicatorPaint);
            } else if (latch == LatchState.STICKY) {
                float r = Math.max(2f, 2.2f * density);
                indicatorPaint.setColor(palette.accent);
                canvas.drawCircle(keyRect.right - r - 3.5f * density, keyRect.top + r + 3.5f * density, r, indicatorPaint);
            }

            // Subtle homing bar on F and J keys.
            if (key.vk == 'F' || key.vk == 'J') {
                float barW = Math.min(keyRect.width() * 0.28f, 8f * density);
                float barH = Math.max(1.2f, 1.4f * density);
                float bx = keyRect.centerX() - barW * 0.5f;
                float by = keyRect.bottom - barH - 2.8f * density;
                indicatorPaint.setColor(FlashLinkDesign.alpha(textColor, 0.55f));
                canvas.drawRoundRect(bx, by, bx + barW, by + barH, barH, barH, indicatorPaint);
            }
        }
    }

    private int baseFill(Style style) {
        switch (style) {
            case SECONDARY: return secondaryFill;
            case ACCENT: return accentFill;
            case UTILITY: return utilityFill;
            default: return primaryFill;
        }
    }

    private void drawKeyLegend(Canvas canvas, Key key, RectF rect, float unitW, float rowH,
                               boolean shiftActive, boolean fnRemapped, int defaultTextColor) {
        float minDim = Math.min(unitW, rowH);
        float maxTextWidth = Math.max(4f, rect.width() - 4f * density);

        if (fnRemapped && key.fnLabel != null) {
            String text = key.fnLabel;
            float size = fitTextSize(labelPaint, text, minDim * 0.34f, maxTextWidth, 7.5f * density);
            labelPaint.setTextSize(size);
            labelPaint.setColor(defaultTextColor == palette.onAccent ? palette.onAccent : palette.accent);
            drawCenteredText(canvas, labelPaint, text, rect.centerX(), rect.centerY());
            return;
        }

        if (key.shiftLabel != null) {
            float primarySize = fitTextSize(labelPaint, key.label, minDim * 0.34f, maxTextWidth, 7.5f * density);
            float secondarySize = fitTextSize(subLabelPaint, key.shiftLabel, minDim * 0.27f, maxTextWidth, 6.5f * density);

            subLabelPaint.setTextSize(secondarySize);
            subLabelPaint.setColor(shiftActive ? defaultTextColor : palette.muted);
            drawCenteredText(canvas, subLabelPaint, key.shiftLabel, rect.centerX(), rect.top + rect.height() * 0.31f);

            labelPaint.setTextSize(primarySize);
            labelPaint.setColor(shiftActive ? palette.muted : defaultTextColor);
            drawCenteredText(canvas, labelPaint, key.label, rect.centerX(), rect.top + rect.height() * 0.72f);
            return;
        }

        String text = displayLabel(key, rect.width());
        float preferredScale = key.label.length() == 1 ? 0.42f : (key.widthU > 1.2f ? 0.34f : 0.31f);
        float size = fitTextSize(labelPaint, text, minDim * preferredScale, maxTextWidth, 7.0f * density);
        labelPaint.setTextSize(size);
        labelPaint.setColor(key.action == Action.DOCK ? palette.accentText : defaultTextColor);
        drawCenteredText(canvas, labelPaint, text, rect.centerX(), rect.centerY());
    }

    private String displayLabel(Key key, float keyWidthPx) {
        if (key.vk == FlashLinkVirtualKeyboardLayout.VK_BACK && keyWidthPx < 48f * density) {
            return "⌫";
        }
        if (key.vk == FlashLinkVirtualKeyboardLayout.VK_SPACE) {
            return "Space";
        }
        return key.label;
    }

    private float fitTextSize(Paint paint, String text, float desiredPx, float maxWidthPx, float minPx) {
        float size = Math.max(minPx, Math.min(desiredPx, 16f * density));
        paint.setTextSize(size);
        float measured = paint.measureText(text);
        if (measured > maxWidthPx && measured > 0f) {
            size = Math.max(minPx, size * (maxWidthPx / measured));
        }
        return size;
    }

    private static void drawCenteredText(Canvas canvas, Paint paint, String text, float cx, float cy) {
        Paint.FontMetrics fm = paint.getFontMetrics();
        float baseline = cy - (fm.ascent + fm.descent) * 0.5f;
        canvas.drawText(text, cx, baseline, paint);
    }

    @Override public boolean onTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();
        int width = getWidth();
        int height = getHeight();
        switch (action) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN: {
                int index = event.getActionIndex();
                int pointerId = event.getPointerId(index);
                int keyIndex = FlashLinkVirtualKeyboardLayout.hitTest(event.getX(index), event.getY(index), width, height);
                if (keyIndex >= 0) {
                    performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    state.pointerDown(pointerId, keyIndex);
                }
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP: {
                int index = event.getActionIndex();
                int pointerId = event.getPointerId(index);
                boolean canceled = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                        && (event.getFlags() & MotionEvent.FLAG_CANCELED) != 0;
                if (canceled) {
                    state.pointerCancel(pointerId);
                } else {
                    int keyIndex = FlashLinkVirtualKeyboardLayout.hitTest(event.getX(index), event.getY(index), width, height);
                    state.pointerUp(pointerId, keyIndex);
                }
                return true;
            }
            case MotionEvent.ACTION_CANCEL: {
                for (int i = 0; i < event.getPointerCount(); i++) {
                    state.pointerCancel(event.getPointerId(i));
                }
                return true;
            }
            case MotionEvent.ACTION_MOVE:
                return true;
            default:
                return super.onTouchEvent(event);
        }
    }
}
