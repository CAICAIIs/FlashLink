// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.math.BigDecimal;
import java.util.ArrayList;
import java.util.List;
import java.util.TreeSet;

/** Video dimensions, negotiated frame rate and target stream bandwidth in kilobits per second. */
final class FlashLinkQuality {
    static final String EXTRA = "dev.flashlink.streamQuality";
    enum Preset {
        SMOOTH("流畅", 10000), HIGH("高清", 20000), ULTRA("超清", 40000), CUSTOM("自定义", 0);

        final String label;
        final int kbps;

        Preset(String label, int kbps) {
            this.label = label;
            this.kbps = kbps;
        }
    }

    final int width, height, fps, bitrateKbps;

    FlashLinkQuality(int width, int height, int fps, int bitrateKbps) {
        if (width <= 0 || height <= 0 || fps <= 0 || bitrateKbps <= 0) {
            throw new IllegalArgumentException("Invalid stream quality");
        }
        this.width = width;
        this.height = height;
        this.fps = fps;
        this.bitrateKbps = bitrateKbps;
    }

    static FlashLinkQuality fromArray(int[] values) {
        if (values == null || values.length != 4) return null;
        for (int value : values) {
            if (value <= 0) return null;
        }
        return new FlashLinkQuality(values[0], values[1], values[2], values[3]);
    }

    int[] toArray() { return new int[] {width, height, fps, bitrateKbps}; }

    // Lower the rate before enlarging the picture. Raise it only after the new size is on screen.
    FlashLinkLiveSetting.Kind nextChange(FlashLinkQuality target) {
        if (target.fps < fps) return FlashLinkLiveSetting.Kind.FRAME_RATE;
        if (target.width != width || target.height != height) return FlashLinkLiveSetting.Kind.RESOLUTION;
        if (target.fps != fps) return FlashLinkLiveSetting.Kind.FRAME_RATE;
        if (target.bitrateKbps != bitrateKbps) return FlashLinkLiveSetting.Kind.BITRATE;
        return null;
    }

    Preset preset() {
        for (Preset preset : Preset.values()) {
            if (preset.kbps == bitrateKbps) return preset;
        }
        return Preset.CUSTOM;
    }

    String presetLabel() { return preset().label; }

    String playbackSummary() {
        return presetLabel() + " · " + width + " × " + height + " · " + fps + " 帧/秒 · "
                + mbps(bitrateKbps) + " Mbps";
    }

    private static boolean extraRate(int rate, float maxRefresh) {
        return rate > 60 && rate > maxRefresh + 2;
    }

    static boolean hasExtraRates(String[] choices, float maxRefresh) {
        for (String value : choices) {
            if (extraRate(Integer.parseInt(value), maxRefresh)) return true;
        }
        return false;
    }

    List<Integer> frameRates(String[] choices, float maxRefresh, boolean unlocked) {
        TreeSet<Integer> rates = new TreeSet<>();
        for (String value : choices) {
            int rate = Integer.parseInt(value);
            if (unlocked || !extraRate(rate, maxRefresh)) rates.add(rate);
        }
        int nativeRate = Math.round(maxRefresh);
        if (FlashLinkLiveSetting.Kind.FRAME_RATE.valid(nativeRate)) rates.add(nativeRate);
        // Preserve the current choice, including a previously negotiated display-capped rate.
        rates.add(fps);
        return new ArrayList<>(rates);
    }

    String displayText() {
        Preset preset = preset();
        String label = preset == Preset.CUSTOM ? preset.label + "（" + mbps(bitrateKbps) + " Mbps）" : preset.label;
        return label + " · " + width + " × " + height + " · " + fps + "帧";
    }

    static String mbps(int kbps) {
        return BigDecimal.valueOf(kbps, 3).stripTrailingZeros().toPlainString();
    }

    @Override public boolean equals(Object obj) {
        if (!(obj instanceof FlashLinkQuality)) return false;
        FlashLinkQuality other = (FlashLinkQuality)obj;
        return width == other.width && height == other.height && fps == other.fps && bitrateKbps == other.bitrateKbps;
    }

    @Override public int hashCode() {
        return ((31 * width + height) * 31 + fps) * 31 + bitrateKbps;
    }
}
