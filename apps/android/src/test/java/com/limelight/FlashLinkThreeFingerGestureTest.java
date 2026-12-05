// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public final class FlashLinkThreeFingerGestureTest {
    private static final int[] IDS = {9, 3, 14};
    private static final float[] X = {50, 100, 150}, Y = {30, 80, 130};

    private static final class Fixture implements FlashLinkThreeFingerGesture.Output {
        final List<String> events = new ArrayList<>();
        final FlashLinkTrackpadMotion motion = new FlashLinkTrackpadMotion();
        final FlashLinkThreeFingerGesture chord = new FlashLinkThreeFingerGesture(this, 8, motion);

        Fixture(boolean trackpad) { chord.begin(IDS, X, Y, 0, trackpad); }
        public void button(boolean right, boolean down) {
            if (right) throw new AssertionError("Unexpected right button");
            events.add(down ? "press" : "release");
        }
        public void relativeMove(int dx, int dy) { events.add(dx + "," + dy); }
        public void toggleKeyboard() { events.add("keyboard"); }
        void expect(String... wanted) {
            if (!events.equals(Arrays.asList(wanted))) throw new AssertionError(events);
        }
    }

    public static void main(String[] args) {
        for (boolean trackpad : new boolean[]{true, false}) {
            Fixture f = new Fixture(trackpad);
            // Indices can reorder. Small movements and staggered lifts still form one tap.
            f.chord.sample(3, new int[]{14, 9, 3}, new float[]{152, 49, 100}, new float[]{131, 30, 80});
            f.chord.lift(false, 110);
            f.chord.sample(2, new int[]{3, 14}, new float[]{101, 151}, new float[]{81, 132});
            f.chord.lift(false, 130);
            f.chord.lift(true, 150);
            f.chord.cancel();
            f.expect("keyboard");

            f = new Fixture(trackpad);
            f.chord.lift(true, 310);
            f.expect(); // Stationary hold.

            f = new Fixture(trackpad);
            f.chord.lift(false, 140);
            f.chord.sample(1, new int[]{3}, new float[]{140}, new float[]{80});
            f.chord.lift(true, 190);
            f.expect(); // Movement after the first lift suppresses the keyboard.
        }

        Fixture f = new Fixture(true);
        f.chord.sample(3, IDS, new float[]{50.7f, 100.7f, 150.7f}, Y);
        f.chord.sample(3, IDS, new float[]{60.7f, 110.7f, 160.7f}, Y);
        f.chord.sample(3, IDS, new float[]{61.2f, 111.2f, 161.2f}, Y);
        f.chord.sample(3, IDS, new float[]{62, 112, 162}, new float[]{33, 83, 133});
        f.chord.lift(false, 100);
        f.expect("press", "11,0", "1,3", "release");
        f.chord.sample(2, IDS, X, Y);
        f.chord.lift(true, 120);
        f.chord.cancel();
        f.expect("press", "11,0", "1,3", "release");

        f = new Fixture(true);
        f.motion.setSensitivity(3);
        f.chord.sample(3, IDS, new float[]{59, 109, 159}, Y);
        f.motion.setSensitivity(60);
        f.chord.sample(3, IDS, new float[]{59.25f, 109.25f, 159.25f}, Y);
        f.chord.sample(3, IDS, new float[]{60, 110, 160}, Y);
        f.chord.lift(true, 100);
        f.expect("press", "3,0", "2,0", "4,0", "release");

        for (boolean trackpad : new boolean[]{true, false}) {
            f = new Fixture(trackpad);
            f.chord.sample(3, IDS, X, new float[]{60, 110, 160});
            f.chord.cancel(); // Fourth contact, focus loss or mode switch during a drag.
            f.chord.cancel();
            f.chord.lift(true, 180);
            if (trackpad) f.expect("press", "0,30", "release");
            else f.expect();
        }
    }
}
