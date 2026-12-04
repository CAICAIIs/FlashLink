// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkCursorTest {
    private static final class Host implements FlashLinkCursor.Listener {
        final FlashLinkCursor cursor = new FlashLinkCursor(this);
        int id, request, sends;
        boolean failed;

        public void send(int id, int value) { this.id = id; request = value; sends++; }
        public void changed(boolean failed) { this.failed = failed; }
        void ack(int value) { cursor.response(id, 0, value); }
    }

    public static void main(String[] args) {
        Host host = new Host();
        host.cursor.update(true, false, false);
        assert host.request == 0 && host.cursor.checking() && host.cursor.shown();
        host.ack(1);
        assert host.cursor.supported() && host.sends == 1;

        host.cursor.update(false, false, false);
        int hideId = host.id;
        assert host.request == 2 && !host.cursor.shown();
        assert !host.cursor.hiddenForDirectTouch(); // Wait until the host confirms the new cursor.
        host.cursor.update(false, false, true); // Virtual mouse opens before "hide" was acknowledged.
        host.ack(2);
        assert host.request == 1 && host.cursor.shown();
        assert !host.cursor.hiddenForDirectTouch();
        host.cursor.response(hideId, 0, 2); // A late reply must not overwrite the current mode.
        host.ack(1);
        host.cursor.update(false, false, false);
        assert host.request == 2;
        host.ack(2);
        assert host.cursor.hiddenForDirectTouch();
        host.cursor.update(false, true, false);
        assert !host.cursor.hiddenForDirectTouch();
        assert host.request == 1;
        host.ack(1);
        host.cursor.update(false, false, false);
        host.cursor.response(host.id, 3, 1); // e.g. shared capture with another viewer.
        assert host.failed && host.cursor.shown();
        assert !host.cursor.hiddenForDirectTouch();
        host.cursor.update(false, false, false); // Retry the same preference once alone.
        assert host.request == 2;
        host.ack(2);
        assert !host.cursor.shown() && !host.failed;
        host.cursor.inspect();
        assert host.request == 0;
        host.ack(1); // Another viewer joined after hide succeeded.
        assert host.request == 0 && host.cursor.shown();
        assert !host.cursor.hiddenForDirectTouch();
        host.cursor.userSelected();
        host.cursor.update(false, false, false);
        assert host.request == 2;

        Host previousHost = new Host();
        previousHost.cursor.update(false, false, false);
        previousHost.cursor.timeout(previousHost.id);
        assert !previousHost.cursor.supported() && previousHost.cursor.shown() && previousHost.sends == 1;
        previousHost.cursor.update(false, false, false);
        previousHost.ack(1); // A late-capable host receives the saved preference after probing.
        assert previousHost.request == 2;
        previousHost.cursor.close();
        previousHost.ack(2);
        previousHost.cursor.update(false, true, false);
        assert previousHost.request == 2;

        Host slowHost = new Host();
        slowHost.cursor.update(false, false, false);
        slowHost.ack(1);
        slowHost.cursor.update(false, true, false);
        slowHost.cursor.timeout(slowHost.id);
        assert slowHost.request == 0;
        slowHost.ack(2);
        assert slowHost.request == 1; // Obtain confirmation then apply the latest mode.
        slowHost.cursor.timeout(slowHost.id);
        slowHost.cursor.timeout(slowHost.id);
        assert slowHost.failed;
    }
}
