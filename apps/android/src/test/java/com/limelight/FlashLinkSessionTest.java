// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import static com.limelight.FlashLinkSession.*;

/** Host JVM exercising the Android JNI adapter and Dart's seat in one Rust library. */
public final class FlashLinkSessionTest {
    static { System.loadLibrary("flashlink_client"); }
    private static native long begin();
    private static native boolean returned(long request);

    private static void cancelAndReconnect() {
        long a = begin();
        long first = open(a, ADDRESS, 0, 0);
        assert a > 0 && first > 0 && begin() == -2;
        assert active(a, first) && !active(a, first + 1);
        assert open(a, BRIDGE, 10, 0) == IGNORED;
        assert event(a, first, CLOSED, 20, false) == ACCEPTED;
        assert event(a, first, NETWORK, 21, false) == IGNORED;
        assert returned(a);

        long b = begin();
        long second = open(b, ADDRESS, 30, 0);
        assert b > a && second > 0;
        assert !active(a, first) && active(b, second);
        assert event(a, first, PRESENTED, 40, false) == IGNORED;
        assert event(a, first, FAILED, 41, false) == IGNORED;
        assert !release(a, first) && !returned(a);
        assert event(b, second, PRESENTED, 50, false) == ACCEPTED;
        assert event(b, second, CONNECTED, 51, false) == IGNORED;
        assert release(b, second) && !release(b, second);
        assert returned(b);
    }

    private static void switchBeforeFirstFrame() {
        assert tryAddresses(false, false);
        assert !tryAddresses(true, false) && !tryAddresses(false, true);
        long request = begin();
        long direct = open(request, PUBLIC, 0, 0);
        assert event(request, direct, CONNECTED, 10, false) == ACCEPTED;
        assert event(request, direct, NETWORK, 20, false) == TRY_BRIDGE;
        assert open(request, BRIDGE, 30, 0) == IGNORED;
        assert release(request, direct);

        long bridge = open(request, BRIDGE, 40, 0);
        assert bridge > direct;
        assert event(request, direct, PRESENTED, 50, false) == IGNORED;
        assert !release(request, direct);
        assert event(request, bridge, NETWORK, 60, true) == TRY_RELAY;
        assert release(request, bridge);

        long relay = open(request, BRIDGE, 70, 0);
        assert event(request, relay, NETWORK, 80, false) == STOP;
        assert release(request, relay);
        assert returned(request);

        for (int route : new int[]{ADDRESS, BRIDGE}) {
            request = begin();
            long player = open(request, route, 0, 0);
            assert event(request, player, NETWORK, 10, false) == STOP;
            assert returned(request);
        }
        for (int route : new int[]{ADDRESS, PUBLIC}) {
            request = begin();
            long player = open(request, route, 0, 0);
            assert event(request, player, NETWORK, 10, true) == TRY_RELAY;
            assert event(request, player, PRESENTED, 11, false) == IGNORED;
            assert returned(request);
        }
    }

    private static void terminalFailure() {
        for (int reason : new int[]{FAILED, CLOSED}) {
            long request = begin();
            long player = open(request, PUBLIC, 50, 100);
            assert event(request, player, reason, 90, true) == ACCEPTED;
            assert event(request, player, NETWORK, 91, true) == IGNORED;
            assert event(request, player, PRESENTED, 100, false) == IGNORED;
            assert returned(request);
        }
    }

    private static void delayedPresentation() {
        // The clocks differ by 5 seconds. A frame rendered at 14,960 ms
        // reaches the UI at 15,020 ms, after the 15,000 ms deadline.
        long now = 10_020_000_000L, elapsed = 15_020_000_000L;
        long rendered = presentationMillis(9_960_000_000L, now, elapsed);
        assert rendered == 14_960;
        for (long invalid : new long[]{0, Long.MIN_VALUE, now + 1, Long.MAX_VALUE})
            assert presentationMillis(invalid, now, elapsed) == 15_020;
        assert presentationMillis(1, now, 5_000_000L) == 5;

        long request = begin();
        long player = open(request, ADDRESS, 14_900, 15_000);
        assert event(request, player, PRESENTED, rendered, false) == ACCEPTED;
        assert release(request, player);
        long next = open(request, ADDRESS, 14_900, 15_000);
        assert event(request, player, PRESENTED, rendered, false) == IGNORED;
        long boundary = presentationMillis(10_000_000_000L, now, elapsed);
        assert event(request, next, PRESENTED, boundary, false) == EXPIRED;
        assert event(request, next, PRESENTED, rendered, false) == IGNORED;
        assert returned(request);
    }

    private static void recovery(int route, long window) {
        long request = begin();
        long player = open(request, route, 0, 0);
        assert event(request, player, PRESENTED, 100, false) == ACCEPTED;
        assert event(request, player, PRESENTED, 200, false) == IGNORED;
        long deadline = event(request, player, NETWORK, 1_000, false);
        assert deadline == 1_000 + window;
        assert release(request, player);

        player = open(request, route, 1_750, deadline);
        assert event(request, player, NETWORK, 1_800, true) == deadline;
        assert release(request, player);

        // Only sustained playback renews the budget. Setup time does not count.
        player = open(request, route, 2_000, deadline);
        assert event(request, player, CONNECTED, 2_100, false) == ACCEPTED;
        assert event(request, player, PRESENTED, deadline - 5_000, false) == ACCEPTED;
        assert event(request, player, NETWORK, deadline - 4_000, false) == deadline;
        assert release(request, player);

        player = open(request, route, deadline - 2_000, deadline);
        long frame = deadline - 1_000;
        assert event(request, player, PRESENTED, frame, false) == ACCEPTED;
        deadline = event(request, player, NETWORK, frame + 15_000, false);
        assert deadline == frame + 15_000 + window;
        assert release(request, player);

        player = open(request, route, deadline - 100, deadline);
        assert event(request, player, CONNECTED, deadline - 1, false) == ACCEPTED;
        assert event(request, player, PRESENTED, deadline, false) == EXPIRED;
        assert release(request, player);
        assert open(request, route, deadline, deadline) == EXPIRED;
        assert returned(request);
    }

    public static void main(String[] args) {
        assert peerStatus(true, true) == VERIFIED;
        assert peerStatus(false, true) == IDENTITY_ERROR;
        assert peerStatus(true, false) == REVOKED;
        cancelAndReconnect();
        terminalFailure();
        delayedPresentation();
        switchBeforeFirstFrame();
        recovery(ADDRESS, 15_000);
        recovery(BRIDGE, 65_000);
        long[] delays = {750, 1500, 3000, 4000, 4000};
        for (int i = 0; i < delays.length; i++) {
            assert retryDelay(i, delays[i] + 1, false) == delays[i];
            assert retryDelay(i, delays[i], false) == -1;
        }
        assert retryDelay(0, 751, true) == 0 && retryDelay(0, 750, true) == -1;
        assert retryDelay(1, 2000, true) == 1500;
        System.out.println("Android session JNI passed");
    }
}
