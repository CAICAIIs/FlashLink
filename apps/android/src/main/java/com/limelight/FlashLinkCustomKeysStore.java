// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.content.SharedPreferences;

import java.util.ArrayList;
import java.util.List;

/**
 * Saved shortcut keys and the pinned-overlay visibility, persisted on this device so a
 * reconnect restores the same layout.
 */
final class FlashLinkCustomKeysStore {
    private static final String PREFS = "flashlink_custom_keys";
    private static final String KEY_ENTRIES = "entries";
    private static final String KEY_SHOWN = "shown";

    interface Listener {
        void changed();
    }

    private final SharedPreferences preferences;
    private final List<FlashLinkCustomKeys.Entry> entries = new ArrayList<>();
    private final List<Listener> listeners = new ArrayList<>();
    private boolean shown;

    FlashLinkCustomKeysStore(Context context) {
        preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        entries.addAll(FlashLinkCustomKeys.decode(preferences.getString(KEY_ENTRIES, "")));
        shown = preferences.getBoolean(KEY_SHOWN, true);
    }

    List<FlashLinkCustomKeys.Entry> entries() {
        return entries;
    }

    boolean shown() {
        return shown;
    }

    boolean full() {
        return entries.size() >= FlashLinkCustomKeys.MAX_ENTRIES;
    }

    boolean hasPinned() {
        return FlashLinkCustomKeys.pinnedCount(entries) > 0;
    }

    void addListener(Listener listener) {
        listeners.add(listener);
    }

    boolean canPin() {
        return FlashLinkCustomKeys.canPin(entries);
    }

    /** Saves a new shortcut; false when it already exists, is unsupported or the list is full. */
    boolean add(int vk, byte modifiers) {
        return add(vk, modifiers, false);
    }

    /** Saves a new shortcut and optionally pins it to the next open screen edge slot. */
    boolean add(int vk, byte modifiers, boolean pin) {
        if (full() || !FlashLinkCustomKeys.supported(vk, modifiers)) return false;
        if (FlashLinkCustomKeys.contains(entries, vk, modifiers)) return false;
        float[] spot = FlashLinkCustomKeys.defaultPosition(0);
        FlashLinkCustomKeys.Entry entry = new FlashLinkCustomKeys.Entry(
                FlashLinkCustomKeys.nextId(entries), vk, modifiers, false, spot[0], spot[1]);
        if (pin && FlashLinkCustomKeys.canPin(entries)) {
            FlashLinkCustomKeys.placeForPin(entries, entry);
            entry.pinned = true;
        }
        entries.add(entry);
        save();
        return true;
    }

    boolean remove(int id) {
        FlashLinkCustomKeys.Entry entry = FlashLinkCustomKeys.find(entries, id);
        if (entry == null) return false;
        entries.remove(entry);
        save();
        return true;
    }

    /** Pins or unpins a shortcut; false when the pinned limit is already reached. */
    boolean setPinned(int id, boolean pinned) {
        FlashLinkCustomKeys.Entry entry = FlashLinkCustomKeys.find(entries, id);
        if (entry == null) return false;
        if (entry.pinned == pinned) return true;
        if (pinned) {
            if (!FlashLinkCustomKeys.canPin(entries)) return false;
            FlashLinkCustomKeys.placeForPin(entries, entry);
        }
        entry.pinned = pinned;
        save();
        return true;
    }

    /** Stores a dragged position without rebuilding listeners; the overlay already moved it. */
    void setPosition(int id, float x, float y) {
        FlashLinkCustomKeys.Entry entry = FlashLinkCustomKeys.find(entries, id);
        if (entry == null) return;
        entry.x = FlashLinkCustomKeys.clampFraction(x);
        entry.y = FlashLinkCustomKeys.clampFraction(y);
        // The overlay already moved the button; rebuilding it here would detach the view that
        // is still handling the touch event.
        save(false);
    }

    void setShown(boolean visible) {
        if (shown == visible) return;
        shown = visible;
        save();
    }

    private void save() {
        save(true);
    }

    private void save(boolean notify) {
        preferences.edit()
                .putString(KEY_ENTRIES, FlashLinkCustomKeys.encode(entries))
                .putBoolean(KEY_SHOWN, shown)
                .apply();
        if (!notify) return;
        for (Listener listener : listeners) {
            listener.changed();
        }
    }
}
