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

    // This is the shared preference snapshot at the time the editor opened.
    // Send only edits to the encoder. A pending size for the next connection
    // must not prevent an independent live bitrate or frame rate change.
    FlashLinkQuality liveTarget(FlashLinkQuality live, FlashLinkQuality edit, boolean explicitSize) {
        return liveTarget(live, edit, explicitSize, false, 0);
    }

    FlashLinkQuality liveTarget(FlashLinkQuality live, FlashLinkQuality edit, boolean explicitSize,
                                boolean automatic, int liveCeilingKbps) {
        boolean resize = explicitSize || edit.width != width || edit.height != height;
        // Enabling auto must honor a previously deferred lower limit immediately.
        // A lower live rate can recover gradually. Unrelated edits leave it alone.
        boolean enforceLimit = automatic && liveCeilingKbps == 0 && live.bitrateKbps > bitrateKbps;
        boolean restore = !automatic && liveCeilingKbps == bitrateKbps;
        boolean setRate = edit.bitrateKbps != bitrateKbps || enforceLimit || restore;
        return new FlashLinkQuality(resize ? edit.width : live.width, resize ? edit.height : live.height,
                edit.fps == fps ? live.fps : edit.fps,
                setRate ? edit.bitrateKbps : live.bitrateKbps);
    }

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
        return playbackSummary(width + "×" + height);
    }

    String playbackSummary(String resolution) {
        return presetLabel() + " · " + resolution + " · " + fps + " 帧/秒 · "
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
        return label + " · " + width + "×" + height + " · " + fps + " 帧/秒";
    }

    static String mbps(int kbps) {
        return BigDecimal.valueOf(kbps, 3).stripTrailingZeros().toPlainString();
    }

    // The saved preset may be deferred until the next session. Always label this stream.
    String shortcutMode(FlashLinkLiveSetting.State state, int autoCeilingKbps) {
        return autoCeilingKbps > 0 && state != FlashLinkLiveSetting.State.UNAVAILABLE
                ? "自动" : presetLabel();
    }

    static String autoBitrateHint(FlashLinkQuality live, FlashLinkLiveSetting.State state,
                                  int autoCeilingKbps) {
        String text = "以所选码率为上限，网络拥堵时自动降低。手动修改码率会关闭自动调节。";
        if (live == null) return text;
        if (state == FlashLinkLiveSetting.State.UNAVAILABLE) {
            return text + "\n当前连接无法实时调节，将保持固定码率。";
        }
        String ceiling = autoCeilingKbps > 0 ? " / 上限 " + mbps(autoCeilingKbps) : "";
        if (state != FlashLinkLiveSetting.State.READY) {
            String mode = live.shortcutMode(state, autoCeilingKbps);
            String detail = state == FlashLinkLiveSetting.State.NEW || state == FlashLinkLiveSetting.State.PROBING
                    ? "目标待确认" + (ceiling.isEmpty() ? "" : ceiling + " Mbps")
                    : "上次确认 " + mbps(live.bitrateKbps) + ceiling + " Mbps";
            String retry = state == FlashLinkLiveSetting.State.UNKNOWN ? "可重新打开画面设置核实。" : "";
            return text + "\n当前目标码率尚未确认。" + retry + "\n" + mode + " · " + detail;
        }
        String temporary = autoCeilingKbps > live.bitrateKbps
                ? "\n本次串流已临时降档，网络稳定后会逐步尝试调高。" : "";
        return text + temporary + "\n主机确认的目标码率 " + mbps(live.bitrateKbps) + ceiling + " Mbps";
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
