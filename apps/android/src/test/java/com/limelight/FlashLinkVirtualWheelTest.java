// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

public final class FlashLinkVirtualWheelTest {
    public static void main(String[] args) {
        testWasdEightDirectionsAndDiffEmission();
        testDirectionBoundaryHysteresis();
        testArrowsModeAndModeSwitching();
        testAnalogLeftStickDeadzoneAndScaling();
        testInvalidAndOversizedInputs();
    }

    private static void testWasdEightDirectionsAndDiffEmission() {
        List<String> keys = new ArrayList<>();
        List<String> sticks = new ArrayList<>();
        FlashLinkVirtualWheelLogic wheel = new FlashLinkVirtualWheelLogic(
                (vk, down) -> keys.add((down ? "+" : "-") + (char) vk),
                (x, y) -> sticks.add(x + "," + y));

        // Inside deadzone produces no key events.
        wheel.update(0.05f, -0.05f);
        assert keys.isEmpty();
        assert !wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_W);

        // Straight up -> W down.
        wheel.update(0f, -0.8f);
        assert keys.equals(Arrays.asList("+W"));
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_W);
        assert wheel.directionMask() == FlashLinkVirtualWheelLogic.DIR_UP;

        // Slide smoothly to up-right -> only D down (W stays held, never released).
        keys.clear();
        wheel.update(0.7f, -0.7f);
        assert keys.equals(Arrays.asList("+D"));
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_W);
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_D);

        // Slide to right -> only W up (D stays held).
        keys.clear();
        wheel.update(0.9f, 0f);
        assert keys.equals(Arrays.asList("-W"));
        assert !wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_W);
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_D);

        // Jump straight to opposite left -> D up MUST precede A down.
        keys.clear();
        wheel.update(-0.9f, 0f);
        assert keys.equals(Arrays.asList("-D", "+A"));
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_A);

        // Down-left diagonal -> S down while A remains held.
        keys.clear();
        wheel.update(-0.7f, 0.7f);
        assert keys.equals(Arrays.asList("+S"));
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_A);
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_S);

        // Release -> both S and A released, knob centered.
        keys.clear();
        wheel.release();
        assert keys.equals(Arrays.asList("-S", "-A"));
        assert !wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_A);
        assert !wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_S);
        assert !wheel.engaged() && wheel.knobX() == 0f && wheel.knobY() == 0f;
        assert sticks.isEmpty();
    }

    private static void testDirectionBoundaryHysteresis() {
        List<String> keys = new ArrayList<>();
        FlashLinkVirtualWheelLogic wheel = new FlashLinkVirtualWheelLogic(
                (vk, down) -> keys.add((down ? "+" : "-") + (char) vk),
                null);

        // Enter UP (90 deg).
        wheel.update(0f, -0.8f);
        assert keys.equals(Arrays.asList("+W"));
        keys.clear();

        // Hover just past 67.5 deg (at 65 deg -> 2.5 deg past boundary, within 5 deg hysteresis).
        double angle65 = Math.toRadians(65.0);
        wheel.update((float) Math.cos(angle65) * 0.8f, (float) -Math.sin(angle65) * 0.8f);
        assert keys.isEmpty() : "Should resist boundary chatter within hysteresis band: " + keys;

        // Move clearly past hysteresis band to 58 deg -> switches to UP+RIGHT.
        double angle58 = Math.toRadians(58.0);
        wheel.update((float) Math.cos(angle58) * 0.8f, (float) -Math.sin(angle58) * 0.8f);
        assert keys.equals(Arrays.asList("+D"));
        keys.clear();

        // Jitter back to 70 deg (2.5 deg past 67.5 deg toward UP) -> stays UP+RIGHT.
        double angle70 = Math.toRadians(70.0);
        wheel.update((float) Math.cos(angle70) * 0.8f, (float) -Math.sin(angle70) * 0.8f);
        assert keys.isEmpty() : "Should resist switching back within hysteresis band: " + keys;

        // Move inside radial hysteresis band (0.125 > releaseThreshold 0.11) -> stays held.
        wheel.update((float) Math.cos(angle70) * 0.125f, (float) -Math.sin(angle70) * 0.125f);
        assert keys.isEmpty();

        // Drop below release threshold (0.09 < 0.11) -> releases both.
        wheel.update(0.05f, -0.05f);
        assert keys.equals(Arrays.asList("-W", "-D"));
    }

    private static void testArrowsModeAndModeSwitching() {
        List<String> keys = new ArrayList<>();
        List<String> sticks = new ArrayList<>();
        FlashLinkVirtualWheelLogic wheel = new FlashLinkVirtualWheelLogic(
                (vk, down) -> keys.add((down ? "+" : "-") + vk),
                (x, y) -> sticks.add(x + "," + y));

        wheel.setMode(FlashLinkVirtualWheelLogic.MappingMode.ARROWS);
        wheel.update(0f, 0.9f);
        assert keys.equals(Arrays.asList("+" + FlashLinkVirtualWheelLogic.VK_DOWN));
        assert wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_DOWN);

        // Switching to LEFT_STICK must release the held arrow key first.
        keys.clear();
        wheel.setMode(FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK);
        assert keys.equals(Arrays.asList("-" + FlashLinkVirtualWheelLogic.VK_DOWN));
        assert !wheel.holdsVirtualKey(FlashLinkVirtualWheelLogic.VK_DOWN);

        // Push up-right in analog mode, then switch back to WASD -> stick must zero out.
        wheel.update(0.6f, -0.8f);
        assert sticks.size() == 1;
        assert wheel.stickX() > 0 && wheel.stickY() > 0;

        sticks.clear();
        wheel.setMode(FlashLinkVirtualWheelLogic.MappingMode.WASD);
        assert sticks.equals(Arrays.asList("0,0"));
        assert wheel.stickX() == 0 && wheel.stickY() == 0;
    }

    private static void testAnalogLeftStickDeadzoneAndScaling() {
        List<String> sticks = new ArrayList<>();
        FlashLinkVirtualWheelLogic wheel = new FlashLinkVirtualWheelLogic(
                null,
                (x, y) -> sticks.add(x + "," + y),
                0.20f);
        wheel.setMode(FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK);

        // Inside deadzone -> stays neutral, no spurious packet.
        wheel.update(0.15f, -0.10f);
        assert sticks.isEmpty();
        assert wheel.stickX() == 0 && wheel.stickY() == 0;

        // Halfway between deadzone (0.20) and rim (1.0) -> r = 0.60 -> scaled = 0.50 -> ~16383.
        wheel.update(0f, -0.60f);
        assert sticks.size() == 1;
        assert wheel.stickX() == 0;
        assert Math.abs(wheel.stickY() - (FlashLinkVirtualWheelLogic.STICK_MAX / 2)) <= 2;

        // Full push right -> +STICK_MAX.
        wheel.update(1.5f, 0f);
        assert wheel.stickX() == FlashLinkVirtualWheelLogic.STICK_MAX;
        assert wheel.stickY() == 0;
        assert Math.abs(wheel.knobX() - 1f) < 1e-4f && wheel.knobY() == 0f;

        // Identical clamped push -> dirty check suppresses duplicate packet.
        int countBefore = sticks.size();
        wheel.update(2.0f, 0f);
        assert sticks.size() == countBefore;

        // Full push down -> negative Y.
        wheel.update(0f, 1.0f);
        assert wheel.stickX() == 0 && wheel.stickY() == -FlashLinkVirtualWheelLogic.STICK_MAX;

        // Release -> zeroes stick once.
        sticks.clear();
        wheel.release();
        assert sticks.equals(Arrays.asList("0,0"));
        wheel.release();
        assert sticks.equals(Arrays.asList("0,0"));
    }

    private static void testInvalidAndOversizedInputs() {
        FlashLinkVirtualWheelLogic wheel = new FlashLinkVirtualWheelLogic(null, null);
        wheel.setMode(FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK);
        wheel.update(Float.NaN, Float.POSITIVE_INFINITY);
        assert wheel.knobX() == 0f && wheel.knobY() == 0f;
        assert wheel.stickX() == 0 && wheel.stickY() == 0;
        wheel.update(3f, 4f);
        assert Math.abs(Math.hypot(wheel.knobX(), wheel.knobY()) - 1f) < 1e-4f;
    }
}
