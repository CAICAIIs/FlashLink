// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Measurements for one visible interval of the stream badge. Times use the uptime clock. */
final class FlashLinkStreamMetrics {
    static final long FRAME_TIMEOUT_MS = 2500;
    static final long HIGH_RTT_MS = 80;
    private long rttMs = -1;
    private int renderedFps = -1;
    private long frameWindowAt;

    FlashLinkStreamMetrics(long shownAt) {
        frameWindowAt = shownAt;
    }

    void updateRtt(long packedRtt) {
        // The native bridge packs unsigned RTT above variance, and returns -1 for no peer.
        rttMs = packedRtt == -1L ? -1L : packedRtt >>> 32;
    }

    void updateFrames(int fps, long sampledAt) {
        renderedFps = fps;
        frameWindowAt = sampledAt;
    }

    String latencyText() {
        return rttMs < 0 ? "—" : rttMs + "ms";
    }

    boolean highlightLatency(boolean poorConnection) {
        return rttMs >= 0 && (poorConnection || rttMs >= HIGH_RTT_MS);
    }

    String frameRateText(long now) {
        if (now - frameWindowAt >= FRAME_TIMEOUT_MS) return "0帧";
        return renderedFps < 0 ? "—" : renderedFps + "帧";
    }
}
