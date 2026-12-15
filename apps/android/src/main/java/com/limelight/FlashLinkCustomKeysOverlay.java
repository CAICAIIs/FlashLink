// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Rect;
import android.graphics.Region;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Build;
import android.view.DisplayCutout;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowInsets;
import android.widget.FrameLayout;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

/**
 * Translucent shortcut buttons pinned to the stream view.
 *
 * During play only the buttons take touches. A press lasts until the finger lifts or is
 * cancelled, including when it slides off the key. Only the explicit layout editor permits
 * dragging. Positions are stored as fractions of the safe area for the next connection.
 */
final class FlashLinkCustomKeysOverlay extends FrameLayout {
    private static final int BUTTON_HEIGHT_DP = 44;
    private static final int BUTTON_MIN_WIDTH_DP = 52;

    private final FlashLinkDesign.Palette palette;
    private final FlashLinkCustomKeysStore store;
    private final FlashLinkCustomKeys.Presses keys;
    private final Rect safe = new Rect();
    private final int[] location = new int[2];
    private final int[] rootLocation = new int[2];
    private final int slop;
    private final List<ShortcutButton> buttons = new ArrayList<>();
    private final TextView doneChip;

    private boolean layerVisible = true;
    private boolean editing;

    FlashLinkCustomKeysOverlay(Context context, FlashLinkCustomKeysStore store,
                               FlashLinkCustomKeys.Presses keys) {
        super(context);
        this.store = store;
        this.keys = keys;
        palette = FlashLinkDesign.overVideo(context);
        slop = ViewConfiguration.get(context).getScaledTouchSlop();
        setClickable(false);
        setFocusable(false);
        setMotionEventSplittingEnabled(true);

        doneChip = new TextView(context);
        doneChip.setText("拖动按键调整位置　✓ 完成");
        doneChip.setTextSize(13);
        doneChip.setTextColor(palette.accentText);
        doneChip.setGravity(Gravity.CENTER);
        doneChip.setSingleLine(true);
        doneChip.setPadding(dp(16), 0, dp(16), 0);
        doneChip.setBackground(FlashLinkDesign.pressable(
                FlashLinkDesign.alpha(palette.paper, 0.92f), palette.accent,
                FlashLinkDesign.RADIUS_MD, FlashLinkDesign.alpha(palette.accent, 0.24f), context));
        doneChip.setContentDescription("完成调整位置");
        doneChip.setOnClickListener(v -> setEditing(false));
        doneChip.setVisibility(GONE);

        store.addListener(this::rebuild);
        rebuild();
    }

    boolean editing() {
        return editing;
    }

    void releaseAll() {
        for (ShortcutButton button : buttons) button.cancelGesture();
    }

    void setEditing(boolean editing) {
        if (this.editing == editing) return;
        releaseAll();
        this.editing = editing;
        // Keep stray touches away from the remote desktop during layout changes.
        setClickable(editing);
        applyMode();
    }

    /** Leaves edit mode; true when it was active. */
    boolean exitEditing() {
        if (!editing) return false;
        setEditing(false);
        return true;
    }

    void setLayerVisible(boolean visible) {
        layerVisible = visible;
        if (!visible) {
            releaseAll();
            setEditing(false);
        }
        applyMode();
    }

    private void rebuild() {
        releaseAll();
        for (TextView button : buttons) {
            removeView(button);
        }
        buttons.clear();
        removeView(doneChip);
        for (FlashLinkCustomKeys.Entry entry : store.entries()) {
            if (!entry.pinned) continue;
            ShortcutButton button = createButton(entry);
            buttons.add(button);
            addView(button, new LayoutParams(LayoutParams.WRAP_CONTENT, dp(BUTTON_HEIGHT_DP),
                    Gravity.TOP | Gravity.LEFT));
        }
        addView(doneChip, new LayoutParams(LayoutParams.WRAP_CONTENT, dp(44),
                Gravity.TOP | Gravity.CENTER_HORIZONTAL));
        applyMode();
    }

    private ShortcutButton createButton(FlashLinkCustomKeys.Entry entry) {
        ShortcutButton button = new ShortcutButton(getContext(), entry);
        button.setText(entry.label);
        button.setTextSize(13);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setGravity(Gravity.CENTER);
        button.setSingleLine(true);
        button.setMinWidth(dp(BUTTON_MIN_WIDTH_DP));
        button.setPadding(dp(12), 0, dp(12), 0);
        // Accessibility clicks have no touch DOWN/UP pair. Touch gestures are handled below.
        button.setOnClickListener(v -> {
            if (editing) return;
            v.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
            keys.tap(entry.vk, entry.modifiers);
        });
        return button;
    }

    private Drawable buttonBackground() {
        StateListDrawable states = new StateListDrawable();
        states.addState(new int[]{android.R.attr.state_pressed},
                FlashLinkDesign.shape(palette.accent, FlashLinkDesign.RADIUS_MD, getContext()));
        states.addState(new int[0], FlashLinkDesign.outlined(
                FlashLinkDesign.alpha(palette.paper, editing ? 0.88f : 0.52f),
                editing ? palette.accent : FlashLinkDesign.alpha(palette.ink, 0.22f),
                FlashLinkDesign.RADIUS_MD, getContext()));
        return states;
    }

    private void applyMode() {
        boolean visible = layerVisible && (editing || store.shown()) && !buttons.isEmpty();
        setVisibility(visible ? VISIBLE : GONE);
        doneChip.setVisibility(visible && editing ? VISIBLE : GONE);
        int color = editing ? palette.ink : FlashLinkDesign.alpha(palette.ink, 0.92f);
        ColorStateList colors = new ColorStateList(
                new int[][]{{android.R.attr.state_pressed}, {}}, new int[]{palette.onAccent, color});
        for (ShortcutButton button : buttons) {
            button.setContentDescription(button.entry.label + (editing ? "，拖动调整位置" : "，自定义快捷键"));
            button.setBackground(buttonBackground());
            button.setTextColor(colors);
        }
        requestLayout();
    }

    private final class ShortcutButton extends TextView {
        final FlashLinkCustomKeys.Entry entry;
        private int pointer = MotionEvent.INVALID_POINTER_ID;
        private float grabX, grabY;
        private int initialLeft, initialTop;
        private boolean dragging;
        private FlashLinkCustomKeys.Presses.Press press;

        ShortcutButton(Context context, FlashLinkCustomKeys.Entry entry) {
            super(context);
            this.entry = entry;
        }

        @Override public boolean onTouchEvent(MotionEvent event) {
            switch (event.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                    cancelGesture();
                    pointer = event.getPointerId(0);
                    if (editing) {
                        grabX = event.getX();
                        grabY = event.getY();
                        initialLeft = getLeft();
                        initialTop = getTop();
                    } else {
                        press = keys.press(entry.vk, entry.modifiers);
                        performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
                    }
                    setPressed(true);
                    break;
                case MotionEvent.ACTION_MOVE: {
                    int index = event.findPointerIndex(pointer);
                    if (index < 0) cancelGesture();
                    else if (editing) updateDrag(event.getX(index), event.getY(index));
                    break;
                }
                case MotionEvent.ACTION_POINTER_UP:
                case MotionEvent.ACTION_UP: {
                    int index = event.getActionIndex();
                    if (event.getPointerId(index) != pointer) break;
                    if (editing) updateDrag(event.getX(index), event.getY(index));
                    if (dragging) {
                        store.setPosition(entry.id,
                                FlashLinkVirtualKeyboardGeometry.fraction(getLeft(), safe.left,
                                        safe.width(), getWidth(), entry.x),
                                FlashLinkVirtualKeyboardGeometry.fraction(getTop(), safe.top,
                                        safe.height(), getHeight(), entry.y));
                    }
                    cancelGesture();
                    break;
                }
                case MotionEvent.ACTION_CANCEL:
                    cancelGesture();
                    break;
            }
            return true;
        }

        private void updateDrag(float x, float y) {
            // Convert to the overlay's coordinates so an ongoing drag remains relative to the
            // finger, even after the button has moved under it or hit a screen edge.
            float left = getLeft() + x - grabX;
            float top = getTop() + y - grabY;
            if (!dragging) {
                if (Math.hypot(left - initialLeft, top - initialTop) <= slop) return;
                dragging = true;
                FlashLinkCustomKeysOverlay.this.requestLayout();
            }
            int width = getWidth();
            int height = getHeight();
            int l = FlashLinkVirtualKeyboardGeometry.clampPosition(Math.round(left),
                    safe.left, safe.right, width);
            int t = FlashLinkVirtualKeyboardGeometry.clampPosition(Math.round(top),
                    safe.top, safe.bottom, height);
            layout(l, t, l + width, t + height);
        }

        private void cancelGesture() {
            if (press != null) {
                press.release();
                press = null;
            }
            pointer = MotionEvent.INVALID_POINTER_ID;
            setPressed(false);
            if (dragging) {
                dragging = false;
                FlashLinkCustomKeysOverlay.this.requestLayout();
            }
        }

        @Override protected void onVisibilityChanged(View changedView, int visibility) {
            super.onVisibilityChanged(changedView, visibility);
            if (visibility != VISIBLE) cancelGesture();
        }

        @Override protected void onDetachedFromWindow() {
            cancelGesture();
            super.onDetachedFromWindow();
        }
    }

    @Override public WindowInsets onApplyWindowInsets(WindowInsets insets) {
        requestLayout();
        return super.onApplyWindowInsets(insets);
    }

    @Override public boolean gatherTransparentRegion(Region region) {
        boolean opaque = super.gatherTransparentRegion(region);
        if (editing && region != null) {
            for (ShortcutButton button : buttons) {
                if (!button.dragging) continue;
                // SurfaceView reuses this window-space hint between layout passes. Keep the
                // button's travel area drawable until the last drag ends.
                getLocationInWindow(location);
                region.op(location[0] + safe.left, location[1] + safe.top,
                        location[0] + safe.right, location[1] + safe.bottom, Region.Op.DIFFERENCE);
                break;
            }
        }
        return opaque;
    }

    private void updateSafeArea(int width, int height) {
        safe.set(0, 0, width, height);
        WindowInsets insets = getRootWindowInsets();
        if (insets != null) {
            int l = insets.getSystemWindowInsetLeft();
            int r = insets.getSystemWindowInsetRight();
            int t = insets.getSystemWindowInsetTop();
            int b = insets.getSystemWindowInsetBottom();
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
            int x = location[0] - rootLocation[0];
            int y = location[1] - rootLocation[1];
            if (root.getWidth() > 0 && root.getHeight() > 0) {
                safe.intersect(l - x, t - y, root.getWidth() - r - x, root.getHeight() - b - y);
            }
        }
        if (safe.width() > dp(60) && safe.height() > dp(60)) safe.inset(dp(4), dp(4));
    }

    @Override protected void onMeasure(int widthSpec, int heightSpec) {
        int width = MeasureSpec.getSize(widthSpec);
        int height = MeasureSpec.getSize(heightSpec);
        setMeasuredDimension(width, height);
        updateSafeArea(width, height);
        int available = Math.max(1, safe.width());
        for (TextView button : buttons) {
            button.measure(MeasureSpec.makeMeasureSpec(available, MeasureSpec.AT_MOST),
                    MeasureSpec.makeMeasureSpec(dp(BUTTON_HEIGHT_DP), MeasureSpec.EXACTLY));
        }
        if (doneChip.getVisibility() == VISIBLE) {
            doneChip.measure(MeasureSpec.makeMeasureSpec(available, MeasureSpec.AT_MOST),
                    MeasureSpec.makeMeasureSpec(dp(44), MeasureSpec.EXACTLY));
        }
    }

    @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
        updateSafeArea(r - l, b - t);
        for (ShortcutButton button : buttons) {
            FlashLinkCustomKeys.Entry entry = button.entry;
            int width = button.getMeasuredWidth();
            int height = button.getMeasuredHeight();
            // A layout pass during a drag must not snap the button back to its saved spot.
            int x = button.dragging
                    ? FlashLinkVirtualKeyboardGeometry.clampPosition(button.getLeft(), safe.left, safe.right, width)
                    : FlashLinkVirtualKeyboardGeometry.coordinate(safe.left, safe.width(), width, entry.x);
            int y = button.dragging
                    ? FlashLinkVirtualKeyboardGeometry.clampPosition(button.getTop(), safe.top, safe.bottom, height)
                    : FlashLinkVirtualKeyboardGeometry.coordinate(safe.top, safe.height(), height, entry.y);
            button.layout(x, y, x + width, y + height);
        }
        if (doneChip.getVisibility() == VISIBLE) {
            int width = doneChip.getMeasuredWidth();
            int height = doneChip.getMeasuredHeight();
            int x = safe.left + Math.max(0, (safe.width() - width) / 2);
            // A key saved under the Done button would otherwise be impossible to move again.
            int y = safe.top + dp(8);
            for (ShortcutButton button : buttons) {
                if (button.getLeft() < x + width && button.getRight() > x
                        && button.getTop() < y + height && button.getBottom() > y) {
                    y = safe.bottom - dp(8) - height;
                    break;
                }
            }
            doneChip.layout(x, y, x + width, y + height);
        }
    }

    private int dp(int value) {
        return Math.round(getResources().getDisplayMetrics().density * value);
    }
}
