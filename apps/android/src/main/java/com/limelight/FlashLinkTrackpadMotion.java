// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Converts relative touch movement into the integer deltas accepted by the mouse protocol. */
public final class FlashLinkTrackpadMotion {
    public interface Output {
        void relativeMove(int dx, int dy);
    }

    private int sensitivity = 10;
    private double remainderX, remainderY;

    public void setSensitivity(int tenths) {
        if (tenths != sensitivity) {
            sensitivity = tenths;
            reset();
        }
    }

    public void reset() {
        remainderX = remainderY = 0;
    }

    public void move(double dx, double dy, Output output) {
        double x = remainderX + dx * sensitivity / 10.0;
        double y = remainderY + dy * sensitivity / 10.0;
        int stepX = (int)Math.round(x), stepY = (int)Math.round(y);
        remainderX = x - stepX;
        remainderY = y - stepY;
        if (stepX != 0 || stepY != 0) output.relativeMove(stepX, stepY);
    }
}
