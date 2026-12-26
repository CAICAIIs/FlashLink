// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkPlaybackReportTest {
    public static void main(String[] args) {
        long request = 7315290123L;
        FlashLinkPlaybackReport first = new FlashLinkPlaybackReport(
                null, request, false, 1000, "ice_direct", "quic-v2");
        assert first.presented(1300) == 300;
        first.bitrate(1350, true, 40000, FlashLinkLiveSetting.Result.APPLIED, 24000);
        first.window(2300, new FlashLinkStreamMetrics.VideoWindow(1000, 48, 47, 12, 120, 1500000));
        first.sample(2500, 5, true);
        first.sample(3500, 6, true);
        first.sample(4500, 0, true); // New audio track.
        first.sample(5500, 2, true);
        assert first.loss(7300, true).equals("direct_degraded");
        String report = first.finish(7300);
        assert report.contains("audio_underruns_delta=3") && report.contains("max_window_gap_ms=5000");
        assert report.contains("frame_gaps=12") && report.contains("confirmed_kbps=24000");

        FlashLinkPlaybackReport retry = new FlashLinkPlaybackReport(first, request, true, 7600, "personal_turn", "quic-v2");
        assert retry.attempt == 2;
        retry.loss(8000, false);
        retry.finish(8100);
        FlashLinkPlaybackReport resumed = new FlashLinkPlaybackReport(retry, request, true, 8200, "personal_turn", "quic-v2");
        assert resumed.presented(8400) == 200;
        resumed.sample(8450, 88, true);
        String all = resumed.finish(8500);
        assert all.contains(report.substring(report.indexOf('\n')));
        assert all.contains("attempt=3 path=personal_turn") && all.contains("recovery_first_frame_ms=1100");
        assert all.contains("audio_underruns_delta=unknown") && !all.contains(Long.toString(request));

        // Manual retry can reuse a request ID even minutes after recovery expired.
        FlashLinkPlaybackReport manual = new FlashLinkPlaybackReport(first, request, false, 99000, "lan", "native");
        assert manual.attempt == 1;
        manual.presented(99200);
        for (int i = 0; i < 100; i++)
            manual.bitrate(100000 + i, true, 40000, FlashLinkLiveSetting.Result.UNCONFIRMED, 0);
        String bounded = manual.finish(101000);
        assert bounded.split("\n").length == 65 && bounded.contains("dropped_events=39");
        assert bounded.contains("path=lan transport=native player_first_frame_ms=200");
        assert !bounded.contains("recovery_first_frame_ms") && !bounded.contains("ice_direct");
        FlashLinkPlaybackReport other = new FlashLinkPlaybackReport(first, request + 1, true, 9000, "10.0.0.1", null);
        assert other.attempt == 1 && other.path.equals("path=unknown transport=unknown");
        assert !other.finish(9100).contains("10.0.0.1");
        System.out.println("Android playback report checks passed");
    }
}
