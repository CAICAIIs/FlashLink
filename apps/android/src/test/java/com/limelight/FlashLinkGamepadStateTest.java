// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.List;

public final class FlashLinkGamepadStateTest {
    public static void main(String[] args) {
        List<String> packets = new ArrayList<>();
        FlashLinkGamepadState state = new FlashLinkGamepadState(
                (buttons, lx, ly, rx, ry, lt, rt) ->
                        packets.add(buttons + ":" + lx + "," + ly + ":" + rx + "," + ry + ":"
                                + (lt & 0xFF) + "," + (rt & 0xFF)));

        // Untouched state should not emit neutral packets.
        state.releaseAll();
        assert packets.isEmpty();

        // Multi-source buttons compose with bitwise OR and stay active until all sources release.
        state.setSourceButtons(1, FlashLinkGamepadState.A_FLAG);
        assert packets.size() == 1 && state.buttons() == FlashLinkGamepadState.A_FLAG;

        // Duplicate update suppressed by dirty check.
        state.setSourceButtons(1, FlashLinkGamepadState.A_FLAG);
        assert packets.size() == 1;

        state.setSourceButtons(2, FlashLinkGamepadState.A_FLAG | FlashLinkGamepadState.RB_FLAG);
        assert state.buttons() == (FlashLinkGamepadState.A_FLAG | FlashLinkGamepadState.RB_FLAG);
        assert packets.size() == 2;

        // Releasing source 1 keeps A held via source 2.
        state.setSourceButtons(1, 0);
        assert state.buttons() == (FlashLinkGamepadState.A_FLAG | FlashLinkGamepadState.RB_FLAG);
        assert packets.size() == 2;

        // Triggers and sticks update independently.
        state.setLeftStick((short) 12000, (short) -24000);
        state.setRightStick((short) -5000, (short) 30000);
        state.setLeftTrigger(true);
        state.setRightTriggerValue(180);
        assert (state.leftTrigger() & 0xFF) == 255;
        assert (state.rightTrigger() & 0xFF) == 180;
        assert state.leftStickX() == 12000 && state.leftStickY() == -24000;
        assert state.rightStickX() == -5000 && state.rightStickY() == 30000;

        // releaseAll zeroes everything in one neutral packet.
        packets.clear();
        state.releaseAll();
        assert state.isNeutral();
        assert packets.size() == 1 && packets.get(0).equals("0:0,0:0,0:0,0");

        // Second releaseAll while already neutral sends nothing.
        state.releaseAll();
        assert packets.size() == 1;
    }
}
