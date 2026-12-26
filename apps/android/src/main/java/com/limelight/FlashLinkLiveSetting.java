// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Owns one player's requests. All calls and callbacks are serialized on the UI thread. */
final class FlashLinkLiveSetting {
    enum Kind {
        BITRATE(500, 150000), FRAME_RATE(1, 240), RESOLUTION(0, 0), CURSOR(1, 2);

        private final int min, max;
        Kind(int min, int max) { this.min = min; this.max = max; }
        boolean valid(int value) {
            return this == RESOLUTION ? FlashLinkResolution.valid(value) : value >= min && value <= max;
        }
    }

    enum State { NEW, PROBING, READY, SETTING, VERIFYING, UNKNOWN, UNAVAILABLE, CLOSED }
    enum Result { CURRENT, APPLIED, REJECTED, UNCONFIRMED }

    // Both the encoder reply and the decoded frame can finish an adaptive resize.
    // Consume the pending action once, whichever callback arrives last.
    static final class PendingQuality {
        enum Action { NONE, FIT, OPEN }
        private Action next = Action.FIT;

        void open() { next = Action.OPEN; }
        void fit() { if (next != Action.OPEN) next = Action.FIT; }
        void cancel() { next = Action.NONE; }
        Action take(boolean busy) {
            if (busy) return Action.NONE;
            Action action = next;
            next = Action.NONE;
            return action;
        }
    }

    interface Listener {
        void send(int id, int value);
        void result(Result result, int effectiveValue);
    }

    private final Kind kind;
    private final Listener listener;
    private State state = State.NEW;
    private int sequence;
    private int requested;
    private long unknownSince = -1;
    private int rechecksLeft;

    FlashLinkLiveSetting(Kind kind, Listener listener) {
        this.kind = kind;
        this.listener = listener;
    }
    State state() { return state; }
    boolean waiting() { return state == State.PROBING || state == State.SETTING || state == State.VERIFYING; }
    boolean probing() { return state == State.NEW || state == State.PROBING || state == State.UNKNOWN; }

    void probe() {
        cancelAutomaticChecks();
        if (state == State.NEW) issue(State.PROBING, 0);
        else if (state == State.UNKNOWN) issue(State.VERIFYING, 0);
    }

    // Only the session knows that the unconfirmed SET was automatic. A failed
    // recheck reports UNCONFIRMED again, but must not restart this deadline.
    void automaticUnknown(long now) {
        if (state == State.UNKNOWN && rechecksLeft > 0 && unknownSince < 0) unknownSince = now;
    }

    // Polled by the foreground session sampler. Coalesce missed checks after a
    // pause and never replay the SET, which may already have taken effect.
    void verifyAutomatic(long now, boolean idle) {
        if (!idle || state != State.UNKNOWN || unknownSince < 0 || rechecksLeft == 0) return;
        long elapsed = now - unknownSince;
        if (elapsed >= 15_000) rechecksLeft = 0;
        else if (elapsed >= 5_000 && rechecksLeft == 2) rechecksLeft = 1;
        else return;
        issue(State.VERIFYING, 0);
    }

    private void cancelAutomaticChecks() {
        // Ignore late replies to a background query. An explicit probe will
        // have a new sequence number, even if the requested value is the same.
        if (unknownSince >= 0 && state == State.VERIFYING) state = State.UNKNOWN;
        unknownSince = -1;
        rechecksLeft = 0;
    }

    // A newer user choice supersedes the timed-out SET. The next query
    // may refresh the session, but cannot confirm that old edit for saving.
    void supersedeUnconfirmed() {
        cancelAutomaticChecks();
        if (state != State.UNKNOWN) return;
        requested = 0;
        state = State.NEW;
    }

    void refresh() {
        if (state == State.READY) issue(State.PROBING, 0);
        else probe();
    }

    // A new capture display can select a different encoder. Never replace a
    // pending SET or its initial verification with a capability query.
    void displayChanged() {
        cancelAutomaticChecks();
        if (state == State.UNAVAILABLE) state = State.NEW;
    }

    boolean set(int value) {
        if (state != State.READY || !kind.valid(value)) return false;
        requested = value;
        unknownSince = -1;
        rechecksLeft = kind == Kind.BITRATE ? 2 : 0;
        issue(State.SETTING, value);
        return true;
    }

    private void issue(State operation, int value) {
        state = operation;
        if (++sequence == 0) ++sequence;
        listener.send(sequence, value);
    }

    void response(int id, int status, int value) {
        if (!waiting(id)) return;
        if (status < 0 || status > 3 || (status == 0 && !kind.valid(value))) return;

        if (state == State.PROBING) {
            // Busy/invalid queries may occur while the host recreates its
            // encoder. Retry only on the next explicit probe, never in a loop.
            state = status == 0 ? State.READY : status == 1 ? State.UNAVAILABLE : State.NEW;
            listener.result(Result.CURRENT, status == 0 ? value : 0);
            return;
        }
        if (state == State.VERIFYING && status != 0) {
            state = status == 1 ? State.UNAVAILABLE : State.UNKNOWN;
            listener.result(Result.UNCONFIRMED, 0);
            return;
        }

        boolean applied = status == 0 && value == requested;
        state = status == 1 ? State.UNAVAILABLE : State.READY;
        requested = 0;
        listener.result(applied ? Result.APPLIED : Result.REJECTED, kind.valid(value) ? value : 0);
    }

    void timeout(int id) {
        if (!waiting(id)) return;
        if (state == State.SETTING) {
            // A SET may have reached the encoder even when its reply hasn't reached us.
            issue(State.VERIFYING, 0);
        } else if (state == State.PROBING) {
            // A slow first reply is not a permanent capability rejection. Probe again on demand.
            state = State.NEW;
            listener.result(Result.CURRENT, 0);
        } else {
            state = State.UNKNOWN;
            listener.result(Result.UNCONFIRMED, 0);
        }
    }

    void close() { state = State.CLOSED; }
    private boolean waiting(int id) {
        return sequence == id && waiting();
    }

}
