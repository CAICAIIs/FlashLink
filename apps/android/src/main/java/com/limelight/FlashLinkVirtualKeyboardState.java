// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import com.limelight.FlashLinkVirtualKeyboardLayout.Action;
import com.limelight.FlashLinkVirtualKeyboardLayout.Key;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Tracks physical touches and one-shot/locked modifiers independently of Android views. */
final class FlashLinkVirtualKeyboardState {
    static final long DOUBLE_TAP_MS = 400L;
    enum LatchState { OFF, STICKY, LOCKED }

    interface Output {
        void keyEvent(int vk, boolean down, byte modifiers);
        void dockRequested();
        void stateChanged();
    }

    interface Clock {
        long now();
    }

    private static final class Modifier {
        final Key key;
        LatchState latch = LatchState.OFF;
        LatchState tapTarget = LatchState.OFF;
        int fingers;
        boolean usedWhileHeld;
        boolean hostDown;
        long stickyAtMs;
        Touch oneShotOwner;

        Modifier(Key key) {
            this.key = key;
        }

        boolean active() {
            return fingers > 0 || latch != LatchState.OFF || oneShotOwner != null;
        }
    }

    private static final class Touch {
        final int keyIndex;
        final Modifier modifier;
        final int vk;

        Touch(int keyIndex, Modifier modifier, int vk) {
            this.keyIndex = keyIndex;
            this.modifier = modifier;
            this.vk = vk;
        }
    }

    private final Output output;
    private final Clock clock;
    private final Map<Integer, Modifier> modifiers = new LinkedHashMap<>();
    private final List<Modifier> releaseOrder = new ArrayList<>();
    private final Map<Integer, Touch> touches = new HashMap<>();
    private final Map<Integer, Integer> pressedKeys = new HashMap<>();
    private Modifier fn;

    FlashLinkVirtualKeyboardState(Output output, Clock clock) {
        this.output = output;
        this.clock = clock;
        for (Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            if (key.action == Action.MODIFIER || key.action == Action.FN) {
                Modifier modifier = new Modifier(key);
                modifiers.put(key.index, modifier);
                releaseOrder.add(0, modifier);
                if (key.action == Action.FN) fn = modifier;
            }
        }
    }

    void pointerDown(int pointerId, int keyIndex) {
        if (touches.containsKey(pointerId)) pointerCancel(pointerId);
        if (keyIndex < 0 || keyIndex >= FlashLinkVirtualKeyboardLayout.KEYS.size()) return;
        Key key = FlashLinkVirtualKeyboardLayout.KEYS.get(keyIndex);
        boolean remapped = isFnActive() && key.hasFnAlternate();
        Modifier modifier = remapped ? null : modifiers.get(keyIndex);
        int vk = remapped ? key.fnVk : key.vk;
        Touch touch = new Touch(keyIndex, modifier, vk);
        touches.put(pointerId, touch);

        if (modifier != null) {
            if (modifier.fingers++ == 0) {
                modifier.oneShotOwner = null;
                modifier.usedWhileHeld = false;
                if (modifier.latch == LatchState.OFF) {
                    modifier.tapTarget = LatchState.STICKY;
                } else if (modifier.latch == LatchState.STICKY &&
                        clock.now() - modifier.stickyAtMs <= DOUBLE_TAP_MS) {
                    modifier.tapTarget = LatchState.LOCKED;
                } else {
                    modifier.tapTarget = LatchState.OFF;
                }
                syncHost(modifier);
            }
        } else if (key.action != Action.DOCK) {
            // Windows has one global modifier state. Finish any previous one-shot chord
            // before sending the next key, even when a typist rolls from one finger to another.
            for (Modifier slot : releaseOrder) {
                if (slot.oneShotOwner != null) {
                    slot.oneShotOwner = null;
                    syncHost(slot);
                }
                if (slot.fingers > 0) {
                    slot.usedWhileHeld = true;
                } else if (slot.latch == LatchState.STICKY) {
                    slot.latch = LatchState.OFF;
                    // Fn selects the VK only on DOWN; its matching UP uses the saved VK.
                    if (slot != fn) slot.oneShotOwner = touch;
                }
            }
            int count = pressedKeys.getOrDefault(vk, 0);
            pressedKeys.put(vk, count + 1);
            // The Windows host provides typematic DOWN events while the key remains held.
            if (count == 0) output.keyEvent(vk, true, activeModifierMask());
        }
        output.stateChanged();
    }

    void pointerUp(int pointerId, int releaseKeyIndex) {
        finishTouch(pointerId, releaseKeyIndex, false);
    }

    void pointerCancel(int pointerId) {
        finishTouch(pointerId, -1, true);
    }

    private void finishTouch(int pointerId, int releaseKeyIndex, boolean canceled) {
        Touch touch = touches.remove(pointerId);
        if (touch == null) return;
        Modifier modifier = touch.modifier;
        if (modifier != null) {
            if (--modifier.fingers == 0) {
                if (!canceled && !modifier.usedWhileHeld) {
                    modifier.latch = modifier.tapTarget;
                    if (modifier.latch == LatchState.STICKY) modifier.stickyAtMs = clock.now();
                } else if (modifier.usedWhileHeld && modifier.latch == LatchState.STICKY) {
                    modifier.latch = LatchState.OFF;
                }
                syncHost(modifier);
            }
        } else if (touch.vk == FlashLinkVirtualKeyboardLayout.VK_NONE) {
            if (!canceled && touch.keyIndex == releaseKeyIndex) {
                releaseAll();
                output.dockRequested();
            }
        } else {
            int count = pressedKeys.get(touch.vk);
            if (count == 1) {
                pressedKeys.remove(touch.vk);
                output.keyEvent(touch.vk, false, activeModifierMask());
            } else {
                pressedKeys.put(touch.vk, count - 1);
            }
            for (Modifier slot : releaseOrder) {
                if (slot.oneShotOwner == touch) {
                    slot.oneShotOwner = null;
                    syncHost(slot);
                }
            }
        }
        output.stateChanged();
    }

    void desktopPointerDown() {
        for (Modifier modifier : modifiers.values()) {
            if (modifier.fingers > 0) modifier.usedWhileHeld = true;
        }
    }

    void toggleModifierLock(int keyIndex) {
        Modifier modifier = modifiers.get(keyIndex);
        if (modifier == null) return;
        modifier.latch = modifier.latch == LatchState.LOCKED ? LatchState.OFF : LatchState.LOCKED;
        modifier.oneShotOwner = null;
        modifier.usedWhileHeld = true;
        syncHost(modifier);
        output.stateChanged();
    }

    private void syncHost(Modifier modifier) {
        if (modifier == fn || modifier.hostDown == modifier.active()) return;
        modifier.hostDown = modifier.active();
        output.keyEvent(modifier.key.vk, modifier.hostDown, activeModifierMask());
    }

    void releaseAll() {
        boolean changed = !touches.isEmpty();
        touches.clear();
        byte mask = activeModifierMask();
        for (int vk : pressedKeys.keySet()) output.keyEvent(vk, false, mask);
        pressedKeys.clear();
        for (Modifier modifier : releaseOrder) {
            changed |= modifier.active();
            modifier.fingers = 0;
            modifier.latch = LatchState.OFF;
            modifier.oneShotOwner = null;
            syncHost(modifier);
        }
        if (changed) output.stateChanged();
    }

    boolean isKeyPressed(int keyIndex) {
        for (Touch touch : touches.values()) {
            if (touch.keyIndex == keyIndex) return true;
        }
        return false;
    }

    boolean holdsVirtualKey(int vk) {
        if (pressedKeys.containsKey(vk)) return true;
        for (Modifier modifier : modifiers.values()) {
            if (modifier.hostDown && modifier.key.vk == vk) return true;
        }
        return false;
    }

    LatchState modifierLatch(int keyIndex) {
        Modifier modifier = modifiers.get(keyIndex);
        return modifier != null ? modifier.latch : LatchState.OFF;
    }

    boolean isShiftActive() {
        return (activeModifierMask() & FlashLinkVirtualKeyboardLayout.MOD_SHIFT) != 0;
    }

    boolean isFnActive() {
        return fn.active();
    }

    byte activeModifierMask() {
        byte mask = 0;
        for (Modifier slot : modifiers.values()) {
            if (slot.hostDown) mask |= slot.key.modifierMask;
        }
        return mask;
    }

    String activeModifierSummary() {
        StringBuilder sb = new StringBuilder();
        byte mask = activeModifierMask();
        if ((mask & FlashLinkVirtualKeyboardLayout.MOD_CTRL) != 0) appendBadge(sb, "Ctrl");
        if ((mask & FlashLinkVirtualKeyboardLayout.MOD_META) != 0) appendBadge(sb, "Win");
        if ((mask & FlashLinkVirtualKeyboardLayout.MOD_ALT) != 0) appendBadge(sb, "Alt");
        if ((mask & FlashLinkVirtualKeyboardLayout.MOD_SHIFT) != 0) appendBadge(sb, "Shift");
        if (isFnActive()) appendBadge(sb, "Fn");
        return sb.toString();
    }

    private static void appendBadge(StringBuilder sb, String label) {
        if (sb.length() > 0) sb.append(" + ");
        sb.append(label);
    }
}
