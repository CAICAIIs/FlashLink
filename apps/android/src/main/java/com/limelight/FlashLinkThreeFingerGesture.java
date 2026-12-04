// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Owns a three-finger chord until all contacts lift. Android may reorder the pointer indices. */
final class FlashLinkThreeFingerGesture {
    interface Output extends FlashLinkTrackpadMotion.Output {
        void button(boolean right, boolean down);
        void toggleKeyboard();
    }

    private static final int TAP_MS = 300;
    private final Output output;
    private final FlashLinkTrackpadMotion motion;
    private final float slopSquared;
    private final int[] ids = new int[3];
    private final float[] startX = new float[3], startY = new float[3];
    private boolean active, allowDrag, tap, pressed;
    private long deadline;
    private float lastX, lastY;

    FlashLinkThreeFingerGesture(Output output, int slop, FlashLinkTrackpadMotion motion) {
        this.output = output;
        this.motion = motion;
        slopSquared = (float)slop * slop;
    }

    boolean active() { return active; }

    void begin(int[] contacts, float[] xs, float[] ys, long firstDownTime, boolean trackpad) {
        System.arraycopy(contacts, 0, ids, 0, 3);
        System.arraycopy(xs, 0, startX, 0, 3);
        System.arraycopy(ys, 0, startY, 0, 3);
        active = tap = true;
        allowDrag = trackpad;
        deadline = firstDownTime + TAP_MS;
        lastX = lastY = 0;
        motion.reset();
    }

    void sample(int count, int[] contacts, float[] xs, float[] ys) {
        if (!active) return;
        float sumX = 0, sumY = 0;
        for (int i = 0; i < count; i++) {
            int origin = 0;
            while (origin < ids.length && ids[origin] != contacts[i]) origin++;
            if (origin == ids.length) {
                cancel();
                return;
            }
            float dx = xs[i] - startX[origin], dy = ys[i] - startY[origin];
            if (dx * dx + dy * dy > slopSquared) tap = false;
            sumX += dx;
            sumY += dy;
        }
        if (!allowDrag || count != 3) return;
        float dx = sumX / 3, dy = sumY / 3;
        if (!pressed) {
            if (dx * dx + dy * dy <= slopSquared) return;
            pressed = true;
            tap = false;
            output.button(false, true);
        }
        motion.move(dx - lastX, dy - lastY, output);
        lastX = dx;
        lastY = dy;
    }

    void lift(boolean last, long time) {
        // Releasing any finger ends the drag. Remaining contacts can only finish a stationary tap.
        allowDrag = false;
        if (pressed) {
            pressed = false;
            motion.reset();
            output.button(false, false);
        }
        if (last && active) {
            active = false;
            if (tap && time <= deadline) output.toggleKeyboard();
        }
    }

    void cancel() {
        tap = false;
        lift(true, 0);
    }
}
