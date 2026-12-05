// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Host-JVM regression test for the exact recovery policy used by the Android APK. */
public final class FlashLinkReconnectTest {
    public static void main(String[] args) {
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
        System.out.println("Android recovery policy passed");
    }
}
