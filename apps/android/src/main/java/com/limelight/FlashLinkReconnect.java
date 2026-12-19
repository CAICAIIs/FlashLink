// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayOutputStream;
import java.io.DataOutputStream;
import java.io.IOException;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/** Uses Android monotonic elapsed time for one interrupted foreground session. */
final class FlashLinkReconnect {
    static final long WINDOW_MS = 15_000;
    static final long WAN_WINDOW_MS = 65_000;
    private static final long[] DELAYS_MS = {750, 1500, 3000, 4000};
    // Allow several 9 s registration polls while leaving time for ICE in the WAN window.
    private static final int MAX_LOCATE_RETRIES = 8;
    private int locateRetries;
    private boolean waitingForRegistration;
    private String relayReason;
    private long interruptedAt;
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
        private int windows;
        private long lastAt, since;

        void reset() { windows = 0; }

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

        void record(long now, long startedAt, long previousDeadline) {
            record(now, startedAt, previousDeadline, false);
        }

        void record(long now, long startedAt, long previousDeadline, boolean wan) {
            if (deadline != 0) return;
            boolean stable = startedAt > 0 && now - startedAt >= WINDOW_MS;
            deadline = previousDeadline == 0 || stable ? now + (wan ? WAN_WINDOW_MS : WINDOW_MS) : previousDeadline;
        }

        long takeDeadline(boolean resumed) {
            if (!resumed) return 0;
            long result = deadline;
            deadline = 0;
            return result;
        }
    }

    void interrupted(long now, long previousDeadline) {
        interruptedAt = now;
        deadline = previousDeadline > 0 ? previousDeadline : now + WINDOW_MS;
        relayReason = null;
        attempts = 0;
        locateRetries = 0;
        waitingForRegistration = false;
    }

    // The same elapsed clock spans player teardown, retries and presentation.
    // A player restored after process death may lack the original observation.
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

    long nextDelay(long now) {
        long delay = DELAYS_MS[Math.min(attempts, DELAYS_MS.length - 1)];
        if (now + delay >= deadline) return -1;
        // A new personal TURN room has its own socket. There is no need
        // to wait for the direct endpoint to re-register. Keep backoff for
        // repeated failures and registration misses.
        if (attempts == 0 && !waitingForRegistration && playbackScope != null
                && ("direct_lost".equals(relayReason) || "direct_degraded".equals(relayReason))) return 0;
        return delay;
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
    static boolean retryBeforeFirstFrame(boolean publicDirect, boolean hasFrame, int error) {
        return publicDirect && !hasFrame && (transportLost(error) || error == 11);
    }

    // connectionTerminated uses -1 for an unexpected ENet disconnect, -100 for
    // lost video traffic, and Android socket errno for failed send/receive.
    // Host termination reasons and local decoder failures are terminal.
    static boolean transportLost(int code) {
        switch (code) {
            case -1: case -100: case 32:
            case 100: case 101: case 102: case 103: case 104:
            case 107: case 110: case 111: case 112: case 113:
                return true;
            default:
                return false;
        }
    }
}
