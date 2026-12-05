// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkTrackpadMotionTest implements FlashLinkTrackpadMotion.Output {
    private final FlashLinkTrackpadMotion motion = new FlashLinkTrackpadMotion();
    private int x, y, packets;

    @Override public void relativeMove(int dx, int dy) {
        if (dx == 0 && dy == 0) throw new AssertionError("Empty movement packet");
        x += dx;
        y += dy;
        packets++;
    }

    private void expect(int wantX, int wantY) {
        if (x != wantX || y != wantY) throw new AssertionError("Got " + x + "," + y);
    }

    private void run() {
        for (int speed : new int[]{3, 10, 17, 30, 45, 60}) {
            motion.setSensitivity(speed);
            for (int i = 0; i < 80; i++) motion.move(0.25, -0.125, this);
            expect(2 * speed, -speed);
            for (int i = 0; i < 80; i++) motion.move(-0.25, 0.125, this);
            expect(0, 0);
        }

        motion.setSensitivity(3);
        packets = 0;
        motion.move(1, -1, this);
        motion.reset();
        motion.move(1, -1, this);
        motion.setSensitivity(10);
        motion.move(.25, -.25, this);
        if (packets != 0) throw new AssertionError("Carried movement across reset or speed change");
        motion.setSensitivity(10);
        motion.move(.375, -.375, this);
        expect(1, -1);
    }

    public static void main(String[] args) { new FlashLinkTrackpadMotionTest().run(); }
}
