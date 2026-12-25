// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import static com.limelight.FlashLinkSession.*;

/** Host JVM exercising the Android JNI adapter and Dart's seat in one Rust library. */
public final class FlashLinkSessionTest {
    static { System.loadLibrary("flashlink_client"); }
    private static native long begin();
    private static native boolean returned(long request);

    private static long open(long request, long attempt, int route, long now) {
        return openLink(request, attempt, route, now,
                route == BRIDGE ? "direct" : route == PUBLIC ? "public" : "lan");
    }

    private static long setupFailed(long request, long attempt, long now, boolean network) {
        return preparationFailed(request, attempt, now, network ? NETWORK_ERROR : SETUP_ERROR);
    }

    private static long start(long request, int route, long now) {
        long attempt = prepare(request, 0, FIRST, now);
        assert request > 0 && attempt > 0;
        assert authorizing(request, attempt);
        assert snapshot(request, attempt).deadline == 0 && snapshot(request, attempt).retryCount == 0;
        assert open(request, attempt, route, now) == ACCEPTED;
        return attempt;
    }

    private static long next(long request, long previous, long now) {
        long attempt = prepare(request, previous, NEXT, now);
        assert attempt > previous && !authorizing(request, attempt);
        return attempt;
    }

    private static void cancelAndReconnect() {
        long a = begin();
        long first = prepare(a, 0, FIRST, 0);
        assert a > 0 && first > 0 && begin() == -2;
        assert prepare(a, 0, FIRST, 1) == IGNORED;
        assert prepare(a, first, MANUAL, 2) == IGNORED;
        assert open(a, first + 1, ADDRESS, 3) == IGNORED;
        assert open(a, first, ADDRESS, 4) == ACCEPTED;
        assert active(a, first) && !active(a, first + 1);
        assert open(a, first, BRIDGE, 10) == IGNORED;
        assert prepare(a, first, RECREATE, 11) == IGNORED;
        assert setupFailed(a, first, 12, true) == IGNORED;
        assert event(a, first, CLOSED, 20, false) == ACCEPTED;
        assert event(a, first, NETWORK, 21, false) == IGNORED;
        assert returned(a);

        // A late result from the cancelled request cannot stop the new player.
        // Long uptimes exercise jlong timestamps and deadlines on both JVM and ART.
        long now = 10_000_000_000L;
        long b = begin();
        long second = start(b, ADDRESS, now);
        assert b > a && !active(a, first) && active(b, second);
        assert !active(b + 1, second);
        assert event(a, first, PRESENTED, now + 1, false) == IGNORED;
        assert event(a, first, FAILED, now + 2, false) == IGNORED;
        assert finished(a, first, now + 3, false, false) == IGNORED && !returned(a);
        assert event(b, second, PRESENTED, now + 4, false) == ACCEPTED;
        assert event(b, second, CONNECTED, now + 5, false) == IGNORED;
        long limit = now + 6 + 15_000;
        assert event(b, second, NETWORK, now + 6, false) == limit;
        assert finished(b, second, now + 7, true, false) == limit;
        assert !active(b, second) && snapshot(b, second).deadline == limit;
        assert finished(b, second, now + 8, true, false) == IGNORED;
        assert returned(b);
    }

    private static void cancelPreparationAndBackoff() {
        for (boolean awaitingConsent : new boolean[]{false, true}) {
            long request = begin();
            long first = prepare(request, 0, FIRST, 10);
            assert first > 0;
            if (awaitingConsent) assert authorizing(request, first);
            cancel(request, first, 20);
            assert open(request, first, ADDRESS, 21) == IGNORED;
            assert setupFailed(request, first, 22, true) == IGNORED;
            long manual = prepare(request, first, MANUAL, 30);
            assert manual > first;
            cancel(request, first, 31); // Old Activity finishes after the new one starts.
            assert open(request, manual, ADDRESS, 32) == ACCEPTED;
            cancel(request, manual, 33); // Game now owns the teardown.
            assert active(request, manual);
            assert finished(request, manual, 34, false, false) == STOP;
            assert returned(request);
        }

        long request = begin();
        long first = interrupt(request, ADDRESS, false);
        cancel(request, first, 1_100);
        assert snapshot(request, first).deadline == 0 && snapshot(request, first).retryIn(1_101) == -1;
        assert prepare(request, first, NEXT, 1_750) == IGNORED;
        long manual = prepare(request, first, MANUAL, 1_751);
        assert manual > first && authorizing(request, manual);
        cancel(request, manual, 1_752);
        assert returned(request);
    }

    private static void switchBeforeFirstFrame() {
        assert tryAddresses(false, false);
        assert !tryAddresses(true, false) && !tryAddresses(false, true);
        long request = begin();
        long direct = start(request, PUBLIC, 0);
        assert event(request, direct, CONNECTED, 10, false) == ACCEPTED;
        assert event(request, direct, NETWORK, 20, false) == TRY_BRIDGE;
        // A stop hint is not permission to open another tunnel or player.
        assert prepare(request, direct, NEXT, 21) == IGNORED;
        assert open(request, direct, BRIDGE, 30) == IGNORED;
        assert finished(request, direct, 35, true, false) == TRY_BRIDGE;

        long preparing = next(request, direct, 40);
        long bridge = prepare(request, preparing, RECREATE, 41);
        assert bridge > preparing && !authorizing(request, bridge);
        assert open(request, preparing, BRIDGE, 42) == IGNORED;
        assert open(request, bridge, BRIDGE, 43) == ACCEPTED;
        assert event(request, direct, PRESENTED, 50, false) == IGNORED;
        assert finished(request, direct, 51, true, false) == IGNORED;
        assert event(request, bridge, NETWORK, 60, true) == TRY_RELAY;
        assert finished(request, bridge, 65, true, false) == TRY_RELAY;

        long relay = next(request, bridge, 70);
        assert open(request, relay, BRIDGE, 71) == ACCEPTED;
        assert event(request, relay, NETWORK, 80, false) == STOP;
        assert finished(request, relay, 81, true, false) == STOP;
        assert returned(request);

        for (int route : new int[]{ADDRESS, BRIDGE}) {
            request = begin();
            long player = start(request, route, 0);
            assert event(request, player, NETWORK, 10, false) == STOP;
            assert finished(request, player, 11, true, false) == STOP;
            assert returned(request);
        }
        for (int route : new int[]{ADDRESS, PUBLIC}) {
            request = begin();
            long player = start(request, route, 0);
            assert event(request, player, NETWORK, 10, true) == TRY_RELAY;
            assert event(request, player, PRESENTED, 11, false) == IGNORED;
            assert finished(request, player, 12, false, false) == STOP;
            assert prepare(request, player, NEXT, 13) == IGNORED;
            assert returned(request);
        }
    }

    private static void terminalFailure() {
        for (int reason : new int[]{FAILED, CLOSED}) {
            long request = begin();
            long player = start(request, PUBLIC, 50);
            assert event(request, player, reason, 90, true) == ACCEPTED;
            assert event(request, player, NETWORK, 91, true) == IGNORED;
            assert event(request, player, PRESENTED, 100, false) == IGNORED;
            assert finished(request, player, 101, true, false) == STOP;
            assert returned(request);

            // A decoder failure or close during teardown overrides a pending retry.
            request = begin();
            player = start(request, PUBLIC, 50);
            assert event(request, player, NETWORK, 90, false) == TRY_BRIDGE;
            assert event(request, player, reason, 91, false) == ACCEPTED;
            assert finished(request, player, 100, true, false) == STOP;
            assert returned(request);
        }
    }

    // Losing video at t = 1,000 sets an absolute limit of 16,000 or 66,000.
    private static long interrupt(long request, int route, boolean immediate) {
        long player = start(request, route, 0);
        assert event(request, player, PRESENTED, 100, false) == ACCEPTED;
        assert event(request, player, PRESENTED, 200, false) == IGNORED;
        long limit = route == BRIDGE ? 66_000 : 16_000;
        assert event(request, player, NETWORK, 1_000, false) == limit;
        assert prepare(request, player, NEXT, 1_000) == IGNORED;
        assert finished(request, player, 1_000, true, immediate) == limit;
        assert snapshot(request, player).deadline == limit && snapshot(request, player).retryCount == 0;
        assert snapshot(request, player).retryIn(1_000) == (immediate ? 0 : 750);
        return player;
    }

    private static void delayedPresentation() {
        // The clocks differ by 6 seconds. A frame rendered at 15,960 ms
        // reaches the UI at 16,020 ms, after the 16,000 ms deadline.
        long now = 10_020_000_000L, elapsed = 16_020_000_000L;
        long rendered = presentationMillis(9_960_000_000L, now, elapsed);
        assert rendered == 15_960;
        for (long invalid : new long[]{0, Long.MIN_VALUE, now + 1, Long.MAX_VALUE})
            assert presentationMillis(invalid, now, elapsed) == 16_020;
        assert presentationMillis(1, now, 5_000_000L) == 5;

        long boundary = presentationMillis(10_000_000_000L, now, elapsed);
        assert boundary == 16_000;
        for (long frame : new long[]{rendered, boundary}) {
            long request = begin();
            long first = interrupt(request, ADDRESS, false);
            long player = next(request, first, 15_900);
            assert open(request, player, ADDRESS, 15_900) == ACCEPTED;
            assert event(request, first, PRESENTED, rendered, false) == IGNORED;
            assert event(request, player, PRESENTED, frame, false) == (frame < boundary ? ACCEPTED : EXPIRED);
            assert event(request, player, PRESENTED, rendered, false) == IGNORED;
            assert returned(request);
        }
    }

    private static void setupAndManualRetry() {
        for (boolean network : new boolean[]{true, false}) {
            long request = begin();
            long first = prepare(request, 0, FIRST, 0);
            assert first > 0 && authorizing(request, first);
            assert setupFailed(request, first, 10, network) == STOP;
            assert prepare(request, first, NEXT, 11) == IGNORED;
            assert returned(request);
        }

        long request = begin();
        long first = interrupt(request, ADDRESS, false);
        assert prepare(request, first, MANUAL, 1_100) == IGNORED;
        assert snapshot(request, first).retryIn(1_749) == 1;
        assert prepare(request, first, NEXT, 1_749) == IGNORED;
        assert snapshot(request, first).retryIn(1_750) == 0;
        long preparing = next(request, first, 1_750);
        assert snapshot(request, preparing).retryCount == 1;
        long recreated = prepare(request, preparing, RECREATE, 1_780);
        assert recreated > preparing && !authorizing(request, recreated);
        assert snapshot(request, recreated).deadline == 16_000 && snapshot(request, recreated).retryCount == 1;
        assert setupFailed(request, preparing, 1_790, false) == IGNORED;
        assert setupFailed(request, recreated, 1_800, true) == 16_000;
        assert setupFailed(request, recreated, 1_801, true) == IGNORED;
        assert setupFailed(request, recreated, 1_802, false) == IGNORED;
        assert open(request, recreated, ADDRESS, 1_803) == IGNORED;
        assert snapshot(request, recreated).retryIn(1_803) == 1_497;
        assert prepare(request, recreated, NEXT, 3_299) == IGNORED;
        long retry = next(request, recreated, 3_300);
        assert snapshot(request, retry).retryCount == 2;
        assert setupFailed(request, retry, 3_310, false) == STOP;
        assert prepare(request, retry, NEXT, 3_311) == IGNORED;

        long manual = prepare(request, retry, MANUAL, 3_320);
        assert manual > retry && snapshot(request, manual).deadline == 0 && snapshot(request, manual).retryCount == 0;
        assert prepare(request, retry, MANUAL, 3_321) == IGNORED;
        assert setupFailed(request, retry, 3_322, true) == IGNORED;
        assert open(request, manual, ADDRESS, 16_001) == ACCEPTED;
        assert event(request, manual, CLOSED, 16_002, false) == ACCEPTED;
        assert finished(request, manual, 16_003, false, false) == STOP;
        assert returned(request);
    }

    private static void recoveryBoundaries() {
        long request = begin();
        long player = start(request, ADDRESS, 0);
        assert event(request, player, PRESENTED, 100, false) == ACCEPTED;
        assert event(request, player, NETWORK, 1_000, false) == 16_000;
        // The player consumed the entire budget while shutting down.
        assert finished(request, player, 16_000, true, false) == EXPIRED;
        assert returned(request);

        for (boolean presented : new boolean[]{false, true}) {
            request = begin();
            long prior = interrupt(request, ADDRESS, false);
            long current = next(request, prior, 1_750);
            assert open(request, current, ADDRESS, 1_750) == ACCEPTED;
            assert event(request, current, TIMEOUT, 15_999, false) == IGNORED;
            if (presented) assert event(request, current, PRESENTED, 15_999, false) == ACCEPTED;
            assert event(request, prior, TIMEOUT, 16_000, false) == IGNORED;
            assert event(request, current, TIMEOUT, 16_000, false) == (presented ? IGNORED : EXPIRED);
            assert event(request, current, TIMEOUT, 16_001, false) == IGNORED;
            assert prepare(request, current, MANUAL, 16_002) == IGNORED;
            assert finished(request, current, 16_003, false, false) == (presented ? STOP : EXPIRED);
            assert prepare(request, current, MANUAL, 16_004) > current;
            assert returned(request);
        }

        request = begin();
        long first = interrupt(request, ADDRESS, true);
        player = next(request, first, 1_000);
        assert open(request, player, ADDRESS, 1_000) == ACCEPTED;
        assert event(request, player, NETWORK, 1_100, true) == 16_000;
        assert finished(request, player, 1_100, true, true) == 16_000;
        assert snapshot(request, player).retryIn(1_100) == 1_500; // Only the first relay can skip backoff.
        long preparing = next(request, player, 13_000);
        assert setupFailed(request, preparing, 13_000, true) == 16_000;
        assert snapshot(request, preparing).retryIn(13_000) == -1; // 3 s left, 3 s delay.
        assert prepare(request, preparing, NEXT, 15_999) == IGNORED;
        assert prepare(request, preparing, NEXT, 16_000) == EXPIRED;
        assert returned(request);

        for (boolean networkFailure : new boolean[]{false, true}) {
            request = begin();
            first = interrupt(request, ADDRESS, false);
            preparing = next(request, first, 15_900);
            assert snapshot(request, preparing).deadline == 16_000;
            if (networkFailure) {
                assert setupFailed(request, preparing, 16_000, true) == EXPIRED;
            } else {
                assert open(request, preparing, BRIDGE, 16_000) == EXPIRED;
                // Until Java closes the prepared channel, a manual retry must wait.
                assert prepare(request, preparing, MANUAL, 16_001) == IGNORED;
                cancel(request, preparing, 16_002);
            }
            long manual = prepare(request, preparing, MANUAL, 16_003);
            assert manual > preparing && snapshot(request, manual).deadline == 0;
            assert open(request, manual, ADDRESS, 16_004) == ACCEPTED;
            assert finished(request, manual, 16_005, false, false) == STOP;
            assert returned(request);
        }
    }

    private static void briefPlaybackAfterSwitch() {
        // Switching players 14.9 s into direct recovery cannot buy a 65 s window.
        long request = begin();
        long first = interrupt(request, ADDRESS, false);
        long preparing = next(request, first, 1_750);
        long bridge = prepare(request, preparing, RECREATE, 15_900);
        assert bridge > preparing && !authorizing(request, bridge);
        assert open(request, preparing, ADDRESS, 15_910) == IGNORED;
        assert open(request, bridge, BRIDGE, 15_920) == ACCEPTED;
        assert snapshot(request, bridge).deadline == 16_000;
        assert event(request, bridge, PRESENTED, 15_950, false) == ACCEPTED;
        assert event(request, bridge, NETWORK, 16_001, false) == EXPIRED;
        assert returned(request);

        // 14.9 s of actual video is also just short of the renewal threshold.
        request = begin();
        first = interrupt(request, BRIDGE, false);
        long direct = next(request, first, 1_750);
        assert open(request, direct, ADDRESS, 1_750) == ACCEPTED;
        assert event(request, direct, PRESENTED, 2_000, false) == ACCEPTED;
        assert event(request, direct, NETWORK, 16_900, false) == 66_000;
        assert finished(request, direct, 17_100, true, false) == 66_000;
        assert snapshot(request, direct).retryIn(17_100) == 1_500;
        assert returned(request);
    }

    private static void recovery(int route, long window) {
        long request = begin();
        long first = interrupt(request, route, false);
        long limit = 1_000 + window;
        long player = next(request, first, 1_750);
        assert open(request, player, route, 1_750) == ACCEPTED;
        assert event(request, player, NETWORK, 1_800, true) == limit;
        assert finished(request, player, 1_800, true, false) == limit;

        // Only sustained playback renews the budget. Setup time does not count.
        player = next(request, player, 3_300);
        assert open(request, player, route, 3_300) == ACCEPTED;
        assert event(request, player, CONNECTED, 3_400, false) == ACCEPTED;
        assert event(request, player, PRESENTED, limit - 8_000, false) == ACCEPTED;
        assert event(request, player, NETWORK, limit - 7_000, false) == limit;
        assert finished(request, player, limit - 7_000, true, false) == limit;

        player = next(request, player, limit - 4_000);
        assert open(request, player, route, limit - 4_000) == ACCEPTED;
        long frame = limit - 1_000;
        assert event(request, player, PRESENTED, frame, false) == ACCEPTED;
        long lostAt = frame + 15_000;
        limit = lostAt + window;
        assert event(request, player, NETWORK, lostAt, false) == limit;
        assert finished(request, player, lostAt, true, false) == limit;
        assert snapshot(request, player).retryCount == 0 && snapshot(request, player).retryIn(lostAt) == 750;

        player = next(request, player, limit - 100);
        assert open(request, player, route, limit - 100) == ACCEPTED;
        assert event(request, player, CONNECTED, limit - 1, false) == ACCEPTED;
        assert event(request, player, PRESENTED, limit, false) == EXPIRED;
        assert finished(request, player, limit, true, false) == EXPIRED;
        assert returned(request);
    }

    private static void snapshots() {
        long request = begin();
        long first = prepare(request, 0, FIRST, 100);
        Snapshot preparing = snapshot(request, first);
        assert preparing.phase.equals("preparing") && preparing.canCancel && !preparing.canRetry;
        assert openLink(request, first, ADDRESS, 101, "personal_turn") == IGNORED;
        assert openLink(request, first, BRIDGE, 102, "personal_turn") == ACCEPTED;
        Snapshot starting = snapshot(request, first);
        assert starting.path.equals("personal_turn") && starting.transport.equals("quic-v2");
        assert event(request, first, CONNECTED, 103, false) == ACCEPTED;
        assert snapshot(request, first).phase.equals("waiting_for_frame");
        assert event(request, first, PRESENTED, 104, false) == ACCEPTED;
        assert snapshot(request, first).phase.equals("playing") && starting.phase.equals("starting");
        assert event(request, first, NETWORK, 105, false) == 65_105;
        assert finished(request, first, 106, true, false) == 65_105;
        Snapshot waiting = snapshot(request, first);
        assert waiting.path.isEmpty() && waiting.transport.isEmpty() && waiting.phase.equals("backoff");
        assert waiting.deadline == 65_105 && waiting.retryAt == 856 && !waiting.canRetry;
        long second = next(request, first, 856);
        assert snapshot(request, first) == null;
        assert openLink(request, second, BRIDGE, 857, "relay") == ACCEPTED;
        assert snapshot(request, second).transport.equals("bridge-v1");
        assert event(request, second, FAILED, 858, false) == ACCEPTED;
        assert finished(request, second, 859, false, false) == STOP;
        Snapshot ended = snapshot(request, second);
        assert ended.phase.equals("finished") && ended.failure.equals("player");
        assert ended.canRetry && !ended.canCancel && ended.deadline == 0 && ended.path.isEmpty();
        long third = prepare(request, second, MANUAL, 900);
        assert snapshot(request, third).failure.isEmpty() && !snapshot(request, third).canRetry;
        assert returned(request) && snapshot(request, third) == null;
    }

    private static void rejectedDuringRecovery(int kind, String expected) {
        long request = begin();
        long first = interrupt(request, BRIDGE, false);
        long second = next(request, first, 1_750);
        assert preparationFailed(request, second, 1_751, kind) == STOP;
        Snapshot view = snapshot(request, second);
        assert view.failure.equals(expected);
        assert view.canRetry && view.retryAt == -1 && view.deadline == 0;
        assert prepare(request, second, NEXT, 2_501) == IGNORED;
        assert returned(request);
    }

    private static void peerRejections() {
        for (String reason : new String[]{"identity", "revoked"}) {
            // Handshake failure, before the route owns a usable tunnel.
            try {
                FlashLinkWanProbe.checkQuicPeer("state=" + reason);
                throw new AssertionError("peer rejection lost");
            } catch (FlashLinkWanProbe.PeerRejected e) {
                rejectedDuringRecovery(FlashLinkWanProbe.preparationKind(e, false, 0), reason);
            }
            // A ready tunnel can also be rejected while the Activity is paused.
            String status = "state=" + reason + " video_rx=0 audio_rx=0 control_tx=0 control_rx=0"
                    + " video_bytes=0 path=personal_turn transport=quic-v2";
            int failure = FlashLinkWanProbe.quicFailure(status);
            rejectedDuringRecovery(failure, reason);
            rejectedDuringRecovery(FlashLinkWanProbe.preparationKind(
                    new java.io.IOException("closed"), false, failure), reason);
        }
        for (int status : new int[]{401, 403}) {
            try {
                FlashLinkWanProbe.checkPairedHttp(status);
                throw new AssertionError("host refusal lost");
            } catch (FlashLinkWanProbe.PeerRejected e) {
                rejectedDuringRecovery(FlashLinkWanProbe.preparationKind(e, false, 0), "revoked");
            }
        }
        assert !FlashLinkWanProbe.authorizationRejected(503);
        assert FlashLinkWanProbe.quicFailure("state=timeout") == NETWORK_ERROR;
        assert FlashLinkWanProbe.quicFailure("state=ready") == 0;
    }

    private static void pairingTimeoutAndBack() {
        for (boolean back : new boolean[]{false, true}) {
            long request = begin();
            long first = prepare(request, 0, FIRST, 0);
            assert preparationFailed(request, first, 1, PAIRING_TIMEOUT) == IGNORED;
            assert authorizing(request, first);
            if (back) {
                cancel(request, first, 89_999);
                assert preparationFailed(request, first, 90_000, PAIRING_TIMEOUT) == IGNORED;
            } else {
                assert preparationFailed(request, first, 90_000, PAIRING_TIMEOUT) == STOP;
                cancel(request, first, 90_001);
            }
            Snapshot view = snapshot(request, first);
            assert view.phase.equals("finished") && view.canRetry;
            assert view.failure.equals(back ? "cancelled" : "pairing_timeout");
            long next = prepare(request, first, MANUAL, 90_002);
            assert next > first && authorizing(request, next);
            assert preparationFailed(request, first, 90_003, PAIRING_TIMEOUT) == IGNORED;
            assert snapshot(request, next).failure.isEmpty() && returned(request);
        }
    }

    private static void discoveryCertificatesAndDesktop() {
        byte[] der = "abc".getBytes(java.nio.charset.StandardCharsets.UTF_8);
        String hostId = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        String otherId = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert hostId.equals(certificateFingerprint(der));
        assert certificateFingerprint(new byte[0]) == null;
        assert certificateFingerprint(null) == null;
        assert verifyCertificate(hostId, der);
        assert !verifyCertificate(otherId, der);
        assert !verifyCertificate(hostId, new byte[0]);
        assert !verifyCertificate(null, der);
        assert !verifyCertificate(hostId, null);

        assert "BA78 16BF 8F01 0071".equals(confirmationCode(hostId, "0071"));
        assert confirmationCode("short", "0071") == null;
        assert confirmationCode(hostId.toUpperCase(java.util.Locale.ROOT), "0071") == null;
        assert confirmationCode(hostId, "071") == null;
        assert confirmationCode(hostId, "12a4") == null;
        assert confirmationCode(null, "0071") == null;

        byte[] sourceIp = new byte[]{(byte) 192, (byte) 168, 1, 20};
        byte[] valid = ("FLASHLINK_HOST/1 nonce123 47989 " + hostId + "  办公电脑 01 \n")
                .getBytes(java.nio.charset.StandardCharsets.UTF_8);
        DiscoveredHost found = parseDiscovery(valid, valid.length, "nonce123", sourceIp, null);
        assert found != null && hostId.equals(found.id) && "办公电脑 01".equals(found.name)
                && "192.168.1.20:47989".equals(found.host) && found.port == 47989;
        DiscoveredHost matched = parseDiscovery(valid, valid.length, "nonce123", sourceIp, hostId);
        assert matched != null && hostId.equals(matched.id);
        assert parseDiscovery(valid, valid.length, "nonce123", sourceIp, otherId) == null;
        assert parseDiscovery(valid, valid.length, "wrong", sourceIp, null) == null;
        assert parseDiscovery(valid, valid.length, "", sourceIp, null) == null;
        assert parseDiscovery(valid, 0, "nonce123", sourceIp, null) == null;
        assert parseDiscovery(valid, valid.length + 1, "nonce123", sourceIp, null) == null;
        assert parseDiscovery(valid, valid.length, "nonce123", new byte[]{127, 0, 1}, null) == null;
        byte[] oversized = new byte[512];
        assert parseDiscovery(oversized, oversized.length, "nonce123", sourceIp, null) == null;
        for (String bad : new String[]{
                "FLASHLINK_HOST/1 nonce123 +47989 " + hostId + " PC\n",
                "FLASHLINK_HOST/1 nonce123 1031 " + hostId + " PC\n",
                "FLASHLINK_HOST/1 nonce123 65515 " + hostId + " PC\n",
                "FLASHLINK_HOST/1 nonce123 47989 " + hostId + " PC\u202Efake\n",
                "FLASHLINK_HOST/1 nonce123 47989 " + hostId + " PC\u200B\n",
                "FLASHLINK_HOST/1 nonce123 47989 " + hostId + " PC\n".replace("\n", ""),
        }) {
            byte[] packet = bad.getBytes(java.nio.charset.StandardCharsets.UTF_8);
            assert parseDiscovery(packet, packet.length, "nonce123", sourceIp, null) == null;
        }
        byte[] invalidUtf8 = ("FLASHLINK_HOST/1 nonce123 47989 " + hostId + " ")
                .getBytes(java.nio.charset.StandardCharsets.US_ASCII);
        byte[] corrupt = java.util.Arrays.copyOf(invalidUtf8, invalidUtf8.length + 3);
        corrupt[invalidUtf8.length] = (byte) 0xff;
        corrupt[invalidUtf8.length + 1] = (byte) 0xfe;
        corrupt[invalidUtf8.length + 2] = '\n';
        assert parseDiscovery(corrupt, corrupt.length, "nonce123", sourceIp, null) == null;

        int[] ids = {11, -42, 99};
        String[] names = {null, "desktop", "Steam"};
        DesktopChoice launch = selectDesktop(0, ids, names);
        assert launch != null && launch.state == DESKTOP_LAUNCH && launch.appId == -42;
        DesktopChoice resume = selectDesktop(-42, ids, names);
        assert resume != null && resume.state == DESKTOP_RESUME && resume.appId == -42;
        DesktopChoice busy = selectDesktop(99, ids, names);
        assert busy != null && busy.state == DESKTOP_BUSY && busy.appId == 0;
        DesktopChoice missing = selectDesktop(0, new int[]{11}, new String[]{"Steam"});
        assert missing != null && missing.state == DESKTOP_MISSING && missing.appId == 0;
        DesktopChoice mismatched = selectDesktop(0, new int[]{11, 22}, new String[]{"Desktop"});
        assert mismatched != null && mismatched.state == DESKTOP_MISSING;
        DesktopChoice nullInput = selectDesktop(0, null, null);
        assert nullInput != null && nullInput.state == DESKTOP_MISSING;
    }

    private static void wanOneTimePairCodeLifecycle() {
        String hostId = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert "ABCD2345".equals(normalizePairCode(" abcd-2345 "));
        assert normalizePairCode("ABCD-0001") == null;
        assert normalizePairCode("ABC") == null;
        assert normalizePairCode(null) == null;

        assert registrationRetryDelay(false, 404, 0) == -1;
        assert registrationRetryDelay(true, 403, 0) == -1;
        assert registrationRetryDelay(true, 404, 500) == 400;
        assert registrationRetryDelay(true, 404, 2_000) == 1_500;
        assert registrationRetryDelay(true, 404, 29_500) == 500;
        assert registrationRetryDelay(true, 404, 30_000) == -1;
        assert registrationRetryDelay(true, 404, -1) == -1;

        assert bridgeProbeDecision(null, "u1", true, 0) == BRIDGE_RESTORE;
        assert bridgeProbeDecision("u1", "u1", true, 0) == BRIDGE_RESTORE;
        assert bridgeProbeDecision("old", "u1", true, 0) == BRIDGE_IDENTITY_ERROR;
        assert bridgeProbeDecision("u1", "u1", false, 0) == BRIDGE_REVOKED;
        assert bridgeProbeDecision("u1", null, false, AUTH_REVOKED) == BRIDGE_REVOKED;
        assert bridgeProbeDecision("u1", null, false, NETWORK_ERROR) == BRIDGE_FAILED;
        assert bridgeProbeDecision(null, "u1", false, 0) == BRIDGE_AUTHORIZE;
        assert bridgeProbeDecision(null, null, false, AUTH_REVOKED) == BRIDGE_AUTHORIZE;
        assert bridgeProbeDecision(null, null, false, NETWORK_ERROR) == BRIDGE_AUTHORIZE;
        assert bridgeProbeDecision(null, null, false, IDENTITY_CHANGED) == BRIDGE_IDENTITY_ERROR;

        // 1. Failure BEFORE commit consumes the one-time code and blocks manual retry.
        long reqFail = begin();
        assert !stagePairCode(reqFail, "bad-0001");
        assert stagePairCode(reqFail, "abcd-2345");
        assert !stagePairCode(reqFail, "efgh-6789"); // Cannot overwrite staged code.
        long first = prepare(reqFail, 0, FIRST, 10);
        assert first > 0;
        assert "ABCD2345".equals(redeemPairCode(reqFail, first));
        assert redeemPairCode(reqFail, first) == null; // Strictly single-use.
        assert authorizing(reqFail, first);
        assert preparationFailed(reqFail, first, 20, SETUP_ERROR) == STOP;
        Snapshot failed = snapshot(reqFail, first);
        assert failed != null && failed.needsPairCode && !failed.canRetry;
        assert prepare(reqFail, first, MANUAL, 30) == IGNORED;
        assert committedHostId(reqFail) == null;
        assert returned(reqFail);

        // 2. Failure AFTER commit clears needsPairCode and retries as the paired host.
        long reqCommit = begin();
        assert stagePairCode(reqCommit, "wxyz-7892");
        long attempt = prepare(reqCommit, 0, FIRST, 100);
        assert "WXYZ7892".equals(redeemPairCode(reqCommit, attempt));
        assert authorizing(reqCommit, attempt);
        assert !commitPairing(reqCommit, attempt + 1, hostId, "Studio PC");
        assert !commitPairing(reqCommit, attempt, "not-a-digest", "Studio PC");
        assert commitPairing(reqCommit, attempt, hostId, "Studio PC");
        assert hostId.equals(committedHostId(reqCommit));
        assert "Studio PC".equals(committedHostName(reqCommit));
        assert preparationFailed(reqCommit, attempt, 120, NETWORK_ERROR) == STOP;
        Snapshot postCommit = snapshot(reqCommit, attempt);
        assert postCommit != null && !postCommit.needsPairCode && postCommit.canRetry;
        long retried = prepare(reqCommit, attempt, MANUAL, 130);
        assert retried > attempt;
        assert redeemPairCode(reqCommit, retried) == null;
        assert openLink(reqCommit, retried, BRIDGE, 140, "direct") == ACCEPTED;
        assert event(reqCommit, retried, PRESENTED, 150, false) == ACCEPTED;
        long deadline = event(reqCommit, retried, NETWORK, 1_000, false);
        assert deadline == 66_000;
        assert finished(reqCommit, retried, 1_000, true, false) == 66_000;
        long recovered = prepare(reqCommit, retried, NEXT, 1_750);
        assert recovered > retried;
        assert hostId.equals(committedHostId(reqCommit));
        assert "Studio PC".equals(committedHostName(reqCommit));
        assert redeemPairCode(reqCommit, recovered) == null;
        long recreated = prepare(reqCommit, recovered, RECREATE, 1_760);
        assert recreated > recovered && hostId.equals(committedHostId(reqCommit));
        assert openLink(reqCommit, recreated, BRIDGE, 1_770, "direct") == ACCEPTED;
        assert finished(reqCommit, recreated, 1_780, false, false) == STOP;
        assert returned(reqCommit);
    }

    public static void main(String[] args) {
        boolean enabled = false;
        assert (enabled = true);
        if (!enabled) throw new AssertionError("Session tests require assertions");
        discoveryCertificatesAndDesktop();
        wanOneTimePairCodeLifecycle();
        snapshots();
        long timed = begin();
        long stale = interrupt(timed, ADDRESS, false);
        assert event(timed, stale, TIMEOUT, 16_000, false) == IGNORED;
        assert event(timed, stale, SETUP_TIMEOUT, 16_000, false) == EXPIRED;
        assert snapshot(timed, stale).failure.equals("expired") && returned(timed);
        peerRejections();
        pairingTimeoutAndBack();
        assert peerStatus(true, true) == VERIFIED;
        assert peerStatus(false, true) == IDENTITY_ERROR;
        assert peerStatus(true, false) == REVOKED;
        cancelAndReconnect();
        cancelPreparationAndBackoff();
        terminalFailure();
        delayedPresentation();
        switchBeforeFirstFrame();
        setupAndManualRetry();
        recoveryBoundaries();
        briefPlaybackAfterSwitch();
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
