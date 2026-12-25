// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/** Uses Android monotonic elapsed time for one interrupted foreground session. */
final class FlashLinkReconnect {
    // Allow several 9 s registration polls while leaving time for ICE in the WAN window.
    private static final int MAX_LOCATE_RETRIES = 8;
    int locateRetries;
    private boolean waitingForRegistration;
    private String relayReason;
    long interruptedAt;
    byte[] playbackScope;
    long deadline;
    int attempts;

    enum TunnelStatus { WAIT, LOST, STOP }

    // Called only after the signed QUIC tunnel reached READY. The JNI
    // status snapshot can temporarily be busy. Missing video alone is
    // never proof of network loss or permission to reconnect.
    static TunnelStatus tunnelStatus(String stats) {
        switch (FlashLinkQuicExperiment.safeStats(stats).split(" ", 2)[0]) {
            case "state=ready":
            case "state=connecting":
                return TunnelStatus.WAIT;
            case "state=network":
            case "state=timeout":
                return TunnelStatus.LOST;
            default:
                return TunnelStatus.STOP;
        }
    }

    // One controller per player. Require sustained network frame loss, not
    // just a stale "poor" edge, a slow local decoder or a short IDR burst.
    static final class RelayHealth {
        static final long MIN_PLAYBACK_MS = 15_000;
        private int windows, recommended;
        private long lastAt, since, settledAt;

        void reset() { windows = 0; }

        int recommended() { return recommended; }

        void automaticResult(long now) { settledAt = now; }

        // Keep observing loss while an automatic bitrate cut is in flight.
        // A user change or a capability query still breaks the streak. UNKNOWN
        // retains pending() for late verification, but has no outstanding I/O.
        boolean onWindow(long now, FlashLinkStreamMetrics.VideoWindow sample, int fps, boolean poor,
                         boolean busy, boolean eligible, FlashLinkLiveSetting live,
                         FlashLinkAdaptiveBitrate adaptive) {
            boolean waiting = live.waiting();
            boolean observe = eligible && !busy && (!waiting || adaptive.pending() != 0);
            // Wait for a complete window after the reply or bounded timeout.
            // Decide before scheduling another SET on the same bad window.
            if (degraded(now, sample, fps, poor, observe) && !waiting && now - sample.durationMs >= settledAt) {
                recommended = 0;
                return true;
            }
            recommended = adaptive.onWindow(now, sample, fps, poor, busy || waiting);
            return false;
        }

        boolean degraded(long now, FlashLinkStreamMetrics.VideoWindow sample,
                         int fps, boolean poor, boolean eligible) {
            if (!eligible || !poor || fps <= 0 || sample.durationMs < 1000 || sample.durationMs > 2500
                    || sample.received < 5 || sample.lost < 2
                    || sample.lost * 5L < sample.received + (long) sample.lost
                    || sample.rendered * 5L < sample.received * 4L
                    || sample.decodeMs < 0 || sample.decodeMs * fps > sample.received * 1000L) {
                reset();
                return false;
            }
            if (windows != 0 && (now <= lastAt || now - lastAt > 2500)) reset();
            if (windows == 0) since = now - sample.durationMs;
            lastAt = now;
            return ++windows >= 8 && now - since >= 8000;
        }
    }

    // A visible PiP player is paused. Keep the first loss until it returns to full screen.
    static final class PlaybackLoss {
        private long deadline;

        void record(long recoveryDeadline) {
            if (deadline == 0) deadline = recoveryDeadline;
        }

        long takeDeadline(boolean resumed) {
            if (!resumed) return 0;
            long result = deadline;
            deadline = 0;
            return result;
        }
    }

    void interrupted(long now, long recoveryDeadline) {
        interruptedAt = now;
        deadline = recoveryDeadline;
        relayReason = null;
        attempts = 0;
        locateRetries = 0;
        waitingForRegistration = false;
    }

    // The same elapsed clock spans player teardown, retries and presentation.
    long recoveryElapsed(long now) {
        return interruptedAt > 0 && now >= interruptedAt ? now - interruptedAt : -1;
    }

    // Retain only a digest in saved instance state, never the TURN credentials.
    static byte[] scope(String host, String uuid, String client, String uid, FlashLinkSignalProfile signal,
                        FlashLinkTurn turn, String manual) throws IOException, NoSuchAlgorithmException {
        return scope(host, uuid, client, uid, signal, turn, manual, null);
    }

    static byte[] scope(String host, String uuid, String client, String uid, FlashLinkSignalProfile signal,
                        FlashLinkTurn turn, String manual, FlashLinkQuicExperiment experiment)
            throws IOException, NoSuchAlgorithmException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (DataOutputStream out = new DataOutputStream(bytes)) {
            out.writeUTF(host);
            out.writeUTF(uuid);
            out.writeUTF(client);
            out.writeUTF(uid);
            out.writeUTF(manual);
            out.writeBoolean(signal != null);
            if (signal != null) {
                out.writeUTF(signal.origin.toString());
                out.writeUTF(signal.pin);
                out.writeUTF(signal.stun);
                out.writeUTF(signal.alternate);
            }
            out.writeBoolean(turn != null);
            if (turn != null) {
                out.writeUTF(turn.address());
                out.writeUTF(turn.username);
                out.writeUTF(turn.password);
                out.writeBoolean(turn.relayOnly);
            }
            if (experiment != null) out.writeUTF(experiment.selection());
        }
        return MessageDigest.getInstance("SHA-256").digest(bytes.toByteArray());
    }

    boolean samePlayback(byte[] current) {
        return playbackScope != null && MessageDigest.isEqual(playbackScope, current);
    }

    // This is a hint within one verified playback scope, never a persisted
    // preference or permission to retry a failed authentication.
    void requestRelay(String reason) {
        if (deadline > 0 && ("ice_no_response".equals(reason) || "direct_lost".equals(reason)
                || "direct_degraded".equals(reason) || "relay_reconnect".equals(reason))) relayReason = reason;
    }

    String relayReason() { return relayReason; }

    boolean retryLocate(String operation, int status, long now, boolean cancelled) {
        return "locate".equals(operation) && status == 404 && retryRegistration(now, cancelled);
    }

    // Share one bounded retry budget across a missing host and a temporarily
    // occupied direct endpoint. The caller must verify the playback scope first.
    boolean retryRegistration(long now, boolean cancelled) {
        if (cancelled || deadline == 0 || playbackScope == null
                || locateRetries >= MAX_LOCATE_RETRIES || nextDelay(now) < 0) return false;
        locateRetries++;
        waitingForRegistration = true;
        return true;
    }

    boolean waitingForRegistration() { return waitingForRegistration; }
    void located() { waitingForRegistration = false; }

    boolean immediateRelay(String reason) {
        // A new personal TURN room has its own socket. There is no need
        // to wait for the direct endpoint to re-register. Keep backoff for
        // repeated failures and registration misses.
        return !waitingForRegistration && playbackScope != null
                && ("direct_lost".equals(reason) || "direct_degraded".equals(reason));
    }

    // Only preflight the registration retry budget here. Rust owns the timer
    // and the next admissible attempt for the actual connection.
    long nextDelay(long now) {
        return FlashLinkSession.retryDelay(attempts, deadline - now, immediateRelay(relayReason));
    }

    // The core reports a truncated RTSP response as ECONNRESET (104). A generic
    // setup failure (-1) can mean authentication failed, even on a public route.
    // NvConnection also reports TLS and XML errors with the HTTPS port
    // flags and code 0. Apply the same rule even during recovery.
    static boolean retryHandshake(boolean rtsp, boolean control, int error) {
        return (rtsp || control) && error > 0 && transportLost(error);
    }

    // The control channel can disconnect before the video receiver reports -100.
    // EAGAIN can also be reported if the loss-stats sender notices this first.
    static boolean transportLost(int error, boolean pendingPublicVideo, boolean controlLost) {
        // A local allocation failure also reports -1. Only the native
        // control transport can disambiguate an ENet disconnect.
        return transportLost(error) || (controlLost && error == -1) || (pendingPublicVideo && error == 11);
    }

    // -100 means lost video traffic. The other values are socket errno.
    // Host termination reasons and local decoder failures are terminal.
    static boolean transportLost(int code) {
        switch (code) {
            case -100: case 32:
            case 100: case 101: case 102: case 103: case 104:
            case 107: case 110: case 111: case 112: case 113:
                return true;
            default:
                return false;
        }
    }
}
