// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.Arrays;

public final class FlashLinkSettingsLayoutTest {
    public static void main(String[] args) {
        assert FlashLinkSettingsLayout.cardSlot(0, 1) == FlashLinkSettingsLayout.CardSlot.SINGLE;
        assert FlashLinkSettingsLayout.cardSlot(0, 2) == FlashLinkSettingsLayout.CardSlot.TOP;
        assert FlashLinkSettingsLayout.cardSlot(1, 2) == FlashLinkSettingsLayout.CardSlot.BOTTOM;
        assert FlashLinkSettingsLayout.cardSlot(0, 4) == FlashLinkSettingsLayout.CardSlot.TOP;
        assert FlashLinkSettingsLayout.cardSlot(1, 4) == FlashLinkSettingsLayout.CardSlot.MIDDLE;
        assert FlashLinkSettingsLayout.cardSlot(2, 4) == FlashLinkSettingsLayout.CardSlot.MIDDLE;
        assert FlashLinkSettingsLayout.cardSlot(3, 4) == FlashLinkSettingsLayout.CardSlot.BOTTOM;

        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(0, 84, 0, 48, 0, 112, 0, 0),
                new int[] {0, 112, 0, 48});
        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(0, 64, 0, 48, 96, 0, 0, 0),
                new int[] {96, 64, 0, 48});
        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(-4, 0, 0, 0, 0, 0, 0, 0),
                new int[] {0, 0, 0, 0});

        assert "视频分辨率".equals(FlashLinkSettingsLayout.cleanLabel(" 视频分辨率 "));
        assert FlashLinkSettingsLayout.cleanLabel(null) == null;
    }
}
