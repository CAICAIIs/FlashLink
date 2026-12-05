// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Uses Android monotonic elapsed time for one interrupted foreground session. */
final class FlashLinkReconnect {
    static final long WINDOW_MS = 15_000;
    static final long WAN_WINDOW_MS = 65_000;
    private static final long[] DELAYS_MS = {750, 1500, 3000, 4000};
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
    }

    long nextDelay(long now) {
        long delay = DELAYS_MS[Math.min(attempts, DELAYS_MS.length - 1)];
        return now + delay < deadline ? delay : -1;
    }

    // Moonlight also reports a partial encrypted RTSP response as -1. Other stages
    // use the same status for unrelated failures, including decoder setup.
    static boolean retryPublicHandshake(boolean rtsp, boolean control, int error) {
        return (rtsp && error == -1) || ((rtsp || control) && error > 0 && transportLost(error));
    }

    // The control channel can disconnect before the video receiver reports -100.
    // EAGAIN can also be reported if the loss-stats sender notices this first.
    static boolean retryBeforeFirstFrame(boolean publicDirect, boolean hasFrame, int error) {
        return publicDirect && !hasFrame && (transportLost(error) || error == 11);
    }

    // moonlight-common-c uses -1 for an unexpected ENet disconnect, -100 for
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
