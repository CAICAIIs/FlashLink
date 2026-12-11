// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkGamepadControlsGeometryTest {
    public static void main(String[] args) {
        testFaceButtonDiamondHits();
        testDpadEightWayHits();
    }

    private static void testFaceButtonDiamondHits() {
        float w = 200f, h = 200f;
        // Direct hits on each of the four diamond centers.
        for (int i = 0; i < FlashLinkGamepadControlsGeometry.FACE_FLAGS.length; i++) {
            float cx = FlashLinkGamepadControlsGeometry.faceButtonCenterX(i, w, h);
            float cy = FlashLinkGamepadControlsGeometry.faceButtonCenterY(i, w, h);
            int hit = FlashLinkGamepadControlsGeometry.hitTestFaceButton(cx, cy, w, h, 1.0f);
            assert hit == FlashLinkGamepadControlsGeometry.FACE_FLAGS[i];
        }
        // Center gap and outer corners pass through (hit == 0).
        assert FlashLinkGamepadControlsGeometry.hitTestFaceButton(100f, 100f, w, h, 1.0f) == 0;
        assert FlashLinkGamepadControlsGeometry.hitTestFaceButton(5f, 5f, w, h, 1.15f) == 0;
        assert FlashLinkGamepadControlsGeometry.hitTestFaceButton(195f, 195f, w, h, 1.15f) == 0;
    }

    private static void testDpadEightWayHits() {
        float w = 200f, h = 200f;
        // Center deadzone produces 0.
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(100f, 100f, w, h) == 0;
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(110f, 100f, w, h) == 0;

        // Cardinal directions.
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(100f, 20f, w, h) == FlashLinkGamepadState.UP_FLAG;
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(100f, 180f, w, h) == FlashLinkGamepadState.DOWN_FLAG;
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(20f, 100f, w, h) == FlashLinkGamepadState.LEFT_FLAG;
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(180f, 100f, w, h) == FlashLinkGamepadState.RIGHT_FLAG;

        // Four diagonals.
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(160f, 40f, w, h)
                == (FlashLinkGamepadState.UP_FLAG | FlashLinkGamepadState.RIGHT_FLAG);
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(40f, 40f, w, h)
                == (FlashLinkGamepadState.UP_FLAG | FlashLinkGamepadState.LEFT_FLAG);
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(160f, 160f, w, h)
                == (FlashLinkGamepadState.DOWN_FLAG | FlashLinkGamepadState.RIGHT_FLAG);
        assert FlashLinkGamepadControlsGeometry.hitTestDpad(40f, 160f, w, h)
                == (FlashLinkGamepadState.DOWN_FLAG | FlashLinkGamepadState.LEFT_FLAG);
    }
}
