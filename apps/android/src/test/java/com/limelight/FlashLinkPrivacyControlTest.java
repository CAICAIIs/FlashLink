// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import static com.limelight.FlashLinkPrivacyControl.Action;
import static com.limelight.FlashLinkPrivacyControl.Notice;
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

    private static Screen toggleAndCollapse(boolean on) throws IOException {
        Screen screen = new Screen();
        screen.control.menu(true);
        screen.receive(Action.QUERY, on ? "PRIVACY/1 OFF" : "PRIVACY/1 ON");
        screen.control.set(on);
        screen.control.menu(false);
        screen.control.poll();
        assert screen.requests.size() == 2;
        screen.receive(on ? Action.ON : Action.OFF, "PRIVACY/1 PREPARING");
        assert screen.control.canPoll() && !screen.control.canToggle();
        return screen;
    }

    private static void checkHiddenPolling() throws IOException {
        for (boolean on : new boolean[]{true, false}) {
            Screen hidden = toggleAndCollapse(on);
            hidden.control.poll();
            hidden.control.poll(); // Never queue two checks while one is pending.
            hidden.control.foreground(false);
            hidden.receive(Action.QUERY, "PRIVACY/1 PREPARING");
            hidden.control.poll();
            assert hidden.requests.size() == 3 && !hidden.control.canPoll();
            hidden.control.foreground(true);
            hidden.control.poll();
            hidden.receive(Action.QUERY, on ? "PRIVACY/1 ON" : "PRIVACY/1 OFF");
            assert hidden.control.canPoll() && hidden.control.state() == (on ? State.ON : State.OFF);
            assert hidden.control.notice() == Notice.NONE;
            assert hidden.control.pollDelayMs() == (on ? 2000 : 10000);
            assert hidden.requests.equals(List.of(Action.QUERY, on ? Action.ON : Action.OFF, Action.QUERY, Action.QUERY));
        }
        Screen stalled = toggleAndCollapse(true);
        for (int i = 0; i < FlashLinkPrivacyControl.MAX_HIDDEN_CHECKS; i++) {
            assert stalled.control.canPoll() && stalled.control.pollDelayMs() == 700;
            stalled.control.poll();
            stalled.receive(Action.QUERY, "PRIVACY/1 PREPARING");
        }
        assert stalled.control.pollDelayMs() == 2000 && stalled.control.notice() == Notice.UNCERTAIN;
        assert stalled.requests.size() == 2 + FlashLinkPrivacyControl.MAX_HIDDEN_CHECKS;

        Screen leaving = toggleAndCollapse(false);
        leaving.control.leave(false);
        leaving.control.poll();
        assert leaving.requests.size() == 3 && leaving.requests.get(2) == Action.LEAVE_RESTORE;
        Screen closed = toggleAndCollapse(true);
        closed.control.close();
        closed.control.poll();
        assert !closed.control.canPoll() && closed.requests.size() == 2;

        Screen observer = new Screen();
        observer.control.menu(true);
        observer.receive(Action.QUERY, "PRIVACY/1 PREPARING");
        observer.control.menu(false);
        assert observer.control.pollDelayMs() == 10000; // No burst for someone else's toggle.
    }

    private static void firstEnableFailed() throws IOException {
        Screen s = new Screen();
        s.control.menu(true);
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        s.control.set(true);
        s.control.menu(false);
        s.receive(Action.ON, "PRIVACY/1 UNAVAILABLE 显示配置不稳定，实体屏已恢复。");
        assert s.control.notice() == Notice.UNCERTAIN && s.control.pollDelayMs() == 2000;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        assert s.control.notice() == Notice.NOT_ENABLED;
        s.control.reenable();
        assert s.requests.get(s.requests.size() - 1) == Action.ON;
        s.receive(Action.ON, "PRIVACY/1 ON");
        assert s.control.notice() == Notice.NONE;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        assert s.control.notice() == Notice.VISIBLE;
        s.control.leave(false);
        assert s.requests.get(s.requests.size() - 1) == Action.LEAVE_LOCK;
    }

    private static void unexpectedRestore() throws IOException {
        // No control center or performance badge. Another device enables and then disables privacy.
        Screen s = new Screen();
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        assert s.control.notice() == Notice.NONE;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        assert s.control.notice() == Notice.NONE && s.control.pollDelayMs() == 2000;
        for (int i = 0; i < 30; i++) {
            s.control.poll();
            s.control.poll();
            assert s.requests.size() == 3 + i;
            s.receive(Action.QUERY, "PRIVACY/1 OFF");
            assert s.control.notice() == Notice.VISIBLE;
        }
        s.control.menu(true);
        s.control.menu(false);
        assert s.control.notice() == Notice.VISIBLE;
        s.control.reenable();
        s.control.reenable();
        assert s.requests.size() == 34 && s.requests.get(33) == Action.ON;
        s.receive(Action.QUERY, "PRIVACY/1 OFF"); // Superseded by the explicit retry.
        assert s.control.notice() == Notice.UNCERTAIN;
        s.receive(Action.ON, "PRIVACY/1 PREPARING");
        assert s.control.notice() == Notice.UNCERTAIN;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        assert s.control.notice() == Notice.NONE;
        s.control.reenable();
        assert s.requests.size() == 35;

        // A failed display repair temporarily reports UNAVAILABLE before the host confirms OFF.
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 UNAVAILABLE 显示配置不稳定，实体屏已恢复。");
        assert s.control.notice() == Notice.UNCERTAIN && s.control.pollDelayMs() == 2000;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 OFF");
        assert s.control.notice() == Notice.VISIBLE;
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON"); // A second viewer fixed it.
        assert s.control.notice() == Notice.NONE;
    }

    private static void confirmationLoss() throws IOException {
        Screen s = toggleAndCollapse(true);
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        s.control.poll();
        s.control.slowQuery();
        assert s.control.notice() == Notice.UNCERTAIN && !s.control.canPoll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        assert s.control.notice() == Notice.NONE;
        s.control.foreground(false);
        s.control.poll();
        assert s.requests.size() == 4;
        s.control.foreground(true);
        assert s.control.notice() == Notice.UNCERTAIN && s.control.pollDelayMs() == 0;
        s.control.poll();
        s.control.complete(Action.QUERY, null);
        assert s.control.notice() == Notice.UNCERTAIN && s.control.canPoll();
        s.control.poll();
        s.receive(Action.QUERY, "PRIVACY/1 ON");
        assert s.control.notice() == Notice.NONE;
        s.control.poll();
        s.control.foreground(false);
        s.control.foreground(true);
        s.receive(Action.QUERY, "PRIVACY/1 ON"); // Started before the pause.
        assert s.control.notice() == Notice.UNCERTAIN && s.control.pollDelayMs() == 0;
        s.control.poll();
        s.control.complete(Action.QUERY, null);
        s.control.leave(false);
        assert s.requests.get(s.requests.size() - 1) == Action.LEAVE_LOCK;
        assert s.control.notice() == Notice.NONE && !s.control.canPoll();
        s.receive(Action.LEAVE_LOCK, "PRIVACY/1 LEAVING");
        assert s.exits == 1 && !s.control.canPoll();

        Screen legacy = new Screen();
        legacy.control.poll();
        legacy.receive(Action.QUERY, "NO");
        legacy.control.menu(true);
        legacy.control.foreground(false);
        legacy.control.foreground(true);
        legacy.control.poll();
        assert legacy.requests.size() == 1 && legacy.control.notice() == Notice.NONE;
    }

    public static void main(String[] args) throws IOException {
        checkHiddenPolling();
        firstEnableFailed();
        unexpectedRestore();
        confirmationLoss();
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
        assert s.control.notice() == Notice.NONE && s.control.pollDelayMs() == 10000;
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
