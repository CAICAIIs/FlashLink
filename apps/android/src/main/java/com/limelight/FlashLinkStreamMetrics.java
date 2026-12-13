// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Session measurements shared by the controller and the badge. Times use the uptime clock. */
final class FlashLinkStreamMetrics {
    /** One completed decoder window. Received bytes exclude audio, FEC and transport overhead. */
    static final class VideoWindow {
        final long durationMs, decodeMs, videoKbps;
        final int received, rendered, lost;

        VideoWindow(long durationMs, int received, int rendered, int lost, long decodeMs, long videoBytes) {
            this.durationMs = durationMs;
            this.received = received;
            this.rendered = rendered;
            this.lost = lost;
            this.decodeMs = decodeMs;
            videoKbps = videoBytes * 8 / durationMs;
        }

        int renderedFps() { return Math.round(rendered * 1000f / durationMs); }
    }

    static final long FRAME_TIMEOUT_MS = 2500;
    static final long HIGH_RTT_MS = 80;
    private long rttMs = -1;
    private int renderedFps = -1;
    private long frameWindowAt;

    FlashLinkStreamMetrics(long shownAt) {
        frameWindowAt = shownAt;
    }

    static long unpackRtt(long packedRtt) {
        // The native bridge packs unsigned RTT above variance, and returns -1 for no peer.
        return packedRtt == -1L ? -1L : packedRtt >>> 32;
    }

    void updateRtt(long packedRtt) {
        rttMs = unpackRtt(packedRtt);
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
