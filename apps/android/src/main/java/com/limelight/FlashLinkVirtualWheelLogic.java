// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/**
 * Pure math and state machine for the fixed virtual wheel (directional stick).
 *
 * Supports 8-way digital keyboard mapping (WASD or Arrow keys) with radial and angular
 * hysteresis to eliminate diagonal boundary jitter, plus analog left-stick output with
 * scaled radial deadzone and inverted Y-axis matching XInput/Moonlight conventions.
 */
final class FlashLinkVirtualWheelLogic {
    static final float DEFAULT_DEADZONE = 0.14f;
    static final float RELEASE_HYSTERESIS_RADIUS = 0.03f;
    static final double DIRECTION_HYSTERESIS_RAD = Math.toRadians(5.0);
    static final int STICK_MAX = 0x7FFE;

    static final int DIR_NONE = 0;
    static final int DIR_UP = 1;
    static final int DIR_DOWN = 2;
    static final int DIR_LEFT = 4;
    static final int DIR_RIGHT = 8;

    static final int VK_W = 'W';
    static final int VK_A = 'A';
    static final int VK_S = 'S';
    static final int VK_D = 'D';
    static final int VK_LEFT = FlashLinkVirtualKeyboardLayout.VK_LEFT;
    static final int VK_UP = FlashLinkVirtualKeyboardLayout.VK_UP;
    static final int VK_RIGHT = FlashLinkVirtualKeyboardLayout.VK_RIGHT;
    static final int VK_DOWN = FlashLinkVirtualKeyboardLayout.VK_DOWN;

    // 8 sectors ordered counter-clockwise starting from RIGHT (angle 0).
    private static final int[] SECTOR_MASKS = {
            DIR_RIGHT,
            DIR_UP | DIR_RIGHT,
            DIR_UP,
            DIR_UP | DIR_LEFT,
            DIR_LEFT,
            DIR_DOWN | DIR_LEFT,
            DIR_DOWN,
            DIR_DOWN | DIR_RIGHT,
    };
    private static final double SECTOR_STEP = Math.PI / 4.0;
    private static final double SECTOR_HALF = Math.PI / 8.0;

    enum MappingMode {
        WASD("WASD"),
        ARROWS("方向键"),
        LEFT_STICK("手柄左摇杆");

        final String label;

        MappingMode(String label) {
            this.label = label;
        }

        boolean isAnalog() {
            return this == LEFT_STICK;
        }

        static MappingMode parse(String name, MappingMode fallback) {
            if (name == null) return fallback;
            for (MappingMode mode : values()) {
                if (mode.name().equalsIgnoreCase(name.trim())) return mode;
            }
            return fallback;
        }
    }

    interface KeySink {
        void keyEvent(int vk, boolean down);
    }

    interface StickSink {
        void stickChanged(short x, short y);
    }

    private final KeySink keySink;
    private final StickSink stickSink;
    private final float deadzone;
    private MappingMode mode = MappingMode.WASD;

    private float knobX;
    private float knobY;
    private boolean engaged;
    private int activeSector = -1;
    private int directionMask = DIR_NONE;
    private int heldDigitalKeysMask = DIR_NONE;
    private MappingMode heldDigitalMode = MappingMode.WASD;
    private short stickX;
    private short stickY;

    FlashLinkVirtualWheelLogic(KeySink keySink, StickSink stickSink) {
        this(keySink, stickSink, DEFAULT_DEADZONE);
    }

    FlashLinkVirtualWheelLogic(KeySink keySink, StickSink stickSink, float deadzone) {
        this.keySink = keySink;
        this.stickSink = stickSink;
        this.deadzone = clamp(Float.isNaN(deadzone) ? DEFAULT_DEADZONE : deadzone, 0.02f, 0.50f);
    }

    MappingMode mode() {
        return mode;
    }

    float knobX() {
        return knobX;
    }

    float knobY() {
        return knobY;
    }

    boolean engaged() {
        return engaged;
    }

    int directionMask() {
        return directionMask;
    }

    short stickX() {
        return stickX;
    }

    short stickY() {
        return stickY;
    }

    /** Switches mapping mode, safely releasing any currently held output first. */
    void setMode(MappingMode next) {
        if (next == null || next == mode) return;
        release();
        mode = next;
    }

    /**
     * Updates wheel position from normalized view-space offsets where +x is right and +y is down.
     * Coordinates outside the unit circle are clamped radially.
     */
    void update(float normX, float normY) {
        if (!Float.isFinite(normX) || !Float.isFinite(normY)) {
            normX = 0f;
            normY = 0f;
        }
        float radius = (float) Math.hypot(normX, normY);
        float clampedX = normX;
        float clampedY = normY;
        if (radius > 1f) {
            clampedX /= radius;
            clampedY /= radius;
            radius = 1f;
        }
        engaged = true;
        knobX = clampedX;
        knobY = clampedY;

        if (mode.isAnalog()) {
            updateAnalog(clampedX, clampedY, radius);
        } else {
            updateDigital(clampedX, clampedY, radius);
        }
    }

    /** Releases thumb contact, centering visual knob and zeroing all host inputs. */
    void release() {
        engaged = false;
        knobX = 0f;
        knobY = 0f;
        activeSector = -1;
        directionMask = DIR_NONE;
        releaseDigitalKeys();
        emitStick((short) 0, (short) 0);
    }

    /** True when the wheel is currently holding the given Windows virtual key on the host. */
    boolean holdsVirtualKey(int vk) {
        if (heldDigitalKeysMask == DIR_NONE) return false;
        int bit = directionBitForVk(vk, heldDigitalMode);
        return bit != DIR_NONE && (heldDigitalKeysMask & bit) != 0;
    }

    /** Converts view-space normalized offset into a scaled-deadzone analog stick value. */
    static short[] toAnalogStick(float normX, float normY, float deadzone) {
        if (!Float.isFinite(normX) || !Float.isFinite(normY)) {
            return new short[]{0, 0};
        }
        float d = clamp(Float.isNaN(deadzone) ? DEFAULT_DEADZONE : deadzone, 0.02f, 0.50f);
        float r = (float) Math.hypot(normX, normY);
        if (r <= d) {
            return new short[]{0, 0};
        }
        float clampedR = Math.min(1f, r);
        float scaled = (clampedR - d) / (1f - d);
        float ux = normX / r;
        float uy = normY / r;
        int sx = Math.round(ux * scaled * STICK_MAX);
        // Android view coordinates grow downward; XInput/Moonlight stick Y grows upward.
        int sy = Math.round(-uy * scaled * STICK_MAX);
        return new short[]{
                (short) Math.max(-STICK_MAX, Math.min(STICK_MAX, sx)),
                (short) Math.max(-STICK_MAX, Math.min(STICK_MAX, sy))
        };
    }

    private void updateAnalog(float x, float y, float radius) {
        releaseDigitalKeys();
        short[] stick = toAnalogStick(x, y, deadzone);
        // Track approximate 8-way direction for visual sector feedback only.
        if (radius >= deadzone) {
            activeSector = resolveSector(x, y, activeSector);
            directionMask = SECTOR_MASKS[activeSector];
        } else {
            activeSector = -1;
            directionMask = DIR_NONE;
        }
        emitStick(stick[0], stick[1]);
    }

    private void updateDigital(float x, float y, float radius) {
        emitStick((short) 0, (short) 0);
        float releaseThreshold = Math.max(0.01f, deadzone - RELEASE_HYSTERESIS_RADIUS);
        if (directionMask == DIR_NONE) {
            if (radius < deadzone) {
                return;
            }
        } else if (radius < releaseThreshold) {
            activeSector = -1;
            directionMask = DIR_NONE;
            applyDigitalMask(DIR_NONE);
            return;
        }
        activeSector = resolveSector(x, y, activeSector);
        directionMask = SECTOR_MASKS[activeSector];
        applyDigitalMask(directionMask);
    }

    private static int resolveSector(float x, float y, int previousSector) {
        // Angle in standard math orientation: 0 = right, +PI/2 = up (-y), -PI/2 = down (+y).
        double angle = Math.atan2(-y, x);
        if (previousSector >= 0) {
            double center = sectorCenter(previousSector);
            if (angularDistance(angle, center) <= SECTOR_HALF + DIRECTION_HYSTERESIS_RAD) {
                return previousSector;
            }
        }
        int raw = (int) Math.floor((angle + SECTOR_HALF) / SECTOR_STEP);
        return ((raw % 8) + 8) % 8;
    }

    private static double sectorCenter(int sector) {
        double angle = sector * SECTOR_STEP;
        return angle > Math.PI ? angle - 2.0 * Math.PI : angle;
    }

    private static double angularDistance(double a, double b) {
        double diff = Math.abs(a - b) % (2.0 * Math.PI);
        return diff > Math.PI ? 2.0 * Math.PI - diff : diff;
    }

    private void applyDigitalMask(int targetMask) {
        if (heldDigitalKeysMask != DIR_NONE && heldDigitalMode != mode) {
            releaseDigitalKeys();
        }
        int previous = heldDigitalKeysMask;
        if (previous == targetMask) return;

        // Release dropped directions first so opposite keys are never simultaneously pressed.
        int toRelease = previous & ~targetMask;
        emitDigitalBits(toRelease, false, mode);
        int toPress = targetMask & ~previous;
        emitDigitalBits(toPress, true, mode);

        heldDigitalKeysMask = targetMask;
        heldDigitalMode = mode;
    }

    private void releaseDigitalKeys() {
        if (heldDigitalKeysMask == DIR_NONE) return;
        int toRelease = heldDigitalKeysMask;
        MappingMode releaseMode = heldDigitalMode;
        heldDigitalKeysMask = DIR_NONE;
        emitDigitalBits(toRelease, false, releaseMode);
    }

    private void emitDigitalBits(int mask, boolean down, MappingMode mappingMode) {
        if (mask == DIR_NONE || keySink == null) return;
        if ((mask & DIR_UP) != 0) keySink.keyEvent(vkForDirection(DIR_UP, mappingMode), down);
        if ((mask & DIR_DOWN) != 0) keySink.keyEvent(vkForDirection(DIR_DOWN, mappingMode), down);
        if ((mask & DIR_LEFT) != 0) keySink.keyEvent(vkForDirection(DIR_LEFT, mappingMode), down);
        if ((mask & DIR_RIGHT) != 0) keySink.keyEvent(vkForDirection(DIR_RIGHT, mappingMode), down);
    }

    private void emitStick(short nextX, short nextY) {
        if (stickX == nextX && stickY == nextY) return;
        stickX = nextX;
        stickY = nextY;
        if (stickSink != null) {
            stickSink.stickChanged(nextX, nextY);
        }
    }

    static int vkForDirection(int directionBit, MappingMode mappingMode) {
        boolean arrows = mappingMode == MappingMode.ARROWS;
        switch (directionBit) {
            case DIR_UP: return arrows ? VK_UP : VK_W;
            case DIR_DOWN: return arrows ? VK_DOWN : VK_S;
            case DIR_LEFT: return arrows ? VK_LEFT : VK_A;
            case DIR_RIGHT: return arrows ? VK_RIGHT : VK_D;
            default: return FlashLinkVirtualKeyboardLayout.VK_NONE;
        }
    }

    private static int directionBitForVk(int vk, MappingMode mappingMode) {
        if (mappingMode == MappingMode.ARROWS) {
            if (vk == VK_UP) return DIR_UP;
            if (vk == VK_DOWN) return DIR_DOWN;
            if (vk == VK_LEFT) return DIR_LEFT;
            if (vk == VK_RIGHT) return DIR_RIGHT;
            return DIR_NONE;
        }
        if (mappingMode == MappingMode.WASD) {
            if (vk == VK_W) return DIR_UP;
            if (vk == VK_S) return DIR_DOWN;
            if (vk == VK_A) return DIR_LEFT;
            if (vk == VK_D) return DIR_RIGHT;
        }
        return DIR_NONE;
    }

    private static float clamp(float value, float min, float max) {
        return Math.max(min, Math.min(max, value));
    }
}
