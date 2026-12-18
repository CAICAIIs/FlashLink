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
    byte[] playbackScope;
    long deadline;
    int attempts;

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
        deadline = previousDeadline > 0 ? previousDeadline : now + WINDOW_MS;
        attempts = 0;
        locateRetries = 0;
        waitingForRegistration = false;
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
        return now + delay < deadline ? delay : -1;
    }

    // The core reports a truncated RTSP response as ECONNRESET (104). A generic
    // setup failure (-1) can mean authentication failed, even on a public route.
    static boolean retryPublicHandshake(boolean rtsp, boolean control, int error) {
        return (rtsp || control) && error > 0 && transportLost(error);
    }

    static boolean retryRecoveryHandshake(int error) {
        return error == 0 || (error > 0 && transportLost(error));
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
