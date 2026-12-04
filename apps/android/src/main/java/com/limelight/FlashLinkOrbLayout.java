// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Positions within the safe area of the player's window. All dimensions are pixels. */
final class FlashLinkOrbLayout {
    static int offset(float fraction, int travel) {
        return Math.round(Math.max(0, travel) * Math.max(0f, Math.min(1f, fraction)));
    }

    static float fraction(int offset, int travel, float previous) {
        return travel > 0 ? Math.max(0, Math.min(offset, travel)) / (float) travel : previous;
    }

    final int left, width, maxHeight;
    private final int orbY, orbSize, gap, safeHeight;
    private final boolean beside, above;

    FlashLinkOrbLayout(int safeWidth, int safeHeight, int orbX, int orbY, int orbSize,
                       int gap, int minimumSideWidth, int preferredWidth) {
        this.orbY = orbY;
        this.orbSize = orbSize;
        this.gap = gap;
        this.safeHeight = safeHeight;
        int availableLeft = orbX - gap;
        int availableRight = safeWidth - orbX - orbSize - gap;
        int sideRoom = Math.max(availableLeft, availableRight);
        int availableAbove = orbY - gap;
        int availableBelow = safeHeight - orbY - orbSize - gap;
        int verticalRoom = Math.max(availableAbove, availableBelow);
        int desiredWidth = Math.min(preferredWidth, safeWidth);
        int edgeWidth = Math.min(desiredWidth, safeWidth - orbSize - gap);
        beside = sideRoom > 0 && (sideRoom >= Math.min(minimumSideWidth, edgeWidth) || verticalRoom < orbSize);
        above = availableAbove > availableBelow;
        if (beside) {
            width = Math.min(desiredWidth, sideRoom);
            left = availableRight >= availableLeft ? orbX + orbSize + gap : orbX - gap - width;
            maxHeight = safeHeight;
        } else {
            width = desiredWidth;
            left = Math.max(0, Math.min(orbX + (orbSize - width) / 2, safeWidth - width));
            maxHeight = Math.max(0, verticalRoom);
        }
    }

    int top(int measuredHeight) {
        if (!beside) return above ? orbY - gap - measuredHeight : orbY + orbSize + gap;
        return Math.max(0, Math.min(orbY + (orbSize - measuredHeight) / 2, safeHeight - measuredHeight));
    }
}
