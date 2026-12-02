// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Pure layout helpers shared by the FlashLink Android settings screen and host unit tests. */
public final class FlashLinkSettingsLayout {
    public enum CardSlot {
        SINGLE, TOP, MIDDLE, BOTTOM
    }

    private FlashLinkSettingsLayout() {}

    public static CardSlot cardSlot(int index, int count) {
        if (count <= 1) return CardSlot.SINGLE;
        if (index <= 0) return CardSlot.TOP;
        if (index >= count - 1) return CardSlot.BOTTOM;
        return CardSlot.MIDDLE;
    }

    public static int[] safePadding(int sysLeft, int sysTop, int sysRight, int sysBottom,
                                    int cutLeft, int cutTop, int cutRight, int cutBottom) {
        return new int[] {
                Math.max(0, Math.max(sysLeft, cutLeft)),
                Math.max(0, Math.max(sysTop, cutTop)),
                Math.max(0, Math.max(sysRight, cutRight)),
                Math.max(0, Math.max(sysBottom, cutBottom))
        };
    }

    public static String cleanLabel(CharSequence text) {
        if (text == null) return null;
        return text.toString().trim();
    }
}
