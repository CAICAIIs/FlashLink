// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** The Dart request spans the connection screen and its retries. Each attempt
 * owns one preparation and at most one player. All times use elapsedRealtime. */
final class FlashLinkSession {
    static { System.loadLibrary("flashlink_client"); }
    private FlashLinkSession() {}

    static final int ADDRESS = 1, PUBLIC = 2, BRIDGE = 3;
    static final int FIRST = 1, MANUAL = 2, NEXT = 3, RECREATE = 4;
    static final int IDENTITY_ERROR = 0, VERIFIED = 1, REVOKED = 2;
    static final int CONNECTED = 1, PRESENTED = 2, NETWORK = 3, FAILED = 4, CLOSED = 5, TIMEOUT = 6;
    static final long IGNORED = 0, ACCEPTED = -1, EXPIRED = -2, STOP = -3, TRY_BRIDGE = -4, TRY_RELAY = -5;

    // MediaCodec reports System.nanoTime(), possibly in a delayed batch. Convert
    // the sample's age to elapsedRealtime. Invalid samples cannot backdate a frame.
    static long presentationMillis(long renderTimeNanos, long nowNanos, long elapsedNanos) {
        long age = renderTimeNanos > 0 && renderTimeNanos <= nowNanos ? nowNanos - renderTimeNanos : 0;
        return (age < elapsedNanos ? elapsedNanos - age : elapsedNanos) / 1_000_000L;
    }

    /** Returns a positive generation before starting any connection work. */
    static native long prepare(long request, long previous, int mode, long now);
    static native boolean authorizing(long request, long attempt);
    static native void cancel(long request, long attempt, long now);
    static native long setupFailed(long request, long attempt, long now, boolean network);
    static native long open(long request, long attempt, int route, long now);
    static native boolean active(long request, long attempt);
    /** A network event can request teardown. Only finished may start a replacement. */
    static native long event(long request, long attempt, int event, long now, boolean relayAvailable);
    static native long finished(long request, long attempt, long now, boolean resume, boolean immediate);
    static native long deadline(long request, long attempt);
    static native long retryIn(long request, long attempt, long now);
    static native int retryCount(long request, long attempt);
    static native int peerStatus(boolean sameDevice, boolean paired);
    static native boolean tryAddresses(boolean bridgeOnly, boolean relayOnly);
    static native long retryDelay(int attempts, long remaining, boolean immediateRelay);
}
