// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkStreamMetricsTest {
    public static void main(String[] args) {
        FlashLinkStreamMetrics.VideoWindow sample =
                new FlashLinkStreamMetrics.VideoWindow(1250, 75, 74, 0, 150, 1250000);
        assert sample.videoKbps == 8000 && sample.renderedFps() == 59;

        FlashLinkStreamMetrics badge = new FlashLinkStreamMetrics(1000);
        assert "—".equals(badge.latencyText());
        assert "—".equals(badge.frameRateText(1000));
        assert !badge.highlightLatency(true);
        assert "0帧".equals(badge.frameRateText(3500));

        badge.updateFrames(59, 4000);
        badge.updateRtt((12L << 32) | 0xffffffffL);
        assert "12ms".equals(badge.latencyText());
        assert "59帧".equals(badge.frameRateText(6499));
        assert !badge.highlightLatency(false);
        assert badge.highlightLatency(true);
        badge.updateRtt(80L << 32);
        assert badge.highlightLatency(false);
        assert "0帧".equals(badge.frameRateText(6500));
        badge.updateRtt(79L << 32);
        assert !badge.highlightLatency(false);

        badge.updateRtt(0xffL);
        assert "0ms".equals(badge.latencyText());
        badge.updateRtt(0x80000000L << 32);
        assert "2147483648ms".equals(badge.latencyText());
        badge.updateRtt(-1L);
        assert "—".equals(badge.latencyText());
        assert !badge.highlightLatency(false);
        badge.updateFrames(120, 7000);
        assert "120帧".equals(badge.frameRateText(7000));
        System.out.println("Android stream badge checks passed");
    }
}
