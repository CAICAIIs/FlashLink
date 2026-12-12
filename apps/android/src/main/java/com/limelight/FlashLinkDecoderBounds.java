// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.List;
import java.util.function.BiPredicate;

/** Tries supported buffer sizes in descending order for each set of low-latency options. */
public final class FlashLinkDecoderBounds {
    // One candidate per tier keeps the number of codec restarts bounded. A decoder limited to
    // e.g. 2560×1600 must not get a 1440-line ceiling just because it can't allocate a 4K buffer.
    private static final int[][][] TIERS = {
            {{4096, 2160}},
            {{3840, 2160}, {3000, 2000}, {3440, 1440}, {3200, 1440}, {3120, 1440}},
            {{2560, 1600}, {2560, 1440}, {2048, 1536}, {2160, 1440}, {2532, 1170},
                    {2560, 1080}, {2400, 1080}, {2340, 1080}},
            {{1920, 1280}, {1920, 1200}, {1920, 1080}, {1600, 1200}, {1600, 1000},
                    {1600, 900}, {1440, 960}, {1280, 800}, {1600, 720}, {1560, 720}}
    };
    private final List<Integer> sizes = new ArrayList<>();
    private int index, option;

    public FlashLinkDecoderBounds(int width, int height, int maxLongEdge, BiPredicate<Integer, Integer> supported) {
        if (supported != null) {
            for (int[][] tier : TIERS) {
                for (int[] landscape : tier) {
                    int w = width >= height ? landscape[0] : landscape[1];
                    int h = width >= height ? landscape[1] : landscape[0];
                    if (landscape[0] <= maxLongEdge && w >= width && h >= height && (w != width || h != height)
                            && supported.test(w, h)) {
                        sizes.add(FlashLinkResolution.pack(w, h));
                        break;
                    }
                }
            }
        }
        sizes.add(FlashLinkResolution.pack(width, height));
    }

    public int width() { return sizes.get(index) >>> 16; }
    public int height() { return sizes.get(index) & 0xffff; }
    public int option() { return option; }
    public boolean atStartupSize() { return index == sizes.size() - 1; }

    public boolean retry(boolean haveOtherOptions) {
        if (!atStartupSize()) {
            index++;
            return true;
        }
        if (!haveOtherOptions) return false;
        index = 0;
        option++;
        return true;
    }
}
