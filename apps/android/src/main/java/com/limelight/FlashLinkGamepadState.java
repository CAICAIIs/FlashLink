// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.HashMap;
import java.util.Map;

/**
 * Pure virtual gamepad input aggregator with multi-source button composition and dirty checking.
 *
 * Keeps bitmask constants aligned with Moonlight's {@code ControllerPacket} without taking any
 * Android or JNI dependencies, so every transition is unit-testable on the JVM.
 */
final class FlashLinkGamepadState {
    // Bitmask constants matching com.limelight.nvstream.input.ControllerPacket.
    static final int UP_FLAG = 0x0001;
    static final int DOWN_FLAG = 0x0002;
    static final int LEFT_FLAG = 0x0004;
    static final int RIGHT_FLAG = 0x0008;
    static final int PLAY_FLAG = 0x0010;
    static final int BACK_FLAG = 0x0020;
    static final int LS_CLK_FLAG = 0x0040;
    static final int RS_CLK_FLAG = 0x0080;
    static final int LB_FLAG = 0x0100;
    static final int RB_FLAG = 0x0200;
    static final int SPECIAL_BUTTON_FLAG = 0x0400;
    static final int A_FLAG = 0x1000;
    static final int B_FLAG = 0x2000;
    static final int X_FLAG = 0x4000;
    static final int Y_FLAG = 0x8000;

    interface Output {
        void sendGamepadState(int buttonFlags,
                              short leftStickX, short leftStickY,
                              short rightStickX, short rightStickY,
                              byte leftTrigger, byte rightTrigger);
    }

    private final Output output;
    private final Map<Integer, Integer> buttonSources = new HashMap<>();

    private int buttons;
    private short leftStickX;
    private short leftStickY;
    private short rightStickX;
    private short rightStickY;
    private byte leftTrigger;
    private byte rightTrigger;

    private boolean hasSentPacket;
    private int sentButtons;
    private short sentLeftX;
    private short sentLeftY;
    private short sentRightX;
    private short sentRightY;
    private byte sentLeftTrigger;
    private byte sentRightTrigger;

    FlashLinkGamepadState(Output output) {
        this.output = output;
    }

    /** Updates the button bitmask contributed by an independent control source (e.g. a view or pointer). */
    void setSourceButtons(int sourceId, int flags) {
        if (flags == 0) {
            buttonSources.remove(sourceId);
        } else {
            buttonSources.put(sourceId, flags);
        }
        recomputeButtons();
        flushIfChanged();
    }

    void setLeftStick(short x, short y) {
        leftStickX = x;
        leftStickY = y;
        flushIfChanged();
    }

    void setRightStick(short x, short y) {
        rightStickX = x;
        rightStickY = y;
        flushIfChanged();
    }

    void setLeftTrigger(boolean pressed) {
        setLeftTriggerValue(pressed ? 255 : 0);
    }

    void setRightTrigger(boolean pressed) {
        setRightTriggerValue(pressed ? 255 : 0);
    }

    void setLeftTriggerValue(int value) {
        leftTrigger = (byte) Math.max(0, Math.min(255, value));
        flushIfChanged();
    }

    void setRightTriggerValue(int value) {
        rightTrigger = (byte) Math.max(0, Math.min(255, value));
        flushIfChanged();
    }

    int buttons() { return buttons; }
    short leftStickX() { return leftStickX; }
    short leftStickY() { return leftStickY; }
    short rightStickX() { return rightStickX; }
    short rightStickY() { return rightStickY; }
    byte leftTrigger() { return leftTrigger; }
    byte rightTrigger() { return rightTrigger; }

    boolean isNeutral() {
        return buttons == 0
                && leftStickX == 0 && leftStickY == 0
                && rightStickX == 0 && rightStickY == 0
                && leftTrigger == 0 && rightTrigger == 0;
    }

    /**
     * Resets every input to neutral. Only transmits a neutral packet if the last transmitted
     * packet was non-neutral, so untouched virtual gamepads never advertise a controller to the host.
     */
    void releaseAll() {
        buttonSources.clear();
        buttons = 0;
        leftStickX = 0;
        leftStickY = 0;
        rightStickX = 0;
        rightStickY = 0;
        leftTrigger = 0;
        rightTrigger = 0;
        if (hasSentPacket && !lastSentNeutral()) {
            emit();
        }
    }

    private void recomputeButtons() {
        int combined = 0;
        for (int mask : buttonSources.values()) {
            combined |= mask;
        }
        buttons = combined;
    }

    private boolean lastSentNeutral() {
        return sentButtons == 0
                && sentLeftX == 0 && sentLeftY == 0
                && sentRightX == 0 && sentRightY == 0
                && sentLeftTrigger == 0 && sentRightTrigger == 0;
    }

    private void flushIfChanged() {
        if (!hasSentPacket && isNeutral()) {
            return;
        }
        if (hasSentPacket
                && buttons == sentButtons
                && leftStickX == sentLeftX
                && leftStickY == sentLeftY
                && rightStickX == sentRightX
                && rightStickY == sentRightY
                && leftTrigger == sentLeftTrigger
                && rightTrigger == sentRightTrigger) {
            return;
        }
        emit();
    }

    private void emit() {
        hasSentPacket = true;
        sentButtons = buttons;
        sentLeftX = leftStickX;
        sentLeftY = leftStickY;
        sentRightX = rightStickX;
        sentRightY = rightStickY;
        sentLeftTrigger = leftTrigger;
        sentRightTrigger = rightTrigger;
        if (output != null) {
            output.sendGamepadState(buttons, leftStickX, leftStickY,
                    rightStickX, rightStickY, leftTrigger, rightTrigger);
        }
    }
}
