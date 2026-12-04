// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Coordinates the saved direct-touch preference with temporary mouse controls on this stream. */
final class FlashLinkCursor implements FlashLinkLiveSetting.Listener {
    private static final int VISIBLE = 1, HIDDEN = 2;
    interface Listener {
        void send(int id, int value);
        void changed(boolean failed);
    }

    private final Listener listener;
    private final FlashLinkLiveSetting setting =
            new FlashLinkLiveSetting(FlashLinkLiveSetting.Kind.CURSOR, this);
    private int desired = VISIBLE;
    private int submitted;
    private boolean supported;
    private boolean shown = true;
    private boolean rechecked;
    private boolean inspecting;

    FlashLinkCursor(Listener listener) { this.listener = listener; }

    void update(boolean directVisible, boolean trackpad, boolean mousePanel) {
        int next = directVisible || trackpad || mousePanel ? VISIBLE : HIDDEN;
        if (next != desired) rechecked = false;
        desired = next;
        if (setting.probing()) setting.probe();
        else applyDesired();
    }

    private void applyDesired() {
        if (setting.state() == FlashLinkLiveSetting.State.READY && submitted != desired) {
            submitted = desired;
            setting.set(desired);
        }
    }

    // Another viewer can temporarily require a visible pointer on a shared Windows capture.
    void inspect() {
        if (setting.state() == FlashLinkLiveSetting.State.READY) {
            inspecting = true;
            setting.refresh();
        }
    }

    void userSelected() {
        // The switch shows the host's last response, which can differ from our saved preference.
        if (!setting.waiting() || inspecting) submitted = 0;
    }

    @Override public void send(int id, int value) { listener.send(id, value); }

    @Override public void result(FlashLinkLiveSetting.Result result, int value) {
        if (result == FlashLinkLiveSetting.Result.CURRENT) {
            supported = value != 0;
            if (!inspecting) submitted = value;
            inspecting = false;
        }
        if (setting.state() == FlashLinkLiveSetting.State.UNAVAILABLE) supported = false;
        if (value != 0) shown = value == VISIBLE;

        // A mode change can arrive while the previous mode's request is still in flight.
        boolean superseded = desired != submitted;
        boolean failed = !superseded && (result == FlashLinkLiveSetting.Result.REJECTED ||
                result == FlashLinkLiveSetting.Result.UNCONFIRMED);
        if (failed) submitted = 0; // Allow an explicit retry even if the preference hasn't changed.
        if (superseded && supported) {
            if (setting.state() == FlashLinkLiveSetting.State.UNKNOWN) {
                if (!rechecked) {
                    rechecked = true;
                    setting.probe();
                } else failed = true;
            } else applyDesired();
        }
        listener.changed(failed);
    }

    boolean supported() { return supported; }
    boolean hiddenForDirectTouch() { return supported && !shown && desired == HIDDEN; }
    boolean shown() { return setting.waiting() && supported && !inspecting ? desired == VISIBLE : shown; }
    boolean checking() { return setting.state() == FlashLinkLiveSetting.State.PROBING; }
    void response(int id, int status, int value) { setting.response(id, status, value); }
    void timeout(int id) { setting.timeout(id); }
    void close() { setting.close(); }
}
