// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;

/**
 * Custom shortcut keys that live on the shortcut page and can be pinned to the stream view.
 *
 * Pure model with no Android dependencies: the selectable key catalog, composed labels,
 * one-shot combo sending, key recording, persistence and default placement. Key codes and
 * modifier bits are the Windows virtual-key values already used by the built-in keyboard.
 */
final class FlashLinkCustomKeys {
    static final int MAX_ENTRIES = 24;
    static final int MAX_PINNED = 12;

    /** Receives the key events of one shortcut, in press order. */
    interface Sender {
        void key(int vk, boolean down, byte modifiers);

        /** Whether another input source is already holding this key on the host. */
        default boolean held(int vk) { return false; }
    }

    /** One saved shortcut. Positions are fractions of the safe-area travel. */
    static final class Entry {
        final int id;
        final int vk;
        final byte modifiers;
        final String label;
        boolean pinned;
        float x;
        float y;

        Entry(int id, int vk, byte modifiers, boolean pinned, float x, float y) {
            this.id = id;
            this.vk = vk;
            this.modifiers = modifiers;
            this.label = FlashLinkCustomKeys.label(vk, modifiers);
            this.pinned = pinned;
            this.x = x;
            this.y = y;
        }
    }

    /** A key the editor can offer. */
    static final class Choice {
        final int vk;
        final String label;

        Choice(int vk, String label) {
            this.vk = vk;
            this.label = label;
        }
    }

    // Modifier order used for both labels and press order.
    private static final int[] MOD_BITS = {
            FlashLinkVirtualKeyboardLayout.MOD_CTRL,
            FlashLinkVirtualKeyboardLayout.MOD_ALT,
            FlashLinkVirtualKeyboardLayout.MOD_SHIFT,
            FlashLinkVirtualKeyboardLayout.MOD_META,
    };
    private static final int[] MOD_VKS = {
            FlashLinkVirtualKeyboardLayout.VK_LCONTROL,
            FlashLinkVirtualKeyboardLayout.VK_LMENU,
            FlashLinkVirtualKeyboardLayout.VK_LSHIFT,
            FlashLinkVirtualKeyboardLayout.VK_LWIN,
    };
    private static final String[] MOD_NAMES = {"Ctrl", "Alt", "Shift", "Win"};

    private static final int VK_RCONTROL = 0xA3;
    private static final int VK_RWIN = 0x5C;
    private static final int[] RIGHT_MOD_VKS = {
            VK_RCONTROL, FlashLinkVirtualKeyboardLayout.VK_RMENU,
            FlashLinkVirtualKeyboardLayout.VK_RSHIFT, VK_RWIN,
    };
    private static final int MODIFIER_MASK = 0x0F;

    private static final List<Choice> CATALOG = buildCatalog();

    private FlashLinkCustomKeys() {}

    /** Selectable main keys, in keyboard order, without modifiers or utility slots. */
    static List<Choice> catalog() {
        return CATALOG;
    }

    private static List<Choice> buildCatalog() {
        List<Choice> choices = new ArrayList<>();
        Set<Integer> seen = new LinkedHashSet<>();
        for (FlashLinkVirtualKeyboardLayout.Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            if (key.action == FlashLinkVirtualKeyboardLayout.Action.KEY && seen.add(key.vk)) {
                choices.add(new Choice(key.vk, key.label));
            }
            if (key.hasFnAlternate() && seen.add(key.fnVk)) {
                choices.add(new Choice(key.fnVk, key.fnLabel));
            }
        }
        return Collections.unmodifiableList(choices);
    }

    /** Label of a single key, or null when the key cannot be sent as a shortcut main key. */
    static String keyLabel(int vk) {
        if (vk == FlashLinkVirtualKeyboardLayout.VK_NONE || modifierBit(vk) != 0) return null;
        for (Choice choice : CATALOG) {
            if (choice.vk == vk) return choice.label;
        }
        if (vk >= 'A' && vk <= 'Z') return String.valueOf((char) vk);
        if (vk >= '0' && vk <= '9') return String.valueOf((char) vk);
        if (vk >= 0x60 && vk <= 0x69) return "Num" + (vk - 0x60);
        switch (vk) {
            case 0x90: return "NumLock";
            case 0x91: return "ScrLk";
            case 0x6A: return "Num*";
            case 0x6B: return "Num+";
            case 0x6D: return "Num-";
            case 0x6E: return "Num.";
            case 0x6F: return "Num/";
            case 0x0C: return "Clear";
            default: return null;
        }
    }

    /** True when the key can be the main key of a shortcut. */
    static boolean supported(int vk) {
        return keyLabel(vk) != null;
    }

    /** Modifier bit of a modifier key, or 0 for every other key. */
    static int modifierBit(int vk) {
        switch (vk) {
            case FlashLinkVirtualKeyboardLayout.VK_LSHIFT:
            case FlashLinkVirtualKeyboardLayout.VK_RSHIFT:
                return FlashLinkVirtualKeyboardLayout.MOD_SHIFT;
            case FlashLinkVirtualKeyboardLayout.VK_LCONTROL:
            case VK_RCONTROL:
                return FlashLinkVirtualKeyboardLayout.MOD_CTRL;
            case FlashLinkVirtualKeyboardLayout.VK_LMENU:
            case FlashLinkVirtualKeyboardLayout.VK_RMENU:
                return FlashLinkVirtualKeyboardLayout.MOD_ALT;
            case FlashLinkVirtualKeyboardLayout.VK_LWIN:
            case VK_RWIN:
                return FlashLinkVirtualKeyboardLayout.MOD_META;
            default:
                return 0;
        }
    }

    /** Composed label such as {@code Ctrl+C}. */
    static String label(int vk, byte modifiers) {
        String key = keyLabel(vk);
        if (key == null) key = "0x" + Integer.toHexString(vk & 0xFF).toUpperCase();
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < MOD_BITS.length; i++) {
            if ((modifiers & MOD_BITS[i]) == 0) continue;
            out.append(MOD_NAMES[i]).append('+');
        }
        return out.append(key).toString();
    }

    /**
     * Borrows modifiers already held by the user and releases only keys pressed by this shortcut.
     */
    static void send(int vk, byte modifiers, Sender sender) {
        if (vk == FlashLinkVirtualKeyboardLayout.VK_NONE || sender == null || sender.held(vk)) return;
        int mask = 0;
        for (int i = 0; i < MOD_BITS.length; i++) {
            if (sender.held(MOD_VKS[i]) || sender.held(RIGHT_MOD_VKS[i])) mask |= MOD_BITS[i];
        }
        int toPress = modifiers & ~mask;
        for (int i = 0; i < MOD_BITS.length; i++) {
            if ((toPress & MOD_BITS[i]) == 0) continue;
            mask |= MOD_BITS[i];
            sender.key(MOD_VKS[i], true, (byte) mask);
        }
        sender.key(vk, true, (byte) mask);
        sender.key(vk, false, (byte) mask);
        for (int i = MOD_BITS.length - 1; i >= 0; i--) {
            if ((toPress & MOD_BITS[i]) == 0) continue;
            mask &= ~MOD_BITS[i];
            sender.key(MOD_VKS[i], false, (byte) mask);
        }
    }

    static int pinnedCount(List<Entry> entries) {
        int count = 0;
        for (Entry entry : entries) {
            if (entry.pinned) count++;
        }
        return count;
    }

    static boolean canPin(List<Entry> entries) {
        return pinnedCount(entries) < MAX_PINNED;
    }

    static boolean contains(List<Entry> entries, int vk, byte modifiers) {
        for (Entry entry : entries) {
            if (entry.vk == vk && entry.modifiers == modifiers) return true;
        }
        return false;
    }

    static Entry find(List<Entry> entries, int id) {
        for (Entry entry : entries) {
            if (entry.id == id) return entry;
        }
        return null;
    }

    static int nextId(List<Entry> entries) {
        int next = 1;
        for (Entry entry : entries) {
            if (entry.id >= next) next = entry.id + 1;
        }
        return next;
    }

    /** Six shortcuts down each edge, leaving the middle of the stream available. */
    static float[] defaultPosition(int index) {
        int slot = Math.max(0, Math.min(index, MAX_PINNED - 1));
        return new float[]{slot < 6 ? 0.03f : 0.97f, 0.08f + 0.17f * (slot % 6)};
    }

    private static boolean positionTaken(List<Entry> entries, int count, float x, float y, float tolerance) {
        for (int i = 0; i < count; i++) {
            Entry other = entries.get(i);
            if (other.pinned && Math.abs(other.x - x) < tolerance && Math.abs(other.y - y) < tolerance) {
                return true;
            }
        }
        return false;
    }

    static void placeForPin(List<Entry> entries, Entry entry) {
        // Reserve just under half a row so dragging a button slightly still occupies its slot.
        final float clearance = 0.08f;
        if (!positionTaken(entries, entries.size(), entry.x, entry.y, clearance)) return;
        // At most MAX_PINNED - 1 other distinct spots can be occupied.
        for (int i = 0; i < MAX_PINNED; i++) {
            float[] spot = defaultPosition(i);
            if (!positionTaken(entries, entries.size(), spot[0], spot[1], clearance)) {
                entry.x = spot[0];
                entry.y = spot[1];
                return;
            }
        }
    }

    static float clampFraction(float value) {
        if (Float.isNaN(value)) return 0f;
        if (value < 0f) return 0f;
        if (value > 1f) return 1f;
        return value;
    }

    static String encode(List<Entry> entries) {
        StringBuilder out = new StringBuilder();
        for (Entry entry : entries) {
            if (out.length() > 0) out.append(';');
            out.append(entry.id).append(',')
                    .append(entry.vk).append(',')
                    .append(entry.modifiers & 0xFF).append(',')
                    .append(entry.pinned ? 1 : 0).append(',')
                    .append(fraction(entry.x)).append(',')
                    .append(fraction(entry.y));
        }
        return out.toString();
    }

    private static String fraction(float value) {
        return Float.toString(Math.round(clampFraction(value) * 10000f) / 10000f);
    }

    /** Rebuilds saved shortcuts, dropping anything malformed, unsupported or over the limits. */
    static List<Entry> decode(String encoded) {
        List<Entry> entries = new ArrayList<>();
        if (encoded == null || encoded.isEmpty()) return entries;
        Set<Integer> ids = new LinkedHashSet<>();
        for (String record : encoded.split(";")) {
            if (entries.size() >= MAX_ENTRIES) break;
            String[] fields = record.split(",");
            if (fields.length != 6) continue;
            try {
                int id = Integer.parseInt(fields[0].trim());
                int vk = Integer.parseInt(fields[1].trim());
                int modifiers = Integer.parseInt(fields[2].trim());
                boolean pinned = "1".equals(fields[3].trim());
                float x = Float.parseFloat(fields[4].trim());
                float y = Float.parseFloat(fields[5].trim());
                if (id <= 0 || ids.contains(id) || !supported(vk)) continue;
                if (pinned && !canPin(entries)) pinned = false;
                ids.add(id);
                entries.add(new Entry(id, vk, (byte) (modifiers & MODIFIER_MASK), pinned,
                        clampFraction(x), clampFraction(y)));
            } catch (NumberFormatException malformed) {
                // A damaged record must not cost the remaining shortcuts.
            }
        }
        // Older builds could save multiple pinned buttons at exactly the same spot.
        // Keep the first and reserve every other saved position before moving duplicates.
        for (int i = 0; i < entries.size(); i++) {
            Entry entry = entries.get(i);
            if (entry.pinned && positionTaken(entries, i, entry.x, entry.y, 0.0001f)) {
                placeForPin(entries, entry);
            }
        }
        return entries;
    }

    /** Captures the first main key of a recording, remembering held modifiers. */
    static final class Recorder {
        // A recording can finish or be cancelled while its physical keys are still down.
        private final Set<Long> capturedPresses = new LinkedHashSet<>();
        private int vk = FlashLinkVirtualKeyboardLayout.VK_NONE;
        private byte modifiers;
        private boolean captured;
        private int held;

        boolean consumeDown(long id, boolean recording, boolean repeat) {
            if (!repeat) {
                if (recording) suppressUntilUp(id);
                else capturedPresses.remove(id);
            }
            return capturedPresses.contains(id);
        }

        void suppressUntilUp(long id) {
            capturedPresses.add(id);
        }

        boolean consumeUp(long id) {
            return capturedPresses.remove(id);
        }

        void reset() {
            vk = FlashLinkVirtualKeyboardLayout.VK_NONE;
            modifiers = 0;
            captured = false;
            held = 0;
        }

        boolean captured() {
            return captured;
        }

        int vk() {
            return vk;
        }

        byte modifiers() {
            return modifiers;
        }

        /** Feeds a key-down; returns true when a complete shortcut was captured. */
        boolean keyDown(int key, int eventModifiers) {
            if (captured || key == FlashLinkVirtualKeyboardLayout.VK_NONE) return false;
            int bit = modifierBit(key);
            if (bit != 0) {
                held |= bit;
                return false;
            }
            if (!supported(key)) return false;
            vk = key;
            modifiers = (byte) ((held | eventModifiers) & MODIFIER_MASK);
            captured = true;
            return true;
        }

        void keyUp(int key) {
            int bit = modifierBit(key);
            if (bit != 0) held &= ~bit;
        }
    }
}
