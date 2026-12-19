// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Host-JVM regression test for the exact recovery policy used by the Android APK. */
public final class FlashLinkReconnectTest {
    private static void registration() throws Exception {
        FlashLinkReconnect recovery = new FlashLinkReconnect();
        FlashLinkTurn automatic = new FlashLinkTurn("turn.test", 3478, "user", "secret", false);
        FlashLinkTurn required = new FlashLinkTurn("turn.test", 3478, "user", "secret", true);
        byte[] original = FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, automatic, "");
        assert !recovery.samePlayback(original);
        recovery.playbackScope = original;
        assert recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, automatic, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("other", "uuid", "client", "uid", null, automatic, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "new", "client", "uid", null, automatic, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "new", "uid", null, automatic, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "new", null, automatic, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, required, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, null, ""));
        assert !recovery.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, automatic, "pc.test"));

        assert !recovery.retryLocate("locate", 404, 0, false); // First connection
        assert !recovery.retryRegistration(0, false);
        recovery.interrupted(0, FlashLinkReconnect.WAN_WINDOW_MS);
        assert !recovery.retryRegistration(750, true);
        assert !recovery.retryRegistration(FlashLinkReconnect.WAN_WINDOW_MS, false);
        assert recovery.retryRegistration(750, false);
        assert recovery.waitingForRegistration();
        for (int i = 1; i < 8; i++) assert recovery.retryLocate("locate", 404, i * 4000L, false);
        assert !recovery.retryRegistration(33000, false);
        recovery.interrupted(0, FlashLinkReconnect.WAN_WINDOW_MS);
        assert !recovery.retryLocate("locate", 404, 750, true); // Cancelled
        assert !recovery.retryLocate("offer", 404, 750, false);
        assert !recovery.retryLocate("read", 404, 750, false);
        for (int status : new int[]{400, 401, 403, 409}) {
            assert !recovery.retryLocate("locate", status, 750, false);
        }
        assert !recovery.waitingForRegistration();
        long now = 750;
        for (long expected : new long[]{1500, 3000, 4000, 4000}) {
            recovery.attempts++;
            assert recovery.retryLocate("locate", 404, now, false);
            assert recovery.waitingForRegistration() && recovery.nextDelay(now) == expected;
            now += expected;
        }
        // Host registered on the next 9 s poll. Proceed to a fresh offer within the same budget.
        recovery.located();
        assert !recovery.waitingForRegistration() && recovery.deadline == 65000;

        recovery.interrupted(0, 65000);
        now = 750;
        for (int i = 0; i < 8; i++) {
            recovery.attempts++;
            assert recovery.retryLocate("locate", 404, now, false);
            now += recovery.nextDelay(now);
        }
        assert now < recovery.deadline && !recovery.retryLocate("locate", 404, now, false);
        recovery.interrupted(0, 15000);
        recovery.attempts = 3;
        assert !recovery.retryLocate("locate", 404, 11000, false); // No time for the next backoff
        assert !recovery.retryLocate("locate", 404, 15000, false);
    }

    private static FlashLinkStreamMetrics.VideoWindow sample(long duration, int received, int rendered,
                                                             int lost, int decodeMs) {
        return new FlashLinkStreamMetrics.VideoWindow(duration, received, rendered, lost, decodeMs, 100_000);
    }

    private static void tunnelLoss() {
        for (String sample : new String[]{"state=ready", "state=connecting",
                "state=ready video_rx=0 audio_rx=0 control_tx=0 control_rx=0 video_bytes=0"})
            assert FlashLinkReconnect.tunnelStatus(sample) == FlashLinkReconnect.TunnelStatus.WAIT;
        for (String sample : new String[]{"state=timeout", "state=network",
                "state=timeout video_rx=25 audio_rx=9 control_tx=7 control_rx=5 video_bytes=2000"})
            assert FlashLinkReconnect.tunnelStatus(sample) == FlashLinkReconnect.TunnelStatus.LOST;
        for (String sample : new String[]{null, "", "state=network bogus", "state=identity",
                "state=closed", "state=revoked", "state=binding", "state=protocol", "state=unknown",
                "state=cancelled", "state=no_response", "state=ice_no_response"})
            assert FlashLinkReconnect.tunnelStatus(sample) == FlashLinkReconnect.TunnelStatus.STOP;

        FlashLinkReconnect r = new FlashLinkReconnect();
        assert r.recoveryElapsed(100) == -1;
        r.interrupted(100, 65100);
        assert r.recoveryElapsed(99) == -1;
        assert r.recoveryElapsed(100) == 0;
        assert r.recoveryElapsed(2100) == 2000;
        for (String reason : new String[]{"direct_lost", "direct_degraded"}) {
            r.interrupted(0, 65000);
            r.playbackScope = null;
            r.requestRelay(reason);
            assert r.nextDelay(0) == 750;
            r.playbackScope = new byte[]{1};
            assert r.nextDelay(0) == 0 && r.nextDelay(64999) == -1;
            assert r.retryRegistration(5, false) && r.nextDelay(5) == 750;
            r.attempts++;
            assert r.nextDelay(20) == 1500 && r.deadline == 65000;
        }
        r.interrupted(0, 65000);
        r.requestRelay("relay_reconnect");
        assert r.nextDelay(0) == 750;
    }

    private static void personalRelay() {
        FlashLinkReconnect r = new FlashLinkReconnect();
        r.requestRelay("direct_lost");
        assert r.relayReason() == null;
        r.interrupted(0, FlashLinkReconnect.WAN_WINDOW_MS);
        for (String value : new String[]{"", "timeout", "revoked", "identity", "cancelled", null}) {
            r.requestRelay(value);
            assert r.relayReason() == null;
        }
        for (String value : new String[]{"direct_lost", "direct_degraded", "relay_reconnect", "ice_no_response"}) {
            r.requestRelay(value);
            assert value.equals(r.relayReason());
            assert r.deadline == FlashLinkReconnect.WAN_WINDOW_MS && r.attempts == 0;
        }
        r.interrupted(0, FlashLinkReconnect.WAN_WINDOW_MS);
        assert r.relayReason() == null;

        FlashLinkReconnect.RelayHealth health = new FlashLinkReconnect.RelayHealth();
        FlashLinkStreamMetrics.VideoWindow poor = sample(1000, 48, 47, 12, 100);
        for (int second = 1; second <= 7; second++)
            assert !health.degraded(second * 1000L, poor, 60, true, true);
        assert health.degraded(8000, poor, 60, true, true);
        for (FlashLinkStreamMetrics.VideoWindow ignored : new FlashLinkStreamMetrics.VideoWindow[]{
                sample(1000, 49, 48, 11, 100), sample(1000, 4, 4, 2, 25), sample(1000, 48, 8, 12, 100),
                sample(1000, 48, 47, 12, 1100), sample(3500, 48, 47, 12, 100), sample(800, 48, 47, 12, 100)}) {
            for (int i = 0; i < 10; i++) assert !health.degraded(9000L + i * 1000, ignored, 60, true, true);
        }
        long now = 20000;
        for (int i = 0; i < 7; i++) assert !health.degraded(now += 1000, poor, 60, true, true);
        assert !health.degraded(now += 1000, poor, 60, false, true);
        for (int i = 0; i < 7; i++) assert !health.degraded(now += 1000, poor, 60, true, true);
        assert !health.degraded(now += 1000, poor, 60, true, false);
        for (int i = 0; i < 7; i++) assert !health.degraded(now += 1000, poor, 60, true, true);
        assert !health.degraded(now += 3000, poor, 60, true, true);
        health.reset();
        for (int i = 0; i < 7; i++) assert !health.degraded(now += 1000, poor, 60, true, true);
        assert health.degraded(now + 1000, poor, 60, true, true);
    }

    public static void main(String[] args) throws Exception {
        tunnelLoss();
        personalRelay();
        registration();
        FlashLinkReconnect.PlaybackLoss wan = new FlashLinkReconnect.PlaybackLoss();
        wan.record(5000, 1000, 0, true);
        assert wan.takeDeadline(true) == 70000;
        wan.record(9000, 8500, 70000, true);
        assert wan.takeDeadline(true) == 70000; // Failed ICE retries share the original budget.
        FlashLinkReconnect.PlaybackLoss pip = new FlashLinkReconnect.PlaybackLoss();
        assert pip.takeDeadline(true) == 0;
        pip.record(5000, 1000, 0);
        assert pip.takeDeadline(false) == 0;
        pip.record(7000, 1000, 0);
        assert pip.takeDeadline(true) == 20000; // Original deadline, even when resumed after expiry.
        assert pip.takeDeadline(true) == 0;
        pip.record(10000, 9000, 15000);
        assert pip.takeDeadline(true) == 15000; // An unstable recovery retains its deadline.
        pip.record(40000, 20000, 15000);
        assert pip.takeDeadline(true) == 55000; // A stable session starts a fresh recovery window.

        FlashLinkReconnect retry = new FlashLinkReconnect();
        retry.interrupted(1000, 0);
        assert retry.deadline == 16000;
        long now = 1000;
        for (long expected : new long[]{750, 1500, 3000, 4000, 4000}) {
            long delay = retry.nextDelay(now);
            assert delay == expected;
            now += delay;
            retry.attempts++;
        }
        assert retry.nextDelay(now) == -1;
        // A second interruption during the same recovery must not extend the deadline.
        retry.interrupted(15000, 16000);
        assert retry.nextDelay(15000) == 750;
        assert retry.nextDelay(15250) == -1;
        assert retry.nextDelay(16500) == -1;
        for (int code : new int[]{-1, -100, 101, 104, 110, 113}) {
            assert FlashLinkReconnect.transportLost(code);
        }
        for (int code : new int[]{0, -101, -102, -103, -104, 401, 403, 0x80030023}) {
            assert !FlashLinkReconnect.transportLost(code);
        }
        assert FlashLinkReconnect.retryHandshake(false, true, 110); // ENet timeout
        assert FlashLinkReconnect.retryHandshake(true, false, 111); // RTSP connection refused
        assert FlashLinkReconnect.retryHandshake(true, false, 104); // Truncated encrypted RTSP reply
        assert !FlashLinkReconnect.retryHandshake(true, false, -1); // Authentication or protocol error
        assert !FlashLinkReconnect.retryHandshake(false, true, -1);
        assert !FlashLinkReconnect.retryHandshake(false, false, 110);
        for (int code : new int[]{0, 401, 403, 500, -101}) {
            assert !FlashLinkReconnect.retryHandshake(true, false, code);
            assert !FlashLinkReconnect.retryHandshake(false, true, code);
            // Application HTTPS failures include TLS and XML errors with code zero.
            assert !FlashLinkReconnect.retryHandshake(false, false, code);
        }
        // With only the public video port blocked, audio starts normally. ENet (-1) or
        // the loss-stats sender (EAGAIN) can beat the video thread's timeout (-100).
        for (int code : new int[]{-1, 11, -100, 110}) {
            assert FlashLinkReconnect.retryBeforeFirstFrame(true, false, code);
            assert !FlashLinkReconnect.retryBeforeFirstFrame(true, true, code);
            assert !FlashLinkReconnect.retryBeforeFirstFrame(false, false, code);
        }
        for (int code : new int[]{0, -101, -102, -103, -104, 0x80030023}) {
            assert !FlashLinkReconnect.retryBeforeFirstFrame(true, false, code);
        }
        System.out.println("Android recovery policy passed");
    }
}
