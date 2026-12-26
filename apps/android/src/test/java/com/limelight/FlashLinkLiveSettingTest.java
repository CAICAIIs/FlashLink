// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkLiveSettingTest {
    private static final class Host implements FlashLinkLiveSetting.Listener {
        final FlashLinkLiveSetting control;
        Host() { this(FlashLinkLiveSetting.Kind.BITRATE); }
        Host(FlashLinkLiveSetting.Kind kind) { control = new FlashLinkLiveSetting(kind, this); }
        int id, target, effective, sends;
        FlashLinkLiveSetting.Result last;

        @Override public void send(int id, int kbps) {
            assert id != 0 && id != this.id;
            this.id = id;
            target = kbps;
            sends++;
        }
        @Override public void result(FlashLinkLiveSetting.Result result, int kbps) {
            last = result;
            effective = kbps;
        }
    }

    private static void retryAfterCaptureChange(FlashLinkLiveSetting.Kind kind, int current, int next) {
        Host host = new Host(kind);
        for (int transientStatus : new int[]{2, 3}) {
            host.control.probe();
            int id = host.id;
            host.control.response(id, transientStatus, 0);
            assert host.control.state() == FlashLinkLiveSetting.State.NEW;
            assert host.id == id; // No retry loop in the response handler.
        }
        host.control.probe();
        int oldId = host.id;
        host.control.response(oldId, 1, 0);
        host.control.probe();
        assert host.control.state() == FlashLinkLiveSetting.State.UNAVAILABLE && host.sends == 3;
        host.control.displayChanged();
        host.control.probe();
        host.control.displayChanged();
        host.control.probe();
        assert host.sends == 4 && host.target == 0;
        host.control.response(oldId, 1, 0);
        host.control.response(host.id, 0, current);
        assert host.control.set(next);
        host.control.displayChanged();
        host.control.probe();
        assert host.sends == 5 && host.target == next;
        host.control.response(host.id, 0, next);
        assert host.last == FlashLinkLiveSetting.Result.APPLIED;
        host.control.close();
        host.control.displayChanged();
        host.control.probe();
        assert host.control.state() == FlashLinkLiveSetting.State.CLOSED && host.sends == 5;
    }

    private static void pendingQualityEditor() {
        FlashLinkLiveSetting.PendingQuality pending = new FlashLinkLiveSetting.PendingQuality();
        assert pending.take(true) == FlashLinkLiveSetting.PendingQuality.Action.NONE;
        assert pending.take(false) == FlashLinkLiveSetting.PendingQuality.Action.FIT;
        pending.open();
        pending.open(); // Rapid taps during the same resize.
        pending.fit(); // Even a display transition cannot supersede the user's request.
        assert pending.take(true) == FlashLinkLiveSetting.PendingQuality.Action.NONE;
        assert pending.take(false) == FlashLinkLiveSetting.PendingQuality.Action.OPEN;
        assert pending.take(false) == FlashLinkLiveSetting.PendingQuality.Action.NONE;
        pending.open();
        pending.cancel();
        assert pending.take(false) == FlashLinkLiveSetting.PendingQuality.Action.NONE;
    }

    private static Host unknownBitrate() {
        Host host = new Host();
        host.control.probe();
        host.control.response(host.id, 0, 40000);
        assert host.control.set(24000);
        host.control.timeout(host.id);
        host.control.timeout(host.id);
        assert host.sends == 3 && host.control.state() == FlashLinkLiveSetting.State.UNKNOWN;
        return host;
    }

    private static void boundedAutomaticChecks() {
        Host host = unknownBitrate();
        host.control.verifyAutomatic(10000, true); // No automatic request marker.
        assert host.sends == 3;
        host.control.automaticUnknown(10000);
        host.control.verifyAutomatic(14999, true);
        host.control.verifyAutomatic(15000, false);
        assert host.sends == 3;
        host.control.verifyAutomatic(15001, true);
        int first = host.id;
        assert host.sends == 4 && host.target == 0;
        host.control.verifyAutomatic(16000, true);
        host.control.timeout(first);
        host.control.automaticUnknown(17001);
        host.control.verifyAutomatic(24999, true);
        assert host.sends == 4;
        host.control.verifyAutomatic(25000, true);
        assert host.sends == 5 && host.target == 0;
        host.control.response(first, 0, 40000);
        assert host.control.waiting();
        host.control.response(host.id, 0, 24000);
        assert host.last == FlashLinkLiveSetting.Result.APPLIED && host.effective == 24000;

        // A new SET owns a new budget. A busy host must not create a query loop.
        assert host.control.set(14400);
        host.control.timeout(host.id);
        host.control.timeout(host.id);
        host.control.automaticUnknown(30000);
        for (int at : new int[]{35000, 45000}) {
            host.control.verifyAutomatic(at, true);
            assert host.control.waiting() && host.target == 0;
            host.control.response(host.id, 3, 0);
            host.control.automaticUnknown(at);
        }
        host.control.verifyAutomatic(90000, true);
        assert host.sends == 9 && host.control.state() == FlashLinkLiveSetting.State.UNKNOWN;
        host.control.probe(); // Explicit recovery still works after exhaustion.
        host.control.response(host.id, 0, 24000);
        assert host.last == FlashLinkLiveSetting.Result.REJECTED && host.effective == 24000;
    }

    private static void cancelAutomaticChecks() {
        Host paused = unknownBitrate();
        paused.control.automaticUnknown(0);
        paused.control.verifyAutomatic(16000, false);
        paused.control.verifyAutomatic(17000, true);
        paused.control.timeout(paused.id);
        paused.control.automaticUnknown(19000);
        paused.control.verifyAutomatic(30000, true);
        assert paused.sends == 4;

        Host editing = unknownBitrate();
        editing.control.automaticUnknown(0);
        editing.control.probe();
        editing.control.timeout(editing.id);
        editing.control.automaticUnknown(2000);
        editing.control.verifyAutomatic(20000, true);
        assert editing.sends == 4;
        editing.control.supersedeUnconfirmed();
        editing.control.probe();
        editing.control.response(editing.id, 0, 24000);
        assert editing.last == FlashLinkLiveSetting.Result.CURRENT;

        Host changed = unknownBitrate();
        changed.control.automaticUnknown(0);
        changed.control.verifyAutomatic(5000, true);
        int old = changed.id;
        changed.control.displayChanged();
        changed.control.probe();
        changed.control.response(old, 0, 24000);
        assert changed.control.waiting() && changed.id != old;
        changed.control.response(changed.id, 1, 0);
        changed.control.automaticUnknown(6000);
        changed.control.verifyAutomatic(15000, true);
        assert changed.control.state() == FlashLinkLiveSetting.State.UNAVAILABLE && changed.sends == 5;

        Host stopped = unknownBitrate();
        stopped.control.automaticUnknown(0);
        stopped.control.close();
        stopped.control.verifyAutomatic(5000, true);
        assert stopped.sends == 3;
    }

    public static void main(String[] args) {
        boundedAutomaticChecks();
        cancelAutomaticChecks();
        retryAfterCaptureChange(FlashLinkLiveSetting.Kind.BITRATE, 26000, 20000);
        retryAfterCaptureChange(FlashLinkLiveSetting.Kind.FRAME_RATE, 120, 60);
        retryAfterCaptureChange(FlashLinkLiveSetting.Kind.RESOLUTION,
                FlashLinkResolution.pack(2374, 1080), FlashLinkResolution.pack(1920, 1080));
        pendingQualityEditor();

        Host host = new Host();
        host.control.probe();
        assert host.target == 0;
        assert !host.control.set(18000);
        host.control.response(host.id, 0, 0); // Malformed success isn't a capability grant.
        assert host.control.state() == FlashLinkLiveSetting.State.PROBING;
        host.control.response(host.id, 0, 10000);
        assert host.effective == 10000;
        assert !host.control.set(499) && !host.control.set(150001);
        assert host.control.set(24000);
        int firstSet = host.id;
        assert host.target == 24000 && !host.control.set(8000);
        host.control.response(firstSet, 0, 24000);
        assert host.last == FlashLinkLiveSetting.Result.APPLIED && host.effective == 24000;

        assert host.control.set(8000);
        int nextSet = host.id;
        host.control.response(firstSet, 0, 24000);
        assert host.control.state() == FlashLinkLiveSetting.State.SETTING;
        host.control.timeout(nextSet);
        assert host.target == 0 && host.id != nextSet;
        host.control.response(nextSet, 0, 8000);
        assert host.control.state() == FlashLinkLiveSetting.State.VERIFYING;
        host.control.response(host.id, 0, 8000);
        assert host.last == FlashLinkLiveSetting.Result.APPLIED && host.effective == 8000;
        host.control.timeout(host.id); // Stale timer.
        assert host.control.state() == FlashLinkLiveSetting.State.READY;

        assert host.control.set(13000);
        host.control.timeout(host.id);
        host.control.timeout(host.id);
        assert host.last == FlashLinkLiveSetting.Result.UNCONFIRMED;
        assert !host.control.set(15000);
        host.control.probe(); // Reopen the dialog after transport recovered.
        host.control.response(host.id, 0, 8000);
        assert host.last == FlashLinkLiveSetting.Result.REJECTED && host.effective == 8000;
        assert host.control.set(12000);
        host.control.response(host.id, 3, 8000);
        assert host.last == FlashLinkLiveSetting.Result.REJECTED && host.effective == 8000;
        assert host.control.set(9000);
        host.control.response(host.id, 1, 0);
        assert host.control.state() == FlashLinkLiveSetting.State.UNAVAILABLE;

        Host legacy = new Host();
        legacy.control.probe();
        legacy.control.timeout(legacy.id);
        legacy.control.response(legacy.id, 0, 10000);
        assert !legacy.control.set(8000) && legacy.sends == 1;
        legacy.control.probe(); // A late startup response can be retried from the quality dialog.
        assert legacy.sends == 2;
        legacy.control.response(legacy.id, 0, 10000);
        assert legacy.control.set(8000);
        Host unsupported = new Host();
        unsupported.control.probe();
        unsupported.control.response(unsupported.id, 1, 0);
        unsupported.control.probe();
        assert !unsupported.control.set(8000) && unsupported.sends == 1;
        Host stopping = new Host();
        stopping.control.probe();
        stopping.control.close();
        stopping.control.response(stopping.id, 0, 9000);
        stopping.control.timeout(stopping.id);
        assert stopping.last == null && stopping.sends == 1;
        Host fps = new Host(FlashLinkLiveSetting.Kind.FRAME_RATE);
        fps.control.probe();
        fps.control.response(fps.id, 0, 59);
        assert fps.effective == 59;
        assert !fps.control.set(241) && !fps.control.set(0);
        assert fps.control.set(30);
        fps.control.response(fps.id, 0, 30);
        assert fps.last == FlashLinkLiveSetting.Result.APPLIED;
        assert fps.control.set(120);
        int up = fps.id;
        fps.control.timeout(up);
        fps.control.response(up, 0, 120); // Stale SET after the recovery query.
        assert fps.control.state() == FlashLinkLiveSetting.State.VERIFYING;
        fps.control.response(fps.id, 0, 120);
        assert fps.last == FlashLinkLiveSetting.Result.APPLIED && fps.effective == 120;
        assert fps.control.set(240);
        fps.control.response(fps.id, 0, 120); // Host reports a different effective rate.
        assert fps.last == FlashLinkLiveSetting.Result.REJECTED && fps.effective == 120;
        System.out.println("Android live stream setting checks passed");
    }
}
