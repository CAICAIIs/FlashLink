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

    // A toggle can outlive the open menu. Only its read-only status checks may continue.
    static final int MAX_HIDDEN_CHECKS = 8;
    private final Listener listener;
    private boolean menu, closed;
    private boolean foreground = true;
    private int hiddenChecks;
    private Action pending;
    private State state = State.CHECKING;
    private String reason = "";

    FlashLinkPrivacyControl(Listener listener) { this.listener = listener; }
    State state() { return state; }
    String reason() { return reason; }
    boolean canToggle() { return foreground && menu && !closed && pending != Action.ON && pending != Action.OFF
            && (state == State.ON || state == State.OFF); }
    boolean leaving() { return pending != null && pending.leaving(); }

    void foreground(boolean active) {
        if (closed || foreground == active) return;
        foreground = active;
        listener.changed();
    }

    void menu(boolean visible) {
        if (closed || menu == visible) return;
        menu = visible;
        if (visible && !leaving()) {
            if ((pending == null || pending == Action.QUERY) && state != State.LEGACY) {
                state = State.CHECKING;
                reason = "";
            }
            poll();
            listener.changed();
        }
    }

    boolean canPoll() {
        return foreground && !closed && pending == null && state != State.LEGACY
                && (menu || (state == State.PREPARING && hiddenChecks > 0));
    }

    void poll() {
        if (!canPoll()) return;
        if (!menu) hiddenChecks--;
        request(Action.QUERY);
    }

    void set(boolean on) {
        if (!canToggle() || on == (state == State.ON)) return;
        state = State.PREPARING;
        hiddenChecks = MAX_HIDDEN_CHECKS;
        reason = "";
        request(on ? Action.ON : Action.OFF);
        listener.changed();
    }

    void leave(boolean lock) {
        if (closed || leaving()) return;
        state = State.LEAVING;
        reason = "";
        request(lock ? Action.LEAVE_LOCK : Action.LEAVE_RESTORE);
        listener.changed();
    }

    private void request(Action action) {
        pending = action;
        listener.send(action);
    }

    void complete(Action action, Reply reply) {
        if (closed || action != pending) return;
        pending = null;
        if (action.leaving()) {
            close();
            listener.disconnected(reply);
            return;
        }
        if (reply == null || reply.state == State.LEAVING) {
            state = State.UNAVAILABLE;
            reason = "未能确认电脑的防窥状态，请检查连接。";
        } else {
            state = reply.state;
            reason = reply.reason;
        }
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
