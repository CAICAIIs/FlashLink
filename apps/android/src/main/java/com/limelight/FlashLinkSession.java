// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Primitive-only JNI bridge. The request is the existing Dart seat, the
 * attempt is one player launched under it. All times use elapsedRealtime. */
final class FlashLinkSession {
    static { System.loadLibrary("flashlink_client"); }
    private FlashLinkSession() {}

    static final int ADDRESS = 1, PUBLIC = 2, BRIDGE = 3;
    static final int IDENTITY_ERROR = 0, VERIFIED = 1, REVOKED = 2;
    static final int CONNECTED = 1, PRESENTED = 2, NETWORK = 3, FAILED = 4, CLOSED = 5;
    static final long IGNORED = 0, ACCEPTED = -1, EXPIRED = -2, STOP = -3, TRY_BRIDGE = -4, TRY_RELAY = -5;

    // MediaCodec reports System.nanoTime(), possibly in a delayed batch. Convert
    // the sample's age to elapsedRealtime. Invalid samples cannot backdate a frame.
    static long presentationMillis(long renderTimeNanos, long nowNanos, long elapsedNanos) {
        long age = renderTimeNanos > 0 && renderTimeNanos <= nowNanos ? nowNanos - renderTimeNanos : 0;
        return (age < elapsedNanos ? elapsedNanos - age : elapsedNanos) / 1_000_000L;
    }

    /** Positive attempt on admission. Only the matching result may release it. */
    static native long open(long request, int route, long now, long deadline);
    static native boolean active(long request, long attempt);
    /** Positive results are absolute recovery deadlines. */
    static native long event(long request, long attempt, int event, long now, boolean relayAvailable);
    static native boolean release(long request, long attempt);
    static native int peerStatus(boolean sameDevice, boolean paired);
    static native boolean tryAddresses(boolean bridgeOnly, boolean relayOnly);
    static native long retryDelay(int attempts, long remaining, boolean immediateRelay);
}
