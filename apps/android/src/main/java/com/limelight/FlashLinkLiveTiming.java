// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.Arrays;

/** Room-local live report RTT. Socket and TLS setup are measured separately. */
final class FlashLinkLiveTiming {
    private final long[] recent = new long[32];
    private int next, count;
    private boolean persistent, dirty;
    private long setupUs, lastPublished;

    void add(boolean usesPersistent, long openUs, long rttUs) {
        if (persistent != usesPersistent) {
            persistent = usesPersistent;
            next = count = 0;
            setupUs = 0;
        }
        if (openUs >= 0) setupUs = openUs;
        recent[next] = rttUs;
        next = (next + 1) % recent.length;
        count = Math.min(count + 1, recent.length);
        dirty = true;
    }

    // Preserve the connection milestones and bound SharedPreferences writes
    // throughout a long stream. Publish a final fresh snapshot on teardown.
    String snapshot(long nowMs, boolean flush) {
        if (!dirty || (!flush && count > 1 && nowMs - lastPublished < 15_000)) return null;
        dirty = false;
        lastPublished = nowMs;
        long[] sorted = Arrays.copyOf(recent, count);
        Arrays.sort(sorted);
        return "quic_live mode=" + (persistent ? "persistent" : "one_shot")
                + " samples=" + count + " last_setup_us=" + setupUs
                + " control_rtt_us=" + recent[(next + recent.length - 1) % recent.length]
                + " control_p95_us=" + sorted[(95 * count - 1) / 100];
    }
}
