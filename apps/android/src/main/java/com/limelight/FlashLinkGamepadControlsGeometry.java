// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/**
 * Pure hit-testing geometry for the ABXY face-button diamond and 8-way D-Pad.
 */
final class FlashLinkGamepadControlsGeometry {
    private static final float FACE_RING_FRACTION = 0.305f;
    private static final float FACE_BUTTON_RADIUS_FRACTION = 0.175f;
    private static final float DPAD_DEADZONE_FRACTION = 0.22f;

    // Order: A (bottom), B (right), X (left), Y (top).
    static final int[] FACE_FLAGS = {
            FlashLinkGamepadState.A_FLAG,
            FlashLinkGamepadState.B_FLAG,
            FlashLinkGamepadState.X_FLAG,
            FlashLinkGamepadState.Y_FLAG,
    };
    static final String[] FACE_LABELS = {"A", "B", "X", "Y"};
    private static final float[] FACE_DX = {0f, 1f, -1f, 0f};
    private static final float[] FACE_DY = {1f, 0f, 0f, -1f};

    private FlashLinkGamepadControlsGeometry() {}

    static float faceButtonCenterX(int index, float width, float height) {
        float span = Math.min(width, height);
        return width * 0.5f + FACE_DX[index] * span * FACE_RING_FRACTION;
    }

    static float faceButtonCenterY(int index, float width, float height) {
        float span = Math.min(width, height);
        return height * 0.5f + FACE_DY[index] * span * FACE_RING_FRACTION;
    }

    static float faceButtonRadius(float width, float height) {
        return Math.min(width, height) * FACE_BUTTON_RADIUS_FRACTION;
    }

    /**
     * Returns the {@link FlashLinkGamepadState} button flag at (x, y), or 0 when outside all four
     * buttons. {@code hitScale} widens capture slightly during active thumb-roll tracking.
     */
    static int hitTestFaceButton(float x, float y, float width, float height, float hitScale) {
        float span = Math.min(width, height);
        if (span <= 0f) return 0;
        float maxDist = faceButtonRadius(width, height) * hitScale;
        int bestFlag = 0;
        float bestDist = Float.MAX_VALUE;
        for (int i = 0; i < FACE_FLAGS.length; i++) {
            float cx = faceButtonCenterX(i, width, height);
            float cy = faceButtonCenterY(i, width, height);
            float dist = (float) Math.hypot(x - cx, y - cy);
            if (dist <= maxDist && dist < bestDist) {
                bestDist = dist;
                bestFlag = FACE_FLAGS[i];
            }
        }
        return bestFlag;
    }

    /**
     * Maps a touch point inside the D-Pad view to an 8-way combination of
     * {@link FlashLinkGamepadState#UP_FLAG}, {@code DOWN_FLAG}, {@code LEFT_FLAG}, and {@code RIGHT_FLAG}.
     */
    static int hitTestDpad(float x, float y, float width, float height) {
        float radius = Math.min(width, height) * 0.5f;
        if (radius <= 0f) return 0;
        float dx = x - width * 0.5f;
        float dy = y - height * 0.5f;
        float dist = (float) Math.hypot(dx, dy);
        if (dist < radius * DPAD_DEADZONE_FRACTION) {
            return 0;
        }
        double angle = Math.atan2(-dy, dx);
        int sector = ((int) Math.floor((angle + Math.PI / 8.0) / (Math.PI / 4.0)) % 8 + 8) % 8;
        switch (sector) {
            case 0: return FlashLinkGamepadState.RIGHT_FLAG;
            case 1: return FlashLinkGamepadState.UP_FLAG | FlashLinkGamepadState.RIGHT_FLAG;
            case 2: return FlashLinkGamepadState.UP_FLAG;
            case 3: return FlashLinkGamepadState.UP_FLAG | FlashLinkGamepadState.LEFT_FLAG;
            case 4: return FlashLinkGamepadState.LEFT_FLAG;
            case 5: return FlashLinkGamepadState.DOWN_FLAG | FlashLinkGamepadState.LEFT_FLAG;
            case 6: return FlashLinkGamepadState.DOWN_FLAG;
            case 7: return FlashLinkGamepadState.DOWN_FLAG | FlashLinkGamepadState.RIGHT_FLAG;
            default: return 0;
        }
    }
}
