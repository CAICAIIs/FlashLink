// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import static com.limelight.FlashLinkPrivacyControl.Action;
import static com.limelight.FlashLinkPrivacyControl.State;

public final class FlashLinkPrivacyControlTest {
    private static final class Screen implements FlashLinkPrivacyControl.Listener {
        final FlashLinkPrivacyControl control = new FlashLinkPrivacyControl(this);
        final List<Action> requests = new ArrayList<>();
        int exits;
        boolean confirmed;
        public void send(Action action) { requests.add(action); }
        public void changed() {}
        public void disconnected(FlashLinkPrivacyControl.Reply reply) {
            exits++;
            confirmed = reply != null && reply.state == State.LEAVING;
        }
        void receive(Action action, String reply) throws IOException { control.complete(action, parse(reply + "\n")); }
    }

    private static FlashLinkPrivacyControl.Reply parse(String reply) throws IOException {
        return FlashLinkPrivacyControl.readReply(new ByteArrayInputStream(reply.getBytes(StandardCharsets.UTF_8)));
    }

    public static void main(String[] args) throws IOException {
        Screen s = new Screen();
        s.control.menu(true);
        assert s.requests.get(0) == Action.QUERY && !s.control.canToggle();
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        assert s.control.state() == State.OFF && s.control.canToggle();
        s.control.poll();
        s.control.set(true);
        s.control.set(true);
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 OFF"); // A stale poll returned after the tap.
        assert s.requests.size() == 3 && !s.control.canToggle() && s.control.state() == State.PREPARING;
        s.receive(Action.ON, "PRIVACY/1 PREPARING");
        assert !s.control.canToggle();
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        assert s.control.state() == State.ON && s.control.canToggle();
        s.control.set(false);
        s.control.complete(Action.OFF, null); // Unknown result after loss of connectivity.
        assert !s.control.canToggle() && s.control.state() == State.UNAVAILABLE;
        s.control.menu(false);
        int sent = s.requests.size();
        s.control.poll();
        assert s.requests.size() == sent;
        s.control.menu(true);
        s.receive(Action.QUERY, "PRIVACY/1 UNAVAILABLE 请先在电脑上允许安装显示驱动。");
        assert !s.control.canToggle() && s.control.reason().contains("显示驱动");
        s.control.poll();
        s.receive(Action.QUERY, "NO");
        s.control.poll();
        assert s.control.state() == State.LEGACY && !s.control.canToggle();
        assert s.requests.size() == sent + 2;
        for (boolean lock : new boolean[]{true, false}) {
            Screen exiting = new Screen();
            exiting.control.menu(true);
            exiting.control.leave(lock);
            exiting.control.leave(!lock);
            exiting.receive(Action.QUERY, "PRIVACY/1 ON");
            Action action = lock ? Action.LEAVE_LOCK : Action.LEAVE_RESTORE;
            assert exiting.requests.size() == 2 && exiting.requests.get(1) == action;
            assert exiting.control.leaving() && exiting.exits == 0;
            if (lock) exiting.receive(action, "PRIVACY/1 LEAVING");
            else exiting.control.complete(action, null);
            exiting.control.complete(action, null); // Timer after an acknowledgement.
            exiting.receive(action, "PRIVACY/1 LEAVING"); // Late ack after finishing.
            assert exiting.exits == 1 && exiting.confirmed == lock;
        }
        Screen stopped = new Screen();
        stopped.control.leave(true);
        stopped.control.close(); // Activity or transport stopped while LEAVE was in flight.
        stopped.control.complete(Action.LEAVE_LOCK, null);
        stopped.receive(Action.LEAVE_LOCK, "PRIVACY/1 LEAVING");
        assert stopped.exits == 0;
        for (String invalid : new String[]{"PRIVACY/1 ON", "PRIVACY/1 ON extra\n", "OK\n",
                "PRIVACY/1 UNAVAILABLE \n", new String(new char[520]) + "\n"}) {
            try { parse(invalid); throw new AssertionError("malformed reply accepted"); }
            catch (IOException expected) {}
        }
    }
}
