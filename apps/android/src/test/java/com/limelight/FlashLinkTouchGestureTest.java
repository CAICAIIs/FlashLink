// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

public final class FlashLinkTouchGestureTest {
    private static final class Fixture implements FlashLinkTouchGesture.Output, FlashLinkTouchGesture.Timer {
        final List<String> events = new ArrayList<>();
        final List<String> feedback = new ArrayList<>();
        final Map<Runnable, Long> pending = new LinkedHashMap<>();
        final FlashLinkTouchGesture touch;
        long clock;
        boolean nativeTouch = true;
        FlashLinkTouchGesture.Contact reject;
        float scale, translationX, translationY;

        Fixture() { this(8, 2); }
        Fixture(int slop, int density) {
            touch = new FlashLinkTouchGesture(this, this, slop, 500, density);
            touch.viewport(50, 100, 1000, 600, 1100, 800);
        }
        public void transform(float scale, float x, float y) {
            this.scale = scale;
            translationX = x;
            translationY = y;
        }
        public void position(short x, short y, short w, short h) {
            events.add("pos " + x + " " + y + " " + w + " " + h);
        }
        public void button(boolean right, boolean down) {
            events.add((right ? "right " : "left ") + (down ? "down" : "up"));
        }
        public void scroll(short amount) { events.add("wheel " + amount); }
        public boolean touch(FlashLinkTouchGesture.Contact phase, int id, float x, float y) {
            events.add(phase + " " + id + " " + Math.round(x * 1000) + " " + Math.round(y * 1000));
            return nativeTouch && phase != reject;
        }
        public void longPressFeedback() { events.add("haptic"); }
        public void fingerContact(float x, float y, long time, boolean start) {
            feedback.add((start ? "down " : "move ") + x + " " + y + " " + time);
        }
        public void clearFeedback() { feedback.clear(); }
        public void claimTrackpad() { events.add("claim"); }
        public void trackpadMove(float dx, float dy) {
            if (dx != 0 || dy != 0) events.add("move " + dx + " " + dy);
        }
        public long now() { return clock; }
        public void at(long time, Runnable task) { pending.put(task, time); }
        public void remove(Runnable task) { pending.remove(task); }

        void advance(long time) {
            while (!pending.isEmpty()) {
                Map.Entry<Runnable, Long> next = null;
                for (Map.Entry<Runnable, Long> entry : pending.entrySet()) {
                    if (next == null || entry.getValue() < next.getValue()) next = entry;
                }
                if (next.getValue() > time) break;
                clock = next.getValue();
                Runnable task = next.getKey();
                pending.remove(task);
                task.run();
            }
            clock = time;
        }

        void expect(String... expected) {
            if (!events.equals(Arrays.asList(expected))) throw new AssertionError(events + " != " + Arrays.toString(expected));
            events.clear();
        }

        void expectTransform(float zoom, float x, float y) {
            if (Math.abs(scale - zoom) > .001f || Math.abs(translationX - x) > .01f ||
                    Math.abs(translationY - y) > .01f)
                throw new AssertionError("Unexpected transform " + scale + " " + translationX + " " + translationY);
        }

        void startTwo(float x1, float x2, float y) {
            touch.down(9, x1, y, clock, false);
            touch.secondDown(2, x1, y, x2, y);
            if (!touch.isTwoFingerPending()) throw new AssertionError("Second contact was ignored");
        }

        void endTwo() {
            if (!touch.isTransforming()) throw new AssertionError("Viewport gesture lost before lift");
            touch.cancel(); // First pointer up, then a move and lift from the remaining pointer.
            touch.move(9, 550, 390, clock);
            touch.up(9, 550, 390, clock);
            advance(clock + 600);
            expect();
        }

        void tap(float x, float y, String expectedPosition) {
            touch.down(1, x, y, clock, false);
            touch.up(1, x, y, clock + 20);
            advance(clock + 400);
            expect(expectedPosition, "left down", "left up");
        }
    }

    private static void coordinatesAndBars() {
        for (int[] xy : new int[][]{{0, 0}, {999, 0}, {0, 599}, {999, 599}, {500, 300}}) {
            Fixture f = new Fixture();
            int x = xy[0] + 50, y = xy[1] + 100;
            f.touch.down(7, x, y, 0, false);
            String position = "pos " + xy[0] + " " + xy[1] + " 1000 600";
            f.expect();
            f.advance(24);
            f.touch.up(7, x, y, 24);
            f.expect(position, "left down");
            f.advance(74);
            f.expect("left up");
        }
        for (float[] xy : new float[][]{{49.9f, 500}, {1050, 500}, {500, 99.9f}, {500, 700}}) {
            Fixture f = new Fixture();
            f.touch.down(1, xy[0], xy[1], 0, false);
            f.touch.move(1, 550, 400, 20);
            f.touch.up(1, 550, 400, 30);
            f.advance(1000);
            f.expect();
        }
        Fixture f = new Fixture();
        f.touch.down(1, 550, 400, 0, false);
        f.touch.move(1, 1100, 400, 20);
        f.touch.up(1, 550, 400, 30);
        f.advance(600);
        f.expect();
    }

    private static void localFingerFeedback() {
        Fixture f = new Fixture();
        f.touch.down(3, 150, 220, 10, false);
        f.touch.move(3, 152, 190, 25);
        f.touch.up(3, 153, 171, 35);
        assert f.feedback.equals(Arrays.asList("down 150.0 220.0 10", "move 152.0 190.0 25",
                "move 153.0 171.0 35"));
        f.touch.cancel();
        assert f.feedback.isEmpty();
        f.touch.down(4, 10, 150, 40, false); // Starts in the black bars.
        f.touch.move(4, 200, 150, 50);
        assert f.feedback.isEmpty();
        f.touch.down(5, 200, 150, 60, true); // Native trackpad.
        f.touch.move(5, 220, 150, 65);
        assert f.feedback.isEmpty();
        f.touch.down(6, 200, 160, 70, false);
        f.touch.secondDown(7, 200, 160, 300, 160);
        f.touch.twoMove(6, 180, 160, 7, 320, 160);
        assert f.feedback.isEmpty();
    }

    private static void quickTaps() {
        Fixture f = new Fixture();
        f.touch.down(1, 150, 200, 0, false);
        f.touch.up(1, 150, 200, 10);
        f.expect("pos 100 100 1000 600", "left down");
        f.touch.down(2, 151, 201, 30, false);
        f.touch.up(2, 151, 201, 40);
        f.expect("left up", "pos 101 101 1000 600", "left down");
        f.advance(100);
        f.expect("left up");
    }

    private static void nativeSlide() {
        Fixture f = new Fixture();
        f.touch.down(7, 50, 100, 0, false);
        f.touch.move(7, 54, 103, 5); // Unclassified jitter.
        f.expect();
        f.touch.move(7, 1049, 699, 80);
        f.expect("DOWN 7 0 0", "MOVE 7 1000 1000");
        f.advance(700); // Pausing within a slide cannot produce a right click.
        f.touch.up(7, 50, 699, 710);
        f.expect("MOVE 7 0 1000", "UP 7 0 1000");
    }

    private static void interruptedSlides() {
        for (boolean nativeTouch : new boolean[]{false, true}) {
            for (boolean secondFinger : new boolean[]{false, true}) {
                Fixture f = new Fixture();
                f.nativeTouch = nativeTouch;
                f.touch.down(7, 50, 100, 0, false);
                f.touch.move(7, 70, 100, 20);
                if (nativeTouch) f.expect("DOWN 7 0 0", "MOVE 7 20 0");
                else f.expect("DOWN 7 0 0", "pos 0 0 1000 600", "left down", "pos 20 0 1000 600");
                if (secondFinger) f.touch.secondDown(2, 70, 100, 150, 100);
                else f.touch.cancel(); // Focus loss, display change or host disconnect.
                f.expect(nativeTouch ? "CANCEL 7 0 0" : "left up");
                f.touch.cancel();
                f.touch.up(7, 70, 100, 100);
                f.expect();
                f.tap(60, 160, "pos 10 60 1000 600");
            }
        }
        Fixture f = new Fixture();
        f.nativeTouch = false;
        f.touch.down(7, 50, 100, 0, false);
        f.touch.up(7, 150, 100, 50); // Crossing slop on the final sample still drags.
        f.expect("DOWN 7 0 0", "pos 0 0 1000 600", "left down", "pos 100 0 1000 600", "left up");

        f = new Fixture();
        f.touch.down(7, 50, 100, 0, false);
        f.touch.move(7, 120, 100, 20);
        f.expect("DOWN 7 0 0", "MOVE 7 70 0");
        f.nativeTouch = false; // A queue failure after DOWN must never replay a mouse drag.
        f.touch.up(7, 160, 100, 40);
        f.expect("MOVE 7 110 0", "CANCEL 7 0 0");
        f.nativeTouch = true;
        f.advance(80);
        f.expect("CANCEL 7 0 0");
        f.tap(60, 160, "pos 10 60 1000 600");

        f = new Fixture();
        f.touch.down(7, 50, 100, 0, false);
        f.touch.move(7, 70, 100, 10);
        f.reject = FlashLinkTouchGesture.Contact.UP;
        f.touch.up(7, 80, 100, 30);
        f.expect("DOWN 7 0 0", "MOVE 7 20 0", "MOVE 7 30 0", "UP 7 30 0", "CANCEL 7 0 0");
        f.tap(60, 160, "pos 10 60 1000 600");
    }

    private static void longPressAndCancel() {
        Fixture f = new Fixture();
        f.touch.down(1, 550, 400, 0, false);
        f.advance(499);
        f.expect();
        f.advance(500);
        f.expect("pos 500 300 1000 600", "right down", "haptic");
        f.touch.move(1, 610, 450, 503);
        f.touch.up(1, 610, 450, 510);
        f.advance(600);
        f.expect("right up");
        f.touch.down(1, 550, 400, 700, false);
        f.touch.cancel(); // Interruption before the long-press threshold.
        f.touch.up(1, 550, 400, 730);
        f.advance(1500);
        f.expect();
        f.touch.down(1, 550, 400, 1500, false);
        f.clock = 2001; // Final sample arrived before the queued timer ran.
        f.touch.up(1, 550, 400, 2001);
        f.touch.cancel();
        f.advance(2300);
        f.expect("pos 500 300 1000 600", "right down", "haptic", "right up");
    }

    private static void twoFingers() {
        Fixture f = new Fixture();
        f.touch.down(9, 420, 400, 0, false);
        f.touch.secondDown(2, 420, 400, 460, 400);
        f.touch.twoMove(2, 460, 402, 9, 420, 402); // New index order and slight jitter.
        f.advance(600);
        f.expect();
        f.touch.twoMove(2, 460, 328, 9, 420, 328);
        f.expect("pos 390 300 1000 600", "wheel -120"); // Slop 8 px, then one detent at 2x.
        f.touch.twoMove(9, 420, 392, 2, 460, 392);
        f.expect("wheel 120");
        f.touch.cancel(); // Either finger lifted. Ignore the remaining finger until a new down.
        f.touch.move(9, 420, 393, 610);
        f.touch.up(9, 420, 393, 620);
        f.expect();
        f.touch.down(1, 550, 400, 700, false);
        f.touch.secondDown(2, 550, 400, 560, 400);
        f.touch.cancel(); // Two-finger tap; no left or right click.
        f.touch.up(1, 550, 400, 720);
        f.advance(1500);
        f.expect();
    }

    private static void staggeredTwoFingerScroll() {
        Fixture f = new Fixture();
        f.touch.down(9, 450, 320, 0, false);
        f.touch.secondDown(2, 450, 320, 450, 450);
        f.touch.twoMove(9, 450, 335, 2, 450, 450); // First finger leads a vertical swipe.
        f.expectTransform(1, 0, 0);
        f.expect();
        f.touch.twoMove(2, 450, 470, 9, 450, 350);
        f.expectTransform(1, 0, 0);
        assert f.events.size() == 2 && f.events.get(1).startsWith("wheel ") : f.events;
        f.touch.twoMove(9, 450, 360, 2, 480, 540); // A committed scroll cannot turn into local zoom.
        assert !f.touch.isTransforming();
        f.touch.cancel();
    }

    private static void pinchPanAndTap() {
        Fixture f = new Fixture();
        f.startTwo(400, 600, 360);
        f.touch.twoMove(2, 603, 359, 9, 398, 361);
        if (!f.touch.isTwoFingerPending()) throw new AssertionError("Sub-slop jitter claimed the gesture");
        f.touch.twoMove(9, 300, 360, 2, 700, 360);
        f.endTwo();
        f.expectTransform(2, -450, -260);
        // At 2x this off-center pinch keeps the original video point below the midpoint.
        f.tap(500, 360, "pos 900 520 2000 1200");
        long time = f.clock;
        f.touch.down(1, 500, 360, time, false);
        f.touch.up(1, 530, 370, time + 80);
        f.expect("DOWN 1 450 434", "MOVE 1 465 442", "UP 1 465 442");
        for (int xDir : new int[]{1, -1}) {
            for (int yDir : new int[]{1, -1}) {
                for (int i = 0; i < 3; i++) {
                    f.startTwo(520, 580, 400);
                    f.touch.twoMove(2, 580 + xDir * 440, 400 + yDir * 300,
                                    9, 520 + xDir * 440, 400 + yDir * 300);
                    f.endTwo();
                }
                f.expectTransform(2, xDir > 0 ? -50 : -950, yDir > 0 ? -100 : -500);
                f.tap(xDir > 0 ? 0 : 1099, yDir > 0 ? 0 : 799,
                      "pos " + (xDir > 0 ? 0 : 1999) + " " + (yDir > 0 ? 0 : 1199) + " 2000 1200");
            }
        }
        f.startTwo(500, 600, 400);
        f.touch.resetViewport();
        f.touch.up(9, 550, 400, f.clock);
        f.advance(f.clock + 600);
        f.expect();
        f.expectTransform(1, 0, 0);
        f.tap(50, 100, "pos 0 0 1000 600");
        f.tap(1049, 699, "pos 999 599 1000 600");
        f.touch.down(1, 0, 0, f.clock, false);
        f.touch.up(1, 0, 0, f.clock + 10);
        f.expect();
    }

    private static void pinchLimitsAndLayout() {
        Fixture f = new Fixture();
        f.startTwo(500, 540, 400);
        f.touch.twoMove(9, 120, 400, 2, 920, 400); // Overshoot the 4x limit.
        f.expectTransform(4, -1410, -900);
        f.touch.twoMove(9, 320, 400, 2, 720, 400); // Start shrinking immediately.
        f.expectTransform(2, -470, -300);
        f.touch.twoMove(9, 510, 400, 2, 530, 400);
        f.expectTransform(1, 0, 0);
        f.touch.twoMove(9, 510, 500, 2, 530, 500); // Still a local gesture at minimum scale.
        f.endTwo();
        f.startTwo(420, 620, 400);
        f.touch.twoMove(9, 400, 420, 2, 640, 420); // Enlarged video is still letterboxed vertically.
        f.endTwo();
        f.expectTransform(1.2f, -94, -60);
        f.touch.down(1, 500, 39, f.clock, false);
        f.touch.up(1, 500, 39, f.clock);
        f.expect();
        f.startTwo(460, 580, 400);
        f.touch.viewport(0, 250, 600, 300, 600, 800); // Rotation or stream aspect ratio change.
        f.touch.twoMove(9, 300, 350, 2, 550, 350);
        f.touch.up(9, 300, 350, f.clock);
        f.expect();
        f.expectTransform(1, 0, 0);
        f.tap(300, 400, "pos 300 150 600 300");
    }

    private static void pinchAfterLongPress() {
        Fixture f = new Fixture();
        f.touch.down(9, 450, 400, 0, false);
        f.advance(500);
        f.expect("pos 400 300 1000 600", "right down", "haptic");
        f.touch.secondDown(2, 450, 400, 650, 400);
        f.expect("right up");
        f.touch.twoMove(9, 350, 400, 2, 750, 400);
        f.endTwo();
        f.expectTransform(2, -500, -300);
    }

    private static void trackpadTap() {
        for (int density : new int[]{1, 2, 3, 4}) {
            for (int lifted : new int[]{9, 2}) {
                Fixture f = new Fixture(8 * density, density);
                f.touch.down(9, 400, 400, 0, true);
                f.advance(65);
                f.touch.secondDown(2, 400, 400, 600, 400);
                // Each fingertip shifts 10 dp. The change in span is 20 dp.
                float jitter = 10 * density;
                f.touch.twoMove(2, 600 + jitter, 402, 9, 400 - jitter, 398);
                f.touch.pointerUp(lifted);
                f.advance(170);
                f.expect();
                int remaining = lifted == 9 ? 2 : 9;
                f.touch.up(remaining, remaining == 2 ? 600 + jitter : 400 - jitter, 400, 170);
                f.expect("right down");
                f.advance(219);
                f.expect();
                f.advance(220);
                f.expect("right up");
                f.expectTransform(1, 0, 0);
            }
        }
    }

    private static Fixture trackpadPair() {
        Fixture f = new Fixture(24, 3);
        f.touch.down(9, 400, 400, 0, true);
        f.touch.secondDown(2, 400, 400, 600, 400);
        return f;
    }

    private static void trackpadGesturesDoNotClick() {
        Fixture f = trackpadPair();
        // 16 dp at this density is still in the tap area.
        f.touch.twoMove(9, 400, 448, 2, 600, 448);
        f.touch.pointerUp(2);
        f.touch.up(9, 400, 448, 120);
        f.advance(200);
        f.expect("right down", "right up");

        f = trackpadPair();
        // The last two-pointer sample may arrive in POINTER_UP.
        f.touch.twoMove(2, 600, 544, 9, 400, 544);
        f.touch.pointerUp(2);
        f.touch.up(9, 400, 544, 160);
        f.expect("wheel 120");

        f = trackpadPair();
        f.touch.twoMove(9, 300, 400, 2, 700, 400);
        f.touch.pointerUp(9);
        f.touch.up(2, 700, 400, 160);
        f.expectTransform(2, -450, -300);
        f.touch.down(9, 400, 400, 200, true);
        f.touch.secondDown(2, 400, 400, 600, 400);
        f.touch.twoMove(2, 675, 410, 9, 475, 410);
        f.touch.pointerUp(2);
        f.touch.up(9, 475, 410, 300);
        f.expectTransform(2, -375, -290);
        f.expect();

        for (boolean rotation : new boolean[]{false, true}) {
            f = trackpadPair();
            if (rotation) f.touch.twoMove(2, 500, 500, 9, 500, 300);
            else f.touch.twoMove(2, 675, 400, 9, 475, 400);
            f.touch.twoMove(9, 400, 400, 2, 600, 400);
            f.touch.pointerUp(2);
            f.touch.up(9, 400, 400, 160);
            f.expect();
        }
    }

    private static void trackpadTapCancellation() {
        Fixture f = trackpadPair();
        f.touch.pointerUp(9);
        f.touch.move(2, 690, 400, 100);
        f.touch.up(2, 600, 400, 160);
        f.expect();

        f = trackpadPair();
        f.touch.pointerUp(2);
        f.touch.cancel();  // Focus loss or touch mode change.
        f.touch.up(9, 400, 400, 120);
        f.expect();

        f = trackpadPair();
        f.touch.cancel();  // Game claims a three-finger gesture before either original finger lifts.
        f.touch.pointerUp(2);
        f.touch.up(9, 400, 400, 120);
        f.expect();

        f = trackpadPair();
        f.touch.pointerUp(2);
        f.touch.up(9, 400, 400, 600); // A long hold cannot become a tap.
        f.expect();

        f = new Fixture();
        f.touch.down(9, 400, 400, 0, true);
        f.touch.move(9, 500, 400, 80);
        f.touch.move(9, 400, 400, 100);
        f.touch.secondDown(2, 400, 400, 600, 400);
        f.touch.pointerUp(2);
        f.touch.up(9, 400, 400, 180);
        f.expect();

        f.touch.down(9, 400, 400, 300, true);
        f.advance(1000); // A held finger claims the pointer and holds the left button.
        f.expect("claim", "left down", "haptic");
        f.touch.up(9, 400, 400, 1000);
        f.expect("left up");
    }

    private static void trackpadLongPressDrag() {
        Fixture f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(499);
        f.expect();
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.move(7, 430, 410, 520);
        f.expect("move 30.0 10.0");
        f.touch.up(7, 440, 410, 540);
        f.expect("move 10.0 0.0", "left up");

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 440, 400, 100); // Moving the pointer first keeps the native path.
        f.advance(1000);
        f.touch.up(7, 440, 400, 1000);
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 426, 400, 150); // 26 px leaves Moonlight's 20 px tap bounds.
        f.advance(1000);
        f.touch.up(7, 426, 400, 1000);
        f.expect(); // A nudge before the hold must not press the button.

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 410, 400, 100);
        f.touch.move(7, 400, 400, 150); // Back inside the bounds, but 20 px of travel.
        f.touch.move(7, 408, 400, 200); // 28 px of travel cancels the native drag timer.
        f.advance(1000);
        f.touch.up(7, 408, 400, 1000);
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 412, 400, 100); // 12 px of travel stays inside both native limits.
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.up(7, 412, 400, 520);
        f.expect("left up");

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 422, 400, 60); // 22 px: past the native bounds, inside the tap tolerance.
        f.touch.secondDown(2, 422, 400, 600, 400);
        f.touch.pointerUp(2);
        f.touch.up(7, 422, 400, 160); // Both fingers lift within 160 ms.
        f.expect("right down"); // The two-finger tap keeps its own 32 px tolerance.
        f.advance(210);
        f.expect("right up");

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.up(7, 400, 400, 120); // A tap still belongs to the native context.
        f.advance(1000);
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.touch.move(7, 405, 400, 200);
        f.clock = 600; // The final sample arrives before the queued timer.
        f.touch.up(7, 410, 400, 600);
        f.expect("claim", "left down", "haptic", "move 5.0 0.0", "left up");

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.cancel(); // Focus loss, display change or host disconnect.
        f.expect("left up");
        f.touch.up(7, 400, 400, 600);
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.secondDown(2, 400, 400, 600, 400); // A second finger ends the drag.
        f.expect("left up");
        f.touch.pointerUp(2);
        f.touch.up(7, 400, 400, 600);
        f.advance(1000);
        f.expect(); // The sequence cannot become a two-finger right click.

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.secondDown(2, 400, 400, 600, 400); // The drag hands over to two fingers.
        f.expect("left up");
        f.touch.twoMove(7, 400, 480, 2, 600, 480); // Both fingers move down 80 px.
        f.expect("wheel 90");
        f.touch.cancel();
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.secondDown(2, 400, 400, 600, 400);
        f.expect("left up");
        f.touch.twoMove(7, 300, 400, 2, 700, 400); // Spreading still zooms after a drag.
        if (!f.touch.isTransforming()) throw new AssertionError("Pinch lost after a drag");
        f.touch.cancel();
        f.expect();

        f = new Fixture(8, 2);
        f.touch.down(7, 400, 400, 0, true);
        f.advance(500);
        f.expect("claim", "left down", "haptic");
        f.touch.down(8, 400, 400, 600, false); // Switching to direct touch releases the button.
        f.expect("left up");

    }

    public static void main(String[] args) {
        localFingerFeedback();
        coordinatesAndBars();
        quickTaps();
        nativeSlide();
        interruptedSlides();
        longPressAndCancel();
        twoFingers();
        staggeredTwoFingerScroll();
        pinchPanAndTap();
        pinchLimitsAndLayout();
        pinchAfterLongPress();
        trackpadTap();
        trackpadGesturesDoNotClick();
        trackpadTapCancellation();
        trackpadLongPressDrag();
        System.out.println("Touch gesture tests passed");
    }
}
