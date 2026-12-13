// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/** Host-confirmed privacy state for the current stream. All state transitions run on the UI thread. */
final class FlashLinkPrivacyControl {
    enum Action {
        QUERY("query"), ON("on"), OFF("off"), LEAVE_RESTORE("leave_restore"), LEAVE_LOCK("leave_lock");
        final String value;
        Action(String value) { this.value = value; }
        boolean leaving() { return this == LEAVE_RESTORE || this == LEAVE_LOCK; }
    }

    enum State {
        CHECKING("正在确认…"), OFF("已关闭"), PREPARING("正在切换…"), ON("已开启"),
        UNAVAILABLE("暂不可用"), LEGACY("请更新 Windows 端"), LEAVING("正在断开…");
        final String label;
        State(String label) { this.label = label; }
    }

    static final class Reply {
        final State state;
        final String reason;
        Reply(State state, String reason) { this.state = state; this.reason = reason; }
    }

    interface Listener {
        void send(Action action);
        void changed();
        void disconnected(Reply hostReply);
    }

    enum Notice {
        NONE("", false),
        VISIBLE("实体屏已恢复，旁人可能看到桌面", true),
        NOT_ENABLED("防窥未开启，旁人可能看到桌面", true),
        UNCERTAIN("防窥状态待确认，旁人可能看到桌面", false);

        final String message;
        final boolean retry;
        Notice(String message, boolean retry) { this.message = message; this.retry = retry; }
    }

    // Keep the user's expectation separate from the latest (possibly lost) host reply.
    private enum Expectation { NONE, REQUESTED, CONFIRMED }

    // Only a local toggle gets a burst of fast checks after the menu is closed.
    static final int MAX_HIDDEN_CHECKS = 8;
    private final Listener listener;
    private boolean menu, closed, staleQuery;
    private Expectation expectation = Expectation.NONE;
    private boolean foreground = true;
    private int hiddenChecks;
    private Action pending;
    private State state = State.CHECKING;
    private String reason = "";

    FlashLinkPrivacyControl(Listener listener) { this.listener = listener; }
    State state() { return state; }
    String reason() { return reason; }
    Notice notice() {
        if (!foreground || closed || leaving() || expectation == Expectation.NONE || state == State.ON)
            return Notice.NONE;
        if (state == State.OFF)
            return expectation == Expectation.CONFIRMED ? Notice.VISIBLE : Notice.NOT_ENABLED;
        if (menu && state == State.PREPARING && expectation == Expectation.REQUESTED) return Notice.NONE;
        return Notice.UNCERTAIN;
    }
    boolean canToggle() { return foreground && menu && !closed && pending != Action.ON && pending != Action.OFF
            && (state == State.ON || state == State.OFF); }
    boolean leaving() { return pending != null && pending.leaving(); }

    void foreground(boolean active) {
        if (closed || foreground == active) return;
        foreground = active;
        if (!active && pending == Action.QUERY) staleQuery = true;
        if (active && state == State.ON) state = State.CHECKING;
        listener.changed();
    }

    void menu(boolean visible) {
        if (closed || menu == visible) return;
        menu = visible;
        if (visible && !leaving()) {
            if (expectation == Expectation.NONE && (pending == null || pending == Action.QUERY)
                    && state != State.LEGACY) {
                state = State.CHECKING;
                reason = "";
            }
            poll();
        }
        listener.changed();
    }

    boolean canPoll() {
        return foreground && !closed && pending == null && state != State.LEGACY;
    }

    int pollDelayMs() {
        if (state == State.CHECKING) return 0;
        if (state == State.PREPARING && (menu || hiddenChecks > 0)) return 700;
        // A PC or another controller may enable privacy while our controls are hidden.
        return menu || expectation != Expectation.NONE ? 2000 : 10000;
    }

    void poll() {
        if (!canPoll()) return;
        if (!menu && hiddenChecks > 0) hiddenChecks--;
        request(Action.QUERY);
    }

    void set(boolean on) {
        if (!canToggle() || on == (state == State.ON)) return;
        switchPrivacy(on);
    }

    void reenable() {
        if (notice().retry) switchPrivacy(true);
    }

    private void switchPrivacy(boolean on) {
        if (!on) expectation = Expectation.NONE;
        else if (expectation == Expectation.NONE) expectation = Expectation.REQUESTED;
        state = State.PREPARING;
        hiddenChecks = MAX_HIDDEN_CHECKS;
        reason = "";
        request(on ? Action.ON : Action.OFF);
        listener.changed();
    }

    void leave(boolean lock) {
        if (closed || leaving()) return;
        if (expectation != Expectation.NONE && state != State.ON) lock = true;
        state = State.LEAVING;
        reason = "";
        request(lock ? Action.LEAVE_LOCK : Action.LEAVE_RESTORE);
        listener.changed();
    }

    private void request(Action action) {
        staleQuery = false;
        pending = action;
        listener.send(action);
    }

    void slowQuery() {
        // Leave the request pending. A delayed TLS exchange must not queue duplicate polls.
        if (pending == Action.QUERY && expectation != Expectation.NONE && state != State.UNAVAILABLE) {
            state = State.UNAVAILABLE;
            reason = "未能确认电脑的防窥状态，请检查连接。";
            listener.changed();
        }
    }

    void complete(Action action, Reply reply) {
        if (closed || action != pending) return;
        pending = null;
        if (action.leaving()) {
            close();
            listener.disconnected(reply);
            return;
        }
        if (staleQuery) {
            // A read started before the Activity paused cannot confirm the resumed desktop.
            state = State.CHECKING;
            reason = "";
        } else if (reply == null || reply.state == State.LEAVING) {
            state = State.UNAVAILABLE;
            reason = "未能确认电脑的防窥状态，请检查连接。";
        } else {
            state = reply.state;
            reason = reply.reason;
        }
        if (state == State.ON) expectation = Expectation.CONFIRMED;
        if (state != State.PREPARING) hiddenChecks = 0;
        listener.changed();
    }

    void close() { closed = true; menu = false; pending = null; }

    static Reply readReply(InputStream input) throws IOException {
        byte[] data = new byte[512];
        for (int length = 0; length < data.length; length++) {
            int b = input.read();
            if (b == -1) throw new EOFException("Incomplete privacy reply");
            if (b != '\n') { data[length] = (byte)b; continue; }
            String line = new String(data, 0, length, StandardCharsets.UTF_8);
            switch (line) {
                case "NO": return new Reply(State.LEGACY, "");
                case "PRIVACY/1 OFF": return new Reply(State.OFF, "");
                case "PRIVACY/1 PREPARING": return new Reply(State.PREPARING, "");
                case "PRIVACY/1 ON": return new Reply(State.ON, "");
                case "PRIVACY/1 LEAVING": return new Reply(State.LEAVING, "");
                default:
                    String prefix = "PRIVACY/1 UNAVAILABLE ";
                    if (line.startsWith(prefix) && line.length() > prefix.length()) {
                        return new Reply(State.UNAVAILABLE, line.substring(prefix.length()));
                    }
                    throw new IOException("Unknown privacy reply");
            }
        }
        throw new IOException("Oversized privacy reply");
    }
}
