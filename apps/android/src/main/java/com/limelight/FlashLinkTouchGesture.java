// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Finger gestures in the stationary input container. All input and timers run on the UI thread. */
final class FlashLinkTouchGesture {
    enum Contact { DOWN, MOVE, UP, CANCEL }

    interface Output {
        void position(short x, short y, short width, short height);
        void button(boolean right, boolean down);
        void scroll(short amount);
        boolean touch(Contact phase, int id, float x, float y);
        void longPressFeedback();
        void fingerContact(float x, float y, long time, boolean start);
        void clearFeedback();
        void transform(float scale, float translationX, float translationY);
        /** Takes the current single-finger trackpad sequence away from the native pointer context. */
        void claimTrackpad();
        /** Moves the pointer while a trackpad drag holds the left button. */
        void trackpadMove(float dx, float dy);
    }

    interface Timer {
        long now();
        void at(long uptime, Runnable task);
        void remove(Runnable task);
    }

    // A polled game can miss a mouse-down and mouse-up sent in the same frame.
    private static final int CLICK_HOLD_MS = 50;
    private static final int TWO_FINGER_TAP_MS = 320;
    // Moonlight's native trackpad context holds the left button after 650 ms. Claim the
    // sequence earlier so a single recognizer owns the button events.
    private static final int MAX_TRACKPAD_LONG_PRESS_MS = 500;
    // Moonlight's native trackpad context cancels its long-press drag once the finger leaves
    // the tap bounds or travels too far. Keep the same rule so a nudge before the hold never
    // presses the button, while the two-finger tap keeps its own tolerance.
    private static final int NATIVE_TAP_MOVEMENT_THRESHOLD = 20;
    private static final int NATIVE_TAP_DISTANCE_THRESHOLD = 25;
    private enum State { IDLE, TAP, MOVED, LONG_PRESS, NATIVE_SLIDE, MOUSE_DRAG, TRACKPAD_DRAG, TWO_FINGERS, LAST_FINGER, SCROLL, PAN, PINCH }

    private final Output output;
    private final Timer timer;
    private final int slop, longPressMs, trackpadLongPressMs;
    private final float trackpadSlop;
    private final float wheelUnitsPerPx;
    private final FlashLinkViewport view = new FlashLinkViewport();
    private final Runnable hold = this::longPress;
    private final Runnable retryCancel = this::cancelContact;
    private final Runnable release = this::releaseButton;
    private State state = State.IDLE;
    private int firstId, secondId, remainingId;
    private float startX, startY, scrollY, wheelRemainder;
    private float previousX, previousY, startSpan, previousSpan;
    private float firstDownX, firstDownY, secondDownX, secondDownY;
    private float trackpadX, trackpadY, dragX, dragY;
    private float holdTravel;
    private boolean trackpad, twoFingerTapPossible;
    private boolean longPressArmed;
    private long longPressAt, tapDeadline;
    private int activeContact = -1;
    private long retryUntil;
    private boolean buttonDown, rightButton;
    private short lastX, lastY;

    FlashLinkTouchGesture(Output output, Timer timer, int slop, int longPressMs, float density) {
        this.output = output;
        this.timer = timer;
        this.slop = slop;
        trackpadSlop = Math.max(slop, 16f * density);
        this.longPressMs = longPressMs;
        trackpadLongPressMs = Math.min(longPressMs, MAX_TRACKPAD_LONG_PRESS_MS);
        wheelUnitsPerPx = 120f / (32f * density); // One Windows wheel detent per 32 dp.
    }

    void viewport(int left, int top, int width, int height, int containerWidth, int containerHeight) {
        if (view.layout(left, top, width, height, containerWidth, containerHeight)) resetViewport();
    }

    void resetViewport() {
        cancel();
        view.reset();
        publishTransform();
    }

    private void publishTransform() {
        output.transform(view.scale(), view.translationX(), view.translationY());
    }

    private void position(float x, float y, boolean force) {
        if (trackpad) return;
        short px = view.remoteX(x), py = view.remoteY(y);
        if (force || px != lastX || py != lastY) {
            output.position(px, py, view.referenceWidth(), view.referenceHeight());
            lastX = px;
            lastY = py;
        }
    }

    private void armLongPress(long at) {
        longPressAt = at;
        longPressArmed = true;
        timer.at(at, hold);
    }

    private void disarmLongPress() {
        timer.remove(hold);
        longPressArmed = false;
    }

    private void dragTo(float x, float y) {
        output.trackpadMove(x - dragX, y - dragY);
        dragX = x;
        dragY = y;
    }

    void down(int id, float x, float y, long time, boolean trackpadMode) {
        if (state != State.IDLE || trackpad != trackpadMode) cancel();
        else if (activeContact >= 0) endNativeSlide(); // Retry a previous release before any new input.
        disarmLongPress();
        trackpad = trackpadMode;
        if (!trackpad && !view.contains(x, y)) return;
        state = State.TAP;
        firstId = id;
        startX = x;
        startY = y;
        trackpadX = dragX = x;
        trackpadY = dragY = y;
        holdTravel = 0;
        if (trackpad) {
            releaseButton();
            tapDeadline = time + TWO_FINGER_TAP_MS;
            armLongPress(time + trackpadLongPressMs);
        } else {
            output.fingerContact(x, y, time, true);
            armLongPress(time + longPressMs);
        }
    }

    void move(int id, float x, float y, long time) {
        if (state == State.LAST_FINGER) {
            if (id != remainingId || leftTapArea(id, x, y)) cancel();
            return;
        }
        if (state == State.TRACKPAD_DRAG) {
            if (id != firstId) {
                cancel();
                return;
            }
            dragTo(x, y);
            return;
        }
        if (state != State.TAP && state != State.MOVED && state != State.NATIVE_SLIDE && state != State.MOUSE_DRAG) return;
        if (firstId != id || (!trackpad && !view.contains(x, y))) {
            cancel();
            return;
        }
        if (!trackpad) output.fingerContact(x, y, time, false);
        if (state == State.TAP && trackpad && leftNativeTapBounds(x, y)) {
            // The native context cancels its drag timer here, so a finger that nudged the
            // pointer must not press the button. The two-finger tap keeps its own tolerance.
            disarmLongPress();
        }
        if (state == State.TAP && longPressArmed && time >= longPressAt) {
            longPress(); // The input event can arrive ahead of the timer callback.
            if (state == State.TRACKPAD_DRAG) dragTo(x, y);
            return;
        }
        trackpadX = x;
        trackpadY = y;
        float dx = x - startX, dy = y - startY;
        if (state == State.TAP && pastSlop(dx, dy)) {
            if (trackpad) {
                // Moving the pointer is the native context's job. Only a held finger drags.
                state = State.MOVED;
                disarmLongPress();
            } else beginSlide();
        }
        if (state == State.NATIVE_SLIDE && !sendContact(Contact.MOVE, x, y)) cancel();
        if (state == State.MOUSE_DRAG) position(x, y, false);
    }

    void up(int id, float x, float y, long time) {
        timer.remove(hold); // A late sample may still promote the hold before the timer runs.
        move(id, x, y, time);
        if (state == State.LAST_FINGER && time <= tapDeadline) {
            clickAt(startX, startY, true);
        } else if (!trackpad && state == State.TAP) {
            clickAt(startX, startY, false);
        } else if (state == State.NATIVE_SLIDE) {
            if (sendContact(Contact.UP, x, y)) activeContact = -1;
            else endNativeSlide();
        } else if (state == State.MOUSE_DRAG || state == State.TRACKPAD_DRAG) {
            releaseButton();
        }
        state = State.IDLE;
        longPressArmed = false;
    }

    private void longPress() {
        if (state != State.TAP || !longPressArmed) return;
        disarmLongPress();
        if (trackpad) {
            // The native context has moved the pointer so far. Take the sequence over
            // before it can hold the left button, and continue from the last sample.
            dragX = trackpadX;
            dragY = trackpadY;
            output.claimTrackpad();
            state = State.TRACKPAD_DRAG;
            pressAt(trackpadX, trackpadY, false);
            output.longPressFeedback();
            return;
        }
        state = State.LONG_PRESS;
        clickAt(startX, startY, true);
        output.longPressFeedback();
    }

    private boolean sendContact(Contact phase, float x, float y) {
        return output.touch(phase, firstId, view.normalizedX(x), view.normalizedY(y));
    }

    private void beginSlide() {
        disarmLongPress();
        releaseButton();
        cancelContact();
        if (activeContact < 0 && sendContact(Contact.DOWN, startX, startY)) {
            activeContact = firstId;
            state = State.NATIVE_SLIDE;
        } else {
            state = State.MOUSE_DRAG;
            pressAt(startX, startY, false);
        }
    }

    // A full Moonlight send queue can reject a release. Retry cancellation briefly,
    // and flush it before reusing a pointer ID if the queue stays full.
    private void endNativeSlide() {
        if (activeContact < 0) return;
        retryUntil = timer.now() + 250;
        cancelContact();
    }

    private void cancelContact() {
        timer.remove(retryCancel);
        if (activeContact < 0) return;
        if (output.touch(Contact.CANCEL, activeContact, 0, 0)) activeContact = -1;
        else if (timer.now() < retryUntil) timer.at(timer.now() + 16, retryCancel);
    }

    private void pressAt(float x, float y, boolean right) {
        releaseButton();
        position(x, y, true);
        buttonDown = true;
        rightButton = right;
        output.button(right, true);
    }

    private void clickAt(float x, float y, boolean right) {
        pressAt(x, y, right);
        timer.at(timer.now() + CLICK_HOLD_MS, release);
    }

    private void releaseButton() {
        if (!buttonDown) return;
        timer.remove(release);
        buttonDown = false;
        output.button(rightButton, false);
    }

    void secondDown(int otherId, float x1, float y1, float x2, float y2) {
        if ((state != State.TAP && state != State.MOVED && state != State.LONG_PRESS &&
                state != State.NATIVE_SLIDE && state != State.MOUSE_DRAG &&
                state != State.TRACKPAD_DRAG) ||
                otherId == firstId ||
                (!trackpad && (!view.contains(x1, y1) || !view.contains(x2, y2)))) {
            cancel();
            return;
        }
        boolean firstFingerStill = state == State.TAP && !pastSlop(x1 - startX, y1 - startY);
        output.clearFeedback();
        disarmLongPress();
        endNativeSlide();
        releaseButton();
        state = State.TWO_FINGERS;
        twoFingerTapPossible = trackpad && firstFingerStill;
        secondId = otherId;
        firstDownX = trackpad ? startX : x1;
        firstDownY = trackpad ? startY : y1;
        secondDownX = x2;
        secondDownY = y2;
        previousX = startX = (x1 + x2) * .5f;
        previousY = startY = (y1 + y2) * .5f;
        previousSpan = startSpan = span(x1, y1, x2, y2);
    }

    private float span(float x1, float y1, float x2, float y2) {
        return Math.max(Math.max(1, slop), (float)Math.hypot(x2 - x1, y2 - y1));
    }

    boolean isTransforming() { return state == State.PAN || state == State.PINCH; }
    boolean isTwoFingerPending() { return state == State.TWO_FINGERS; }

    private float movementSlop() { return trackpad ? trackpadSlop : slop; }

    private boolean pastSlop(float dx, float dy) {
        float limit = movementSlop();
        return dx * dx + dy * dy > limit * limit;
    }

    /** Mirrors RelativeTouchContext.checkForConfirmedMove(): the bounds and the travelled distance. */
    private boolean leftNativeTapBounds(float x, float y) {
        if (Math.abs(x - startX) > NATIVE_TAP_MOVEMENT_THRESHOLD ||
                Math.abs(y - startY) > NATIVE_TAP_MOVEMENT_THRESHOLD) return true;
        holdTravel += (float)Math.hypot(x - trackpadX, y - trackpadY);
        return holdTravel >= NATIVE_TAP_DISTANCE_THRESHOLD;
    }

    private boolean leftTapArea(int id, float x, float y) {
        if (id == firstId) return pastSlop(x - firstDownX, y - firstDownY);
        return pastSlop(x - secondDownX, y - secondDownY);
    }

    void pointerUp(int liftedId) {
        if (isTwoFingerPending() && twoFingerTapPossible && (liftedId == firstId || liftedId == secondId)) {
            remainingId = liftedId == firstId ? secondId : firstId;
            state = State.LAST_FINGER;
        } else {
            cancel();
        }
    }

    void twoMove(int id1, float x1, float y1, int id2, float x2, float y2) {
        if (!(isTwoFingerPending() || isTransforming() || state == State.SCROLL)) return;
        if (!((id1 == firstId && id2 == secondId) || (id2 == firstId && id1 == secondId))) {
            cancel();
            return;
        }
        float centerX = (x1 + x2) * .5f, centerY = (y1 + y2) * .5f;
        float span = span(x1, y1, x2, y2);
        float spanChange = Math.abs(span - startSpan);
        float dx = centerX - startX, dy = centerY - startY;
        float travel = (float)Math.hypot(dx, dy);
        float threshold = movementSlop();
        boolean spreading = spanChange > threshold && spanChange >= travel;
        if (isTwoFingerPending()) {
            // Opposing fingertip jitter adds up in the span. Wait for one finger to leave
            // its tap area, and remember an excursion even if the fingers move back.
            if (twoFingerTapPossible) {
                if (!leftTapArea(id1, x1, y1) && !leftTapArea(id2, x2, y2)) return;
                twoFingerTapPossible = false;
            }
            // Comparing midpoint and span alone treats the first sample from a leading
            // finger as a pinch when the other finger hasn't yet started to scroll.
            float firstTravelY = (id1 == firstId ? y1 : y2) - (2 * startY - secondDownY);
            float secondTravelY = (id1 == secondId ? y1 : y2) - secondDownY;
            float smallerY = Math.min(Math.abs(firstTravelY), Math.abs(secondTravelY));
            boolean parallelY = firstTravelY * secondTravelY > 0 && smallerY >= threshold * .5f;
            boolean vertical = Math.abs(dy) >= Math.abs(dx);
            boolean oneFingerLeads = vertical && Math.abs(dy) > threshold * .5f && smallerY < threshold * .5f;
            if (view.scale() == 1f && vertical && parallelY && Math.abs(dy) > threshold && spanChange <= 1.25f * travel) {
                state = State.SCROLL;
                startScroll(dy, threshold);
            } else if (spreading && (!oneFingerLeads || spanChange > 3 * threshold)) {
                state = State.PINCH;
            } else if (view.scale() > 1f && travel > threshold) {
                state = State.PAN;
            } else {
                return;
            }
        }
        if (isTransforming()) {
            if (state == State.PAN) {
                if (spreading && spanChange > threshold * 2) state = State.PINCH;
                else if (travel > threshold * 2) {
                    // Rebase after translating so a later deliberate pinch can start in place.
                    startX = centerX;
                    startY = centerY;
                    previousSpan = startSpan = span;
                }
            }
            float factor = state == State.PINCH ? span / previousSpan : 1f;
            view.transform(previousX, previousY, centerX, centerY, factor);
            publishTransform();
            previousX = centerX;
            previousY = centerY;
            if (state == State.PINCH) previousSpan = span;
            return;
        }
        if (!trackpad && (!view.contains(x1, y1) || !view.contains(x2, y2))) {
            cancel();
            return;
        }
        scrollTo(centerY);
    }

    private void startScroll(float dy, float threshold) {
        // Anchor the wheel to the original contact even when crossing panes during a swipe.
        releaseButton();
        position(startX, startY, true);
        scrollY = startY + Math.copySign(threshold, dy);
        wheelRemainder = 0;
    }

    private void scrollTo(float y) {
        float units = (y - scrollY) * wheelUnitsPerPx + wheelRemainder;
        short whole = (short)Math.max(Short.MIN_VALUE, Math.min(Short.MAX_VALUE, units));
        wheelRemainder = units - whole;
        scrollY = y;
        if (whole != 0) output.scroll(whole);
    }

    void cancel() {
        output.clearFeedback();
        state = State.IDLE;
        endNativeSlide();
        disarmLongPress();
        releaseButton();
    }

    void close() {
        cancel();
        timer.remove(retryCancel);
    }
}
