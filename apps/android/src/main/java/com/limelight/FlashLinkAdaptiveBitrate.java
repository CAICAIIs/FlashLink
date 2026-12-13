// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** One stream, on the UI thread. All rates are total stream budgets in kbps. */
final class FlashLinkAdaptiveBitrate {
    private static final int MIN_KBPS = 500;
    private static final long MAX_GAP_MS = 2500;
    private static final long COOLDOWN_MS = 4000;
    private static final long REJECT_BACKOFF_MS = 30000;
    private static final int RECOVERY_WINDOWS = 8;

    private final FlashLinkLiveSetting bitrate;
    private boolean enabled, awaitingRecovery;
    private int ceilingKbps, pendingKbps, confirmedKbps;
    private long rttMs = -1, minRttMs = Long.MAX_VALUE, rttAt;
    private long cleanMinRttMs;
    private int cleanRtts;
    private long lastWindowAt, nextChangeAt;
    private int congested, healthy;

    FlashLinkAdaptiveBitrate(FlashLinkLiveSetting bitrate) {
        this.bitrate = bitrate;
    }

    void configure(boolean enabled, int ceilingKbps) {
        this.enabled = enabled;
        this.ceilingKbps = ceilingKbps;
        awaitingRecovery = false;
        resetWindows();
    }

    // Start from the persisted ceiling, including edits saved while the
    // host was unavailable. A new live SET still needs its own acknowledgement.
    void edit(boolean enabled, int savedKbps) {
        if (bitrate.state() == FlashLinkLiveSetting.State.UNKNOWN) {
            bitrate.supersedeUnconfirmed();
            pendingKbps = 0;
        }
        configure(enabled, savedKbps);
    }

    boolean enabled() { return enabled; }
    int ceiling() { return ceilingKbps; }
    int pending() { return pendingKbps; }
    int confirmed() { return confirmedKbps; }

    void resetWindows() {
        congested = healthy = cleanRtts = 0;
    }

    void updateRtt(long now, long packedRtt) {
        rttAt = now;
        rttMs = FlashLinkStreamMetrics.unpackRtt(packedRtt);
        if (rttMs >= 0) minRttMs = Math.min(minRttMs, rttMs);
    }

    // Return true for every callback belonging to an automatic SET, even if
    // the user has since disabled auto. UNKNOWN can be verified much later
    // when the user next opens the editor. Keep its origin until then.
    boolean onResult(long now, FlashLinkLiveSetting.Result result, int value) {
        boolean automatic = pendingKbps != 0;
        if (result == FlashLinkLiveSetting.Result.APPLIED) {
            awaitingRecovery = automatic && value < confirmedKbps;
        }
        if (value > 0) confirmedKbps = value;
        resetWindows();
        if (result != FlashLinkLiveSetting.Result.CURRENT) {
            boolean applied = result == FlashLinkLiveSetting.Result.APPLIED;
            if (applied && !automatic) ceilingKbps = value;
            nextChangeAt = now + (applied ? COOLDOWN_MS : REJECT_BACKOFF_MS);
            if (bitrate.state() != FlashLinkLiveSetting.State.UNKNOWN) pendingKbps = 0;
        }
        return automatic;
    }

    // A route change can invalidate the session minimum. Use the low end
    // of a run of independent, loss-free samples to learn the new path.
    private void observePath(boolean clean, boolean newRtt) {
        if (!clean) {
            cleanRtts = 0;
        } else if (newRtt) {
            cleanMinRttMs = cleanRtts == 0 ? rttMs : Math.min(cleanMinRttMs, rttMs);
            if (++cleanRtts >= RECOVERY_WINDOWS) {
                minRttMs = cleanMinRttMs;
                cleanRtts = 0;
            }
        }
    }

    // Called once per completed decoder window. A timer or a latched POOR
    // notification must never count the same loss burst twice.
    int onWindow(long now, FlashLinkStreamMetrics.VideoWindow window, int fps, boolean poor, boolean busy) {
        boolean newRtt = rttAt > lastWindowAt;
        if (now - lastWindowAt > MAX_GAP_MS) resetWindows();
        lastWindowAt = now;
        if (busy || bitrate.state() != FlashLinkLiveSetting.State.READY || confirmedKbps == 0
                || window.durationMs < 1000 || window.durationMs > MAX_GAP_MS
                || window.received <= 0 || window.lost < 0) {
            resetWindows();
            return 0;
        }

        // Use frame number gaps, not a low render rate, as evidence of loss.
        // Queueing is relative to this path's RTT, not an absolute WAN limit.
        boolean fresh = rttMs >= 0 && now >= rttAt && now - rttAt <= MAX_GAP_MS;
        boolean loss = window.lost >= (poor ? 1 : 2)
                && window.lost * 100L >= (window.received + (long)window.lost) * 5;
        boolean active = window.videoKbps >= confirmedKbps / 8 && window.received >= Math.min(5, fps);
        boolean slowDecoder = window.decodeMs * fps > window.received * 1000L
                || window.rendered * 2L < window.received;
        boolean clean = fresh && !poor && window.lost == 0 && active && !slowDecoder;
        observePath(clean, newRtt);
        boolean queued = fresh && newRtt && rttMs - minRttMs >= Math.max(40, minRttMs / 2);

        // A full local decoder queue can also cause frame number gaps.
        // Require corroboration in that case, and never count an RTT spike twice.
        // Until recovery, a further cut requires frame loss.
        boolean pressure = (loss && (!slowDecoder || poor || queued))
                || (!awaitingRecovery && queued && active && !slowDecoder);
        boolean stable = clean && rttMs - minRttMs <= Math.max(15, minRttMs / 4);
        congested = pressure ? congested + 1 : 0;
        healthy = stable ? healthy + 1 : 0;
        if (healthy >= RECOVERY_WINDOWS) awaitingRecovery = false;
        if (now < nextChangeAt) return 0;

        int target;
        if (congested >= 2) {
            target = Math.max(MIN_KBPS, confirmedKbps * 3 / 5);
        } else if (healthy >= RECOVERY_WINDOWS && confirmedKbps < ceilingKbps) {
            // Probe by 5% of the ceiling, with smaller jumps at low rates.
            int step = Math.max(250, Math.min(ceilingKbps / 20, confirmedKbps / 5));
            target = confirmedKbps + step;
        } else {
            return 0;
        }
        target = Math.min(ceilingKbps, target);
        if (target == confirmedKbps || !FlashLinkLiveSetting.Kind.BITRATE.valid(target)) return 0;
        resetWindows();
        // Fixed mode records recommendations only. Never go through the
        // editor's multi-setting transaction or its virtual display action.
        if (enabled && bitrate.set(target)) pendingKbps = target;
        return target;
    }
}
