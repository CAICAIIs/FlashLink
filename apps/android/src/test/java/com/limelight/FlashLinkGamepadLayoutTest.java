// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkGamepadLayoutTest {
    public static void main(String[] args) {
        testPresetsAndHostGamepadDetection();
        testEncodeDecodeRoundTrip();
        testLegacyV1UpgradeAndClamping();
        testDefaultFullLayoutNeverOverlaps();
    }

    private static void testPresetsAndHostGamepadDetection() {
        FlashLinkGamepadLayout.Profile profile = new FlashLinkGamepadLayout.Profile();
        assert profile.preset == FlashLinkGamepadLayout.Preset.OFF;
        assert !profile.hasVisibleElement();
        assert !profile.usesHostGamepad();

        // Wheel-only defaults to WASD and does not require host gamepad driver.
        profile.applyPreset(FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
        assert profile.hasVisibleElement();
        assert profile.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.WASD;
        assert profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).visible;
        assert !profile.element(FlashLinkGamepadLayout.ElementId.FACE_BUTTONS).visible;
        assert !profile.usesHostGamepad();

        // Switching wheel to LEFT_STICK activates host gamepad requirement.
        profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
        assert profile.usesHostGamepad();

        // Entering COMPACT automatically aligns the wheel to LEFT_STICK for unified gamepad input.
        profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.WASD;
        profile.applyPreset(FlashLinkGamepadLayout.Preset.COMPACT);
        assert profile.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
        assert profile.usesHostGamepad();
        assert profile.element(FlashLinkGamepadLayout.ElementId.FACE_BUTTONS).visible;
        assert profile.element(FlashLinkGamepadLayout.ElementId.LB).visible;
        assert profile.element(FlashLinkGamepadLayout.ElementId.RT).visible;
        assert !profile.element(FlashLinkGamepadLayout.ElementId.RIGHT_STICK).visible;
        assert !profile.element(FlashLinkGamepadLayout.ElementId.DPAD).visible;

        // Custom positions and manual wheelMode overrides survive switching between COMPACT and FULL.
        profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.ARROWS;
        profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).x = 0.15f;
        profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).scale = 1.30f;
        profile.applyPreset(FlashLinkGamepadLayout.Preset.FULL);
        assert profile.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.ARROWS;
        assert Math.abs(profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).x - 0.15f) < 1e-4f;
        assert Math.abs(profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).scale - 1.30f) < 1e-4f;
        assert profile.element(FlashLinkGamepadLayout.ElementId.RIGHT_STICK).visible;
        assert profile.element(FlashLinkGamepadLayout.ElementId.DPAD).visible;
        assert profile.element(FlashLinkGamepadLayout.ElementId.L3).visible;

        // Switching back from a gamepad preset to WHEEL_ONLY restores WASD.
        profile.applyPreset(FlashLinkGamepadLayout.Preset.WHEEL_ONLY);
        assert profile.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.WASD;
        assert !profile.usesHostGamepad();

        // Per-element hiding and restoration.
        profile.applyPreset(FlashLinkGamepadLayout.Preset.FULL);
        profile.element(FlashLinkGamepadLayout.ElementId.L3).visible = false;
        profile.element(FlashLinkGamepadLayout.ElementId.R3).visible = false;
        assert profile.hiddenCountForCurrentPreset() == 2;
        profile.showAllForCurrentPreset();
        assert profile.hiddenCountForCurrentPreset() == 0;

        // Reset restores defaults for active preset.
        profile.opacity = 0.35f;
        profile.resetLayout();
        assert Math.abs(profile.opacity - FlashLinkGamepadLayout.DEFAULT_OPACITY) < 1e-4f;
        assert Math.abs(profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).x
                - FlashLinkGamepadLayout.ElementId.WHEEL.defaultX) < 1e-4f;
    }

    private static void testEncodeDecodeRoundTrip() {
        FlashLinkGamepadLayout.Profile profile = new FlashLinkGamepadLayout.Profile();
        profile.applyPreset(FlashLinkGamepadLayout.Preset.COMPACT);
        profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.ARROWS;
        profile.opacity = 0.55f;
        profile.globalScale = 1.15f;
        profile.hapticEnabled = false;
        profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).x = 0.12f;
        profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).y = 0.77f;
        profile.element(FlashLinkGamepadLayout.ElementId.WHEEL).scale = 1.25f;
        profile.element(FlashLinkGamepadLayout.ElementId.LB).visible = false;

        String encoded = FlashLinkGamepadLayout.encode(profile);
        assert encoded.startsWith("v2|");
        FlashLinkGamepadLayout.Profile decoded = FlashLinkGamepadLayout.decode(encoded);
        assert decoded.preset == FlashLinkGamepadLayout.Preset.COMPACT;
        assert decoded.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.ARROWS;
        assert Math.abs(decoded.opacity - 0.55f) < 1e-3f;
        assert Math.abs(decoded.globalScale - 1.15f) < 1e-3f;
        assert !decoded.hapticEnabled;
        assert Math.abs(decoded.element(FlashLinkGamepadLayout.ElementId.WHEEL).x - 0.12f) < 1e-3f;
        assert Math.abs(decoded.element(FlashLinkGamepadLayout.ElementId.WHEEL).y - 0.77f) < 1e-3f;
        assert Math.abs(decoded.element(FlashLinkGamepadLayout.ElementId.WHEEL).scale - 1.25f) < 1e-3f;
        assert !decoded.element(FlashLinkGamepadLayout.ElementId.LB).visible;
        assert decoded.element(FlashLinkGamepadLayout.ElementId.FACE_BUTTONS).visible;
    }

    private static void testLegacyV1UpgradeAndClamping() {
        FlashLinkGamepadLayout.Profile empty = FlashLinkGamepadLayout.decode("");
        assert empty.preset == FlashLinkGamepadLayout.Preset.OFF;

        FlashLinkGamepadLayout.Profile badVersion = FlashLinkGamepadLayout.decode("v99|FULL|WASD|0.5|1|1|");
        assert badVersion.preset == FlashLinkGamepadLayout.Preset.OFF;

        // Legacy v1 preserves preset, mode, opacity, scale, haptic while upgrading positions to v2 defaults.
        FlashLinkGamepadLayout.Profile upgraded = FlashLinkGamepadLayout.decode(
                "v1|FULL|LEFT_STICK|0.60|1.10|0|WHEEL,0.06,0.80,1.0,1;DPAD,0.25,0.86,1.0,1");
        assert upgraded.preset == FlashLinkGamepadLayout.Preset.FULL;
        assert upgraded.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
        assert Math.abs(upgraded.opacity - 0.60f) < 1e-3f;
        assert Math.abs(upgraded.globalScale - 1.10f) < 1e-3f;
        assert !upgraded.hapticEnabled;
        assert Math.abs(upgraded.element(FlashLinkGamepadLayout.ElementId.DPAD).x
                - FlashLinkGamepadLayout.ElementId.DPAD.defaultX) < 1e-4f;

        FlashLinkGamepadLayout.Profile clamped = FlashLinkGamepadLayout.decode(
                "v2|FULL|LEFT_STICK|9.9|-3.0|1|WHEEL,5.0,-1.0,9.0,1;UNKNOWN,0,0,1,1;BAD_REC");
        assert clamped.preset == FlashLinkGamepadLayout.Preset.FULL;
        assert clamped.wheelMode == FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
        assert clamped.opacity == FlashLinkGamepadLayout.MAX_OPACITY;
        assert clamped.globalScale == FlashLinkGamepadLayout.MIN_GLOBAL_SCALE;
        assert clamped.element(FlashLinkGamepadLayout.ElementId.WHEEL).x == 1.0f;
        assert clamped.element(FlashLinkGamepadLayout.ElementId.WHEEL).y == 0.0f;
        assert clamped.element(FlashLinkGamepadLayout.ElementId.WHEEL).scale
                == FlashLinkGamepadLayout.MAX_ELEMENT_SCALE;
    }

    private static void testDefaultFullLayoutNeverOverlaps() {
        int[][] viewports = {
                {640, 360},  // Compact 16:9 landscape phone
                {800, 360},  // Modern 20:9 landscape phone
                {844, 390},  // Large flagship landscape phone
                {1100, 680}, // Landscape tablet
        };
        FlashLinkGamepadLayout.ElementId[] ids = FlashLinkGamepadLayout.ElementId.values();
        for (int[] vp : viewports) {
            int safeW = vp[0];
            int safeH = vp[1];
            float scale = FlashLinkGamepadLayout.responsiveScale(safeW, safeH);
            int[][] rects = new int[ids.length][4];
            for (int i = 0; i < ids.length; i++) {
                FlashLinkGamepadLayout.ElementId id = ids[i];
                int w = Math.round(id.baseWidthDp * scale);
                int h = Math.round(id.baseHeightDp * scale);
                int x = FlashLinkVirtualKeyboardGeometry.coordinate(0, safeW, w, id.defaultX);
                int y = FlashLinkVirtualKeyboardGeometry.coordinate(0, safeH, h, id.defaultY);
                assert x >= 0 && y >= 0 && x + w <= safeW && y + h <= safeH
                        : id + " out of bounds on " + safeW + "x" + safeH;
                rects[i] = new int[]{x, y, x + w, y + h};
            }
            for (int i = 0; i < ids.length; i++) {
                for (int j = i + 1; j < ids.length; j++) {
                    boolean overlaps = rects[i][0] < rects[j][2] && rects[i][2] > rects[j][0]
                            && rects[i][1] < rects[j][3] && rects[i][3] > rects[j][1];
                    assert !overlaps
                            : ids[i] + " overlaps " + ids[j] + " on " + safeW + "x" + safeH;
                }
            }
        }
    }
}
