// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/**
 * Pure sizing, positioning, and side-dock geometry for the floating virtual keyboard.
 * All coordinates live in the parent overlay's local pixel coordinate space.
 */
final class FlashLinkVirtualKeyboardGeometry {
    static final float MIN_OPACITY = 0.25f;
    static final float MAX_OPACITY = 1.00f;
    static final float DEFAULT_OPACITY = 0.82f;

    static final float MIN_SCALE = 0.60f;
    static final float MAX_SCALE = 1.25f;
    static final float DEFAULT_SCALE = 1.00f;

    static final float DEFAULT_POS_X = 0.50f;
    static final float DEFAULT_POS_Y = 1.00f;
    static final boolean DEFAULT_DOCK_RIGHT = false;
    static final float DEFAULT_DOCK_Y = 0.62f;

    static final class Size {
        final int cardWidth;
        final int gridHeight;

        Size(int cardWidth, int gridHeight) {
            this.cardWidth = cardWidth;
            this.gridHeight = gridHeight;
        }
    }

    private FlashLinkVirtualKeyboardGeometry() {}

    static float clampOpacity(float opacity) {
        if (Float.isNaN(opacity)) return DEFAULT_OPACITY;
        return clamp(opacity, MIN_OPACITY, MAX_OPACITY);
    }

    static float clampScale(float scale) {
        if (Float.isNaN(scale)) return DEFAULT_SCALE;
        return clamp(scale, MIN_SCALE, MAX_SCALE);
    }

    static float clampFraction(float fraction, float fallback) {
        if (Float.isNaN(fraction)) return fallback;
        return clamp(fraction, 0f, 1f);
    }

    /**
     * Computes card width and 6-row key grid height inside the safe area for both
     * portrait/landscape phones and tablets.
     */
    static Size measure(int safeWidth, int safeHeight, int chromeHeightPx, int paddingHPx,
                        float density, float scale) {
        int safeW = Math.max(1, safeWidth);
        int safeH = Math.max(1, safeHeight);
        float s = clampScale(scale);
        boolean portrait = safeH > safeW;

        float maxDefaultWidth = portrait ? safeW * 0.96f : Math.min(safeW * 0.88f, 640f * density);
        float minWidth = Math.min(safeW, (portrait ? 260f : 320f) * density);
        int cardWidth = Math.round(clamp(maxDefaultWidth * s, minWidth, safeW));

        int innerWidth = Math.max(1, cardWidth - paddingHPx);
        float unitWidth = innerWidth / FlashLinkVirtualKeyboardLayout.TOTAL_UNITS;

        float desiredRowHeight = portrait
                ? Math.max(unitWidth * 1.15f, 28f * density * Math.min(1.05f, s))
                : unitWidth * 0.84f;
        float minRowHeight = 20f * density;
        float maxRowHeight = 46f * density * Math.max(1f, s);
        int maxGridHeight = Math.max(1, Math.round(safeH * (portrait ? 0.56f : 0.68f)) - chromeHeightPx);
        if (maxGridHeight > safeH - chromeHeightPx) {
            maxGridHeight = Math.max(1, safeH - chromeHeightPx);
        }

        int gridHeight = Math.round(clamp(desiredRowHeight, minRowHeight, maxRowHeight) * FlashLinkVirtualKeyboardLayout.ROWS);
        gridHeight = Math.min(gridHeight, maxGridHeight);
        gridHeight = Math.max(1, gridHeight);
        return new Size(cardWidth, gridHeight);
    }

    static int coordinate(int safeStart, int safeSpan, int itemSize, float fraction) {
        int travel = Math.max(0, safeSpan - itemSize);
        return safeStart + Math.round(travel * clampFraction(fraction, 0f));
    }

    static float fraction(int position, int safeStart, int safeSpan, int itemSize, float fallback) {
        int travel = safeSpan - itemSize;
        if (travel <= 0) return clampFraction(fallback, 0f);
        return clamp((position - safeStart) / (float) travel, 0f, 1f);
    }

    static int clampPosition(int position, int safeStart, int safeEnd, int itemSize) {
        int max = Math.max(safeStart, safeEnd - itemSize);
        return Math.max(safeStart, Math.min(max, position));
    }

    /** Chooses which screen side edge to dock to based on the keyboard's horizontal center. */
    static boolean chooseDockSide(int cardLeft, int cardWidth, int safeLeft, int safeWidth, boolean currentSide) {
        if (safeWidth <= 0) return currentSide;
        float center = cardLeft + cardWidth * 0.5f;
        float safeCenter = safeLeft + safeWidth * 0.5f;
        // When centered within 4% of screen width, keep left edge by default (opposite control dock orb).
        if (Math.abs(center - safeCenter) < safeWidth * 0.04f) {
            return currentSide;
        }
        return center > safeCenter;
    }

    private static float clamp(float value, float min, float max) {
        return Math.max(min, Math.min(max, value));
    }
}
