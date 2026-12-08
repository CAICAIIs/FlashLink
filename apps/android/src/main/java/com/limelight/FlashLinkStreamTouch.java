// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;

import com.limelight.nvstream.NvConnection;
import com.limelight.nvstream.input.MouseButtonPacket;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.preferences.PreferenceConfiguration;

/** Keeps the video transform and touch mapping in the coordinate system of the fixed input layer. */
final class FlashLinkStreamTouch implements FlashLinkTouchGesture.Output, FlashLinkThreeFingerGesture.Output {
    // Moonlight scales relative trackpad input by Game's reference resolution.
    private static final float REFERENCE_WIDTH = 1280, REFERENCE_HEIGHT = 720;
    private final FlashLinkGame game;
    private final View video, container;
    private final NvConnection connection;
    private final FlashLinkTouchGesture gesture;
    private final FlashLinkThreeFingerGesture threeFinger;
    private final int[] contactIds = new int[3];
    private final float[] contactXs = new float[3], contactYs = new float[3];
    private FlashLinkTouchFeedback feedback;
    private final boolean absoluteMouseMode;
    private boolean claimedTrackpadGesture;

    FlashLinkStreamTouch(FlashLinkGame game, View video, NvConnection connection) {
        this.game = game;
        this.video = video;
        this.container = (View)video.getParent();
        this.connection = connection;
        absoluteMouseMode = PreferenceConfiguration.readPreferences(game).absoluteMouseMode;
        video.setPivotX(0);
        video.setPivotY(0);
        Handler handler = new Handler(Looper.getMainLooper());
        ViewConfiguration config = ViewConfiguration.get(game);
        threeFinger = new FlashLinkThreeFingerGesture(this, config.getScaledTouchSlop(), game.trackpadMotion);
        gesture = new FlashLinkTouchGesture(this, new FlashLinkTouchGesture.Timer() {
            public long now() { return SystemClock.uptimeMillis(); }
            public void at(long time, Runnable task) { handler.postAtTime(task, time); }
            public void remove(Runnable task) { handler.removeCallbacks(task); }
        }, config.getScaledTouchSlop(), ViewConfiguration.getLongPressTimeout(),
                video.getResources().getDisplayMetrics().density);
        View.OnLayoutChangeListener layout = (v, l, t, r, b, oldL, oldT, oldR, oldB) -> {
            if (l != oldL || t != oldT || r != oldR || b != oldB) threeFinger.cancel();
            updateViewport();
        };
        video.addOnLayoutChangeListener(layout);
        container.addOnLayoutChangeListener(layout);
        updateViewport();
    }

    private void updateViewport() {
        gesture.viewport(video.getLeft(), video.getTop(), video.getWidth(), video.getHeight(),
                container.getWidth(), container.getHeight());
    }

    @Override public void transform(float scale, float translationX, float translationY) {
        video.setScaleX(scale);
        video.setScaleY(scale);
        video.setTranslationX(translationX);
        video.setTranslationY(translationY);
        game.showViewReset(scale > 1f);
    }

    @Override public void position(short x, short y, short width, short height) {
        connection.sendMousePosition(x, y, width, height);
    }

    @Override public void button(boolean right, boolean down) {
        byte button = right ? MouseButtonPacket.BUTTON_RIGHT : MouseButtonPacket.BUTTON_LEFT;
        if (down) connection.sendMouseButtonDown(button);
        else connection.sendMouseButtonUp(button);
    }

    @Override public void scroll(short amount) {
        connection.sendMouseHighResScroll(amount);
    }

    @Override public boolean touch(FlashLinkTouchGesture.Contact phase, int id, float x, float y) {
        byte type;
        switch (phase) {
            case DOWN: type = MoonBridge.LI_TOUCH_EVENT_DOWN; break;
            case MOVE: type = MoonBridge.LI_TOUCH_EVENT_MOVE; break;
            case UP: type = MoonBridge.LI_TOUCH_EVENT_UP; break;
            case CANCEL: type = MoonBridge.LI_TOUCH_EVENT_CANCEL; break;
            default: throw new AssertionError(phase);
        }
        // This recognizer tracks position only. Moonlight uses zero for unknown pressure/area.
        return connection.sendTouchEvent(type, id, x, y, 0f, 0f, 0f, MoonBridge.LI_ROT_UNKNOWN) == 0;
    }

    @Override public void longPressFeedback() {
        container.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
    }

    @Override public void fingerContact(float x, float y, long time, boolean start) {
        if (!game.cursor().hiddenForDirectTouch()) return;
        if (start && feedback == null) feedback = new FlashLinkTouchFeedback(video);
        if (feedback != null) feedback.contact(x, y, time, start);
    }

    @Override public void clearFeedback() {
        if (feedback != null) feedback.clear();
    }

    @Override public void relativeMove(int dx, int dy) {
        // The native context sends the same movement as a position in this mode. Keep both
        // paths identical so starting a drag cannot change the pointer speed.
        if (absoluteMouseMode) {
            connection.sendMouseMoveAsMousePosition((short)dx, (short)dy,
                    (short)video.getWidth(), (short)video.getHeight());
        } else {
            game.mouseMove(dx, dy);
        }
    }
    @Override public void toggleKeyboard() { game.toggleKeyboard(); }

    @Override public void claimTrackpad() {
        // The native context owns its own drag timer and pointer scaling. Drop it before
        // this gesture sends the button events for the rest of the sequence.
        game.cancelNativeTouchContexts();
        claimedTrackpadGesture = true;
    }

    @Override public void trackpadMove(float dx, float dy) {
        int width = video.getWidth(), height = video.getHeight();
        if (width <= 0 || height <= 0) return;
        // Keep the pointer speed of the native context so starting a drag does not change it.
        game.trackpadMotion.move(dx * REFERENCE_WIDTH / width, dy * REFERENCE_HEIGHT / height, this);
    }

    void cancel() {
        threeFinger.cancel();
        gesture.cancel();
    }

    void reset() {
        threeFinger.cancel();
        gesture.resetViewport();
    }

    private void readContacts(MotionEvent event, int historyIndex) {
        for (int i = 0; i < event.getPointerCount(); i++) {
            contactIds[i] = event.getPointerId(i);
            contactXs[i] = historyIndex < 0 ? event.getX(i) : event.getHistoricalX(i, historyIndex);
            contactYs[i] = historyIndex < 0 ? event.getY(i) : event.getHistoricalY(i, historyIndex);
        }
    }

    private void handleThreeFingers(MotionEvent event, boolean trackpadMode) {
        int action = event.getActionMasked(), count = event.getPointerCount();
        if (action == MotionEvent.ACTION_POINTER_DOWN) {
            boolean eligible = count == 3 && !threeFinger.active() && gesture.isTwoFingerPending();
            cancel();
            if (eligible) {
                readContacts(event, -1);
                threeFinger.begin(contactIds, contactXs, contactYs, event.getDownTime(), trackpadMode);
            }
            return;
        }
        if (!threeFinger.active()) return;
        for (int i = 0; i < event.getHistorySize(); i++) {
            readContacts(event, i);
            threeFinger.sample(count, contactIds, contactXs, contactYs);
        }
        readContacts(event, -1);
        threeFinger.sample(count, contactIds, contactXs, contactYs);
        if (action == MotionEvent.ACTION_POINTER_UP || action == MotionEvent.ACTION_UP) {
            threeFinger.lift(action == MotionEvent.ACTION_UP, event.getEventTime());
        }
    }

    void close() {
        threeFinger.cancel();
        gesture.close();
    }

    boolean onTouch(View source, MotionEvent event, boolean trackpadMode) {
        int action = event.getActionMasked();
        int count = event.getPointerCount();
        if (action == MotionEvent.ACTION_DOWN) {
            threeFinger.cancel();
            claimedTrackpadGesture = false;
        }
        if (action == MotionEvent.ACTION_CANCEL || (event.getFlags() & MotionEvent.FLAG_CANCELED) != 0 || count > 3) {
            cancel();
            return !trackpadMode || claimedTrackpadGesture;
        }
        if (count == 3 || threeFinger.active()) {
            handleThreeFingers(event, trackpadMode);
            return true;
        }

        // Moonlight dispatches fingers to the stationary background sibling of the video.
        float dx = source.getLeft(), dy = source.getTop();
        int first = event.getPointerId(0);
        float x = event.getX() + dx, y = event.getY() + dy;
        switch (action) {
            case MotionEvent.ACTION_DOWN:
                gesture.down(first, x, y, event.getEventTime(), trackpadMode);
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
                int added = event.getActionIndex(), existing = 1 - added;
                if (trackpadMode && !claimedTrackpadGesture) {
                    // The first DOWN also started Moonlight's native drag timer. Cancel it
                    // before the second DOWN can start a second native touch context.
                    game.cancelNativeTouchContexts();
                    claimedTrackpadGesture = true;
                }
                gesture.secondDown(event.getPointerId(added),
                        event.getX(existing) + dx, event.getY(existing) + dy,
                        event.getX(added) + dx, event.getY(added) + dy);
                break;
            case MotionEvent.ACTION_MOVE:
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                for (int i = 0; i < event.getHistorySize(); i++) {
                    float hx = event.getHistoricalX(0, i) + dx, hy = event.getHistoricalY(0, i) + dy;
                    if (count == 1) gesture.move(first, hx, hy, event.getHistoricalEventTime(i));
                    else gesture.twoMove(first, hx, hy, event.getPointerId(1),
                            event.getHistoricalX(1, i) + dx, event.getHistoricalY(1, i) + dy);
                }
                if (action == MotionEvent.ACTION_UP) {
                    gesture.up(first, x, y, event.getEventTime());
                } else if (count == 1) {
                    gesture.move(first, x, y, event.getEventTime());
                } else {
                    gesture.twoMove(first, x, y, event.getPointerId(1), event.getX(1) + dx, event.getY(1) + dy);
                    if (action == MotionEvent.ACTION_POINTER_UP) {
                        gesture.pointerUp(event.getPointerId(event.getActionIndex()));
                    }
                }
                break;
            default:
                break;
        }
        // Single-finger relative input stays native. A two-finger sequence stays here
        // through the last UP, including any remaining single-finger MOVE.
        return !trackpadMode || claimedTrackpadGesture;
    }
}
