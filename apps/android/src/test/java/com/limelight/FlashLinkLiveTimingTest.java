// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkLiveTimingTest {
    public static void main(String[] args) {
        FlashLinkLiveTiming timing = new FlashLinkLiveTiming();
        assert timing.snapshot(100, true) == null;
        timing.add(true, 55_000, 525);
        assert timing.snapshot(100, false).equals("quic_live mode=persistent samples=1 last_setup_us=55000"
                + " control_rtt_us=525 control_p95_us=525");
        // A slow setup is kept separate from successful heartbeat RTT.
        for (int i = 1; i < 20; i++) timing.add(true, -1, i);
        assert timing.snapshot(15_099, false) == null;
        assert timing.snapshot(15_100, false).equals("quic_live mode=persistent samples=20 last_setup_us=55000"
                + " control_rtt_us=19 control_p95_us=19");
        assert timing.snapshot(15_101, true) == null;
        for (int i = 20; i <= 80; i++) timing.add(true, -1, i);
        assert timing.snapshot(15_102, true).equals("quic_live mode=persistent samples=32 last_setup_us=55000"
                + " control_rtt_us=80 control_p95_us=79");
        timing.add(false, 12_345, 123);
        assert timing.snapshot(15_103, false).equals("quic_live mode=one_shot samples=1 last_setup_us=12345"
                + " control_rtt_us=123 control_p95_us=123");
    }
}
