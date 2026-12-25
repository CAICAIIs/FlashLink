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
    static final int CONNECTED = 1, PRESENTED = 2, NETWORK = 3, FAILED = 4, CLOSED = 5, TIMEOUT = 6, SETUP_TIMEOUT = 7;
    static final long IGNORED = 0, ACCEPTED = -1, EXPIRED = -2, STOP = -3, TRY_BRIDGE = -4, TRY_RELAY = -5;
    static final int MAX_DISCOVERED_HOSTS = 64;
    static final int DESKTOP_MISSING = 0, DESKTOP_LAUNCH = 1, DESKTOP_RESUME = 2, DESKTOP_BUSY = 3;
    static final int BRIDGE_FAILED = 0, BRIDGE_RESTORE = 1, BRIDGE_AUTHORIZE = 2,
            BRIDGE_IDENTITY_ERROR = 3, BRIDGE_REVOKED = 4;

    static final class DiscoveredHost {
        final String id, name, host;
        final int port;

        DiscoveredHost(String id, String name, String host, int port) {
            this.id = id;
            this.name = name;
            this.host = host;
            this.port = port;
        }
    }

    static final class DesktopChoice {
        final int state, appId;

        DesktopChoice(int state, int appId) {
            this.state = state;
            this.appId = appId;
        }
    }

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
    static final int SETUP_ERROR = 1, NETWORK_ERROR = 2, IDENTITY_CHANGED = 3, AUTH_REVOKED = 4, PAIRING_TIMEOUT = 5;
    static native long preparationFailed(long request, long attempt, long now, int kind);
    static native long openLink(long request, long attempt, int route, long now, String selected);
    static native boolean active(long request, long attempt);
    /** A network event can request teardown. Only finished may start a replacement. */
    static native long event(long request, long attempt, int event, long now, boolean relayAvailable);
    static native long finished(long request, long attempt, long now, boolean resume, boolean immediate);
    // Null for a different request/generation, including a restored UI after process death.
    static native Snapshot snapshot(long request, long attempt);

    static final class Snapshot {
        final String phase, path, transport, failure;
        final long deadline, retryAt;
        final int retryCount;
        final boolean canRetry, canCancel, needsPairCode;

        Snapshot(String phase, String path, String transport, String failure, long deadline,
                int retryCount, long retryAt, boolean canRetry, boolean canCancel, boolean needsPairCode) {
            this.phase = phase;
            this.path = path;
            this.transport = transport;
            this.failure = failure;
            this.deadline = deadline;
            this.retryCount = retryCount;
            this.retryAt = retryAt;
            this.canRetry = canRetry;
            this.canCancel = canCancel;
            this.needsPairCode = needsPairCode;
        }

        long retryIn(long now) {
            return now < 0 || retryAt < 0 || now >= deadline ? -1 : Math.max(0, retryAt - now);
        }
    }

    static native int peerStatus(boolean sameDevice, boolean paired);
    static native DiscoveredHost parseDiscovery(byte[] packet, int length, String nonce, byte[] sourceIpv4, String expectedId);
    static native String certificateFingerprint(byte[] der);
    static native boolean verifyCertificate(String expectedId, byte[] der);
    static native String confirmationCode(String hostId, String pin);
    static native DesktopChoice selectDesktop(int runningAppId, int[] appIds, String[] appNames);
    static native String normalizePairCode(String raw);
    static native boolean stagePairCode(long request, String raw);
    static native String redeemPairCode(long request, long attempt);
    static native int bridgeProbeDecision(String savedUuid, String actualUuid, boolean paired, int failureKind);
    static native boolean commitPairing(long request, long attempt, String hostId, String hostName);
    static native String committedHostId(long request);
    static native String committedHostName(long request);
    static native long registrationRetryDelay(boolean justPaired, int httpStatus, long elapsedMs);
    static native int addressPriority(boolean local, boolean recent, boolean manual, boolean privateV4);
    static native boolean tryAddresses(boolean bridgeOnly, boolean relayOnly);
    static native long retryDelay(int attempts, long remaining, boolean immediateRelay);
}
