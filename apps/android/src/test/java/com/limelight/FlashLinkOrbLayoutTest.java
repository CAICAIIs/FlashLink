// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkOrbLayoutTest {
    public static void main(String[] args) {
        // Restore the release point, including for migrated left/right anchors.
        for (int x : new int[]{0, 19, 149, 417, 951}) {
            float saved = FlashLinkOrbLayout.fraction(x, 951, 1f);
            assert FlashLinkOrbLayout.offset(saved, 951) == x;
        }
        // Rotate a 640 x 320 safe area after dropping the 48px orb a quarter across and halfway down.
        float savedX = FlashLinkOrbLayout.fraction(148, 640 - 48, 1f);
        float savedY = FlashLinkOrbLayout.fraction(136, 320 - 48, 0.35f);
        assert FlashLinkOrbLayout.offset(savedX, 320 - 48) == 68;
        assert FlashLinkOrbLayout.offset(savedY, 640 - 48) == 296;
        assert FlashLinkOrbLayout.fraction(0, 0, 0.25f) == 0.25f;

        // At the center of a landscape display the panel can still use its full height beside the orb.
        FlashLinkOrbLayout wide = new FlashLinkOrbLayout(1000, 400, 476, 176, 48, 4, 240, 302);
        assert wide.left == 528 && wide.width == 302;
        assert wide.maxHeight == 400 && wide.top(360) == 20;
        FlashLinkOrbLayout landscapePhone = new FlashLinkOrbLayout(640, 320, 296, 136, 48, 4, 240, 302);
        assert landscapePhone.width == 292 && landscapePhone.maxHeight == 320;

        // A center anchor on a phone places the scrollable sheet below or above the orb.
        FlashLinkOrbLayout below = new FlashLinkOrbLayout(320, 640, 136, 254, 48, 4, 240, 302);
        assert below.left == 9 && below.width == 302;
        assert below.maxHeight == 334 && below.top(220) == 306;
        FlashLinkOrbLayout above = new FlashLinkOrbLayout(320, 640, 136, 400, 48, 4, 240, 302);
        assert above.maxHeight == 396 && above.top(220) == 176;

        // Corners and intermediate positions, including short landscape windows.
        for (int[] window : new int[][]{{320, 640}, {640, 320}, {300, 108}}) {
            for (float x : new float[]{0f, 0.15f, 0.5f, 0.8f, 1f}) {
                for (float y : new float[]{0f, 0.5f, 1f}) {
                    int orbX = FlashLinkOrbLayout.offset(x, window[0] - 48);
                    int orbY = FlashLinkOrbLayout.offset(y, window[1] - 48);
                    FlashLinkOrbLayout panel = new FlashLinkOrbLayout(window[0], window[1],
                            orbX, orbY, 48, 4, 240, 302);
                    int top = panel.top(panel.maxHeight);
                    int right = panel.left + panel.width, bottom = top + panel.maxHeight;
                    assert panel.left >= 0 && right <= window[0] && top >= 0 && bottom <= window[1];
                    assert right <= orbX || panel.left >= orbX + 48 || bottom <= orbY || top >= orbY + 48;
                }
            }
        }
    }
}
