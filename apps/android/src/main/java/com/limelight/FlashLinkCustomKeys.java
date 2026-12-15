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
 * combo presses, key recording, persistence and default placement. Key codes and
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

    /** A one-tap modifier+key preset shown in the common tab. */
    static final class Preset {
        final int vk;
        final byte modifiers;
        final String label;

        Preset(int vk, byte modifiers) {
            this.vk = vk;
            this.modifiers = modifiers;
            this.label = FlashLinkCustomKeys.label(vk, modifiers);
        }
    }

    /** Editor tabs. All tabs except COMMON partition {@link #catalog()} without overlap. */
    enum Category {
        COMMON("常用"),
        LETTERS("字母"),
        DIGITS("数字"),
        FUNCTION("功能"),
        CONTROL("导航"),
        SYMBOLS("符号");

        final String label;

        Category(String label) {
            this.label = label;
        }
    }

    static final int QWERTY_MIN_WIDTH_DP = 420;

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
    private static final List<Preset> PRESETS = buildPresets();
    private static final List<Choice> COMMON_CHOICES = pickByVks(new int[]{
            FlashLinkVirtualKeyboardLayout.VK_ESCAPE,
            FlashLinkVirtualKeyboardLayout.VK_SPACE,
            FlashLinkVirtualKeyboardLayout.VK_RETURN,
            FlashLinkVirtualKeyboardLayout.VK_TAB,
            FlashLinkVirtualKeyboardLayout.VK_BACK,
            FlashLinkVirtualKeyboardLayout.VK_DELETE,
            FlashLinkVirtualKeyboardLayout.VK_PRIOR,
            FlashLinkVirtualKeyboardLayout.VK_NEXT,
            FlashLinkVirtualKeyboardLayout.VK_UP,
            FlashLinkVirtualKeyboardLayout.VK_DOWN,
            FlashLinkVirtualKeyboardLayout.VK_LEFT,
            FlashLinkVirtualKeyboardLayout.VK_RIGHT,
            FlashLinkVirtualKeyboardLayout.VK_F1 + 4,  // F5
            FlashLinkVirtualKeyboardLayout.VK_F1 + 10, // F11
            FlashLinkVirtualKeyboardLayout.VK_F1 + 11, // F12
    });
    private static final List<Choice> LETTER_CHOICES = filterCategory(Category.LETTERS);
    private static final List<Choice> DIGIT_CHOICES = filterCategory(Category.DIGITS);
    private static final List<Choice> FUNCTION_CHOICES = filterCategory(Category.FUNCTION);
    private static final List<Choice> CONTROL_CHOICES = orderControlChoices();
    private static final List<Choice> SYMBOL_CHOICES = filterCategory(Category.SYMBOLS);
    private static final List<List<Choice>> QWERTY_LETTER_ROWS = buildQwertyRows();

    private FlashLinkCustomKeys() {}

    /** Selectable main keys, in keyboard order, without modifiers or utility slots. */
    static List<Choice> catalog() {
        return CATALOG;
    }

    /** Curated desktop shortcut combinations offered in the common tab. */
    static List<Preset> presets() {
        return PRESETS;
    }

    /** Keys displayed under one editor tab. */
    static List<Choice> choices(Category category) {
        switch (category) {
            case COMMON: return COMMON_CHOICES;
            case LETTERS: return LETTER_CHOICES;
            case DIGITS: return DIGIT_CHOICES;
            case FUNCTION: return FUNCTION_CHOICES;
            case CONTROL: return CONTROL_CHOICES;
            case SYMBOLS: return SYMBOL_CHOICES;
            default: throw new AssertionError(category);
        }
    }

    /** Three QWERTY rows for wide editors (10 / 9 / 7 letters). */
    static List<List<Choice>> qwertyLetterRows() {
        return QWERTY_LETTER_ROWS;
    }

    /** Canonical non-COMMON category containing {@code vk}, or null if not in {@link #catalog()}. */
    static Category categoryOf(int vk) {
        boolean inCatalog = false;
        for (Choice choice : CATALOG) {
            if (choice.vk == vk) {
                inCatalog = true;
                break;
            }
        }
        if (!inCatalog) return null;
        if (vk >= 'A' && vk <= 'Z') return Category.LETTERS;
        if (vk >= '0' && vk <= '9') return Category.DIGITS;
        if (vk >= FlashLinkVirtualKeyboardLayout.VK_F1 && vk <= FlashLinkVirtualKeyboardLayout.VK_F1 + 11) {
            return Category.FUNCTION;
        }
        switch (vk) {
            case FlashLinkVirtualKeyboardLayout.VK_OEM_1:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_PLUS:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_COMMA:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_MINUS:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_PERIOD:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_2:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_3:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_4:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_5:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_6:
            case FlashLinkVirtualKeyboardLayout.VK_OEM_7:
                return Category.SYMBOLS;
            default:
                return Category.CONTROL;
        }
    }

    /** Whether {@code vk} appears in {@code category}'s selectable keys. */
    static boolean inCategory(Category category, int vk) {
        for (Choice choice : choices(category)) {
            if (choice.vk == vk) return true;
        }
        return false;
    }

    /** Column count for one-tap combo presets given the editor's inner width in dp. */
    static int presetColumns(int widthDp) {
        if (widthDp >= 420) return 4;
        if (widthDp >= 290) return 3;
        return 2;
    }

    /** Column count for a category's key grid given the editor's inner width in dp. */
    static int columnsFor(Category category, int widthDp) {
        switch (category) {
            case LETTERS:
                return widthDp >= 320 ? 7 : 6;
            case DIGITS:
                return widthDp >= 400 ? 10 : 5;
            case FUNCTION:
            case SYMBOLS:
                return widthDp >= 420 ? 6 : 4;
            case COMMON:
            case CONTROL:
            default:
                if (widthDp >= 440) return 5;
                if (widthDp >= 320) return 4;
                return 3;
        }
    }

    private static List<Preset> buildPresets() {
        List<Preset> list = new ArrayList<>(8);
        list.add(new Preset('C', FlashLinkVirtualKeyboardLayout.MOD_CTRL));
        list.add(new Preset('V', FlashLinkVirtualKeyboardLayout.MOD_CTRL));
        list.add(new Preset('Z', FlashLinkVirtualKeyboardLayout.MOD_CTRL));
        list.add(new Preset('S', FlashLinkVirtualKeyboardLayout.MOD_CTRL));
        list.add(new Preset('A', FlashLinkVirtualKeyboardLayout.MOD_CTRL));
        list.add(new Preset(FlashLinkVirtualKeyboardLayout.VK_TAB, FlashLinkVirtualKeyboardLayout.MOD_ALT));
        list.add(new Preset(FlashLinkVirtualKeyboardLayout.VK_F1 + 3, FlashLinkVirtualKeyboardLayout.MOD_ALT));
        list.add(new Preset('D', FlashLinkVirtualKeyboardLayout.MOD_META));
        return Collections.unmodifiableList(list);
    }

    private static List<Choice> pickByVks(int[] vks) {
        List<Choice> picked = new ArrayList<>(vks.length);
        for (int vk : vks) {
            for (Choice choice : CATALOG) {
                if (choice.vk == vk) {
                    picked.add(choice);
                    break;
                }
            }
        }
        return Collections.unmodifiableList(picked);
    }

    private static List<Choice> filterCategory(Category category) {
        List<Choice> result = new ArrayList<>();
        for (Choice choice : CATALOG) {
            if (categoryOf(choice.vk) == category) {
                result.add(choice);
            }
        }
        return Collections.unmodifiableList(result);
    }

    private static List<Choice> orderControlChoices() {
        int[] preferred = {
                FlashLinkVirtualKeyboardLayout.VK_ESCAPE,
                FlashLinkVirtualKeyboardLayout.VK_TAB,
                FlashLinkVirtualKeyboardLayout.VK_RETURN,
                FlashLinkVirtualKeyboardLayout.VK_SPACE,
                FlashLinkVirtualKeyboardLayout.VK_BACK,
                FlashLinkVirtualKeyboardLayout.VK_DELETE,
                FlashLinkVirtualKeyboardLayout.VK_UP,
                FlashLinkVirtualKeyboardLayout.VK_DOWN,
                FlashLinkVirtualKeyboardLayout.VK_LEFT,
                FlashLinkVirtualKeyboardLayout.VK_RIGHT,
                FlashLinkVirtualKeyboardLayout.VK_PRIOR,
                FlashLinkVirtualKeyboardLayout.VK_NEXT,
                FlashLinkVirtualKeyboardLayout.VK_HOME,
                FlashLinkVirtualKeyboardLayout.VK_END,
                FlashLinkVirtualKeyboardLayout.VK_INSERT,
                FlashLinkVirtualKeyboardLayout.VK_CAPITAL,
                FlashLinkVirtualKeyboardLayout.VK_SNAPSHOT,
                FlashLinkVirtualKeyboardLayout.VK_PAUSE,
                FlashLinkVirtualKeyboardLayout.VK_APPS,
        };
        List<Choice> ordered = new ArrayList<>(pickByVks(preferred));
        for (Choice choice : filterCategory(Category.CONTROL)) {
            if (!ordered.contains(choice)) ordered.add(choice);
        }
        return Collections.unmodifiableList(ordered);
    }

    private static List<List<Choice>> buildQwertyRows() {
        String[] rows = {"QWERTYUIOP", "ASDFGHJKL", "ZXCVBNM"};
        List<List<Choice>> out = new ArrayList<>(rows.length);
        for (String row : rows) {
            int[] vks = new int[row.length()];
            for (int i = 0; i < row.length(); i++) {
                vks[i] = row.charAt(i);
            }
            out.add(pickByVks(vks));
        }
        return Collections.unmodifiableList(out);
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

    /** VK_NONE denotes a modifier-only shortcut in the existing six-field storage format. */
    static boolean supported(int vk, byte modifiers) {
        if ((modifiers & ~MODIFIER_MASK) != 0) return false;
        return vk == FlashLinkVirtualKeyboardLayout.VK_NONE ? modifiers != 0 : supported(vk);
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
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < MOD_BITS.length; i++) {
            if ((modifiers & MOD_BITS[i]) == 0) continue;
            if (out.length() > 0) out.append('+');
            out.append(MOD_NAMES[i]);
        }
        if (vk == FlashLinkVirtualKeyboardLayout.VK_NONE) return out.toString();
        if (out.length() > 0) out.append('+');
        String key = keyLabel(vk);
        if (key == null) key = "0x" + Integer.toHexString(vk & 0xFF).toUpperCase();
        return out.append(key).toString();
    }

    /**
     * All on-screen inputs share the same host keyboard. Only the first finger sends DOWN
     * and the last sends UP, even across the wheel, floating keyboard and pinned shortcuts.
     */
    static final class Presses {
        private final Sender sender;
        private final int[] counts = new int[256];

        Presses(Sender sender) {
            this.sender = sender;
        }

        private boolean held(int vk) {
            return counts[vk] > 0 || sender.held(vk);
        }

        void key(int vk, boolean down) {
            if (vk <= FlashLinkVirtualKeyboardLayout.VK_NONE || vk >= counts.length) return;
            if (down) {
                if (++counts[vk] > 1) return;
            } else {
                if (counts[vk] == 0 || --counts[vk] > 0) return;
            }
            if (sender.held(vk)) return;
            int mask = 0;
            for (int i = 0; i < MOD_BITS.length; i++) {
                if (held(MOD_VKS[i]) || held(RIGHT_MOD_VKS[i])) mask |= MOD_BITS[i];
            }
            sender.key(vk, down, (byte) mask);
        }

        final class Press {
            private final int[] keys = new int[MOD_BITS.length + 1];
            private int size;

            private void acquire(int vk) {
                keys[size++] = vk;
                key(vk, true);
            }

            void release() {
                while (size > 0) key(keys[--size], false);
            }
        }

        Press press(int vk, byte modifiers) {
            Press press = new Press();
            if (!supported(vk, modifiers)) return press;
            if (vk != FlashLinkVirtualKeyboardLayout.VK_NONE && sender.held(vk)) return press;
            for (int i = 0; i < MOD_BITS.length; i++) {
                if ((modifiers & MOD_BITS[i]) == 0) continue;
                int left = MOD_VKS[i], right = RIGHT_MOD_VKS[i];
                if (sender.held(left) || sender.held(right)) continue;
                press.acquire(counts[right] > 0 ? right : left);
            }
            if (vk != FlashLinkVirtualKeyboardLayout.VK_NONE) press.acquire(vk);
            return press;
        }

        void tap(int vk, byte modifiers) {
            // A tap cannot re-press a main key already held by another on-screen input.
            if (vk > 0 && vk < counts.length && counts[vk] > 0) return;
            press(vk, modifiers).release();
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
                byte modifiers = (byte) (Integer.parseInt(fields[2].trim()) & MODIFIER_MASK);
                boolean pinned = "1".equals(fields[3].trim());
                float x = Float.parseFloat(fields[4].trim());
                float y = Float.parseFloat(fields[5].trim());
                if (id <= 0 || ids.contains(id) || !supported(vk, modifiers)) continue;
                if (pinned && !canPin(entries)) pinned = false;
                ids.add(id);
                entries.add(new Entry(id, vk, modifiers, pinned,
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

    /** Captures the first main key, or the modifier chord when the user starts releasing it. */
    static final class Recorder {
        // A recording can finish or be cancelled while its physical keys are still down.
        private final Set<Long> capturedPresses = new LinkedHashSet<>();
        // Only a modifier pressed in this recording can complete it on release.
        private final Set<Long> activeModifiers = new LinkedHashSet<>();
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
            activeModifiers.clear();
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
        boolean keyDown(long id, int key, int eventModifiers) {
            if (captured || key == FlashLinkVirtualKeyboardLayout.VK_NONE) return false;
            int bit = modifierBit(key);
            if (bit != 0) {
                activeModifiers.add(id);
                held |= bit | (eventModifiers & MODIFIER_MASK);
                return false;
            }
            if (!supported(key)) return false;
            vk = key;
            modifiers = (byte) ((held | eventModifiers) & MODIFIER_MASK);
            captured = true;
            return true;
        }

        boolean keyUp(long id, boolean canceled) {
            if (captured || !activeModifiers.remove(id)) return false;
            if (canceled) {
                reset();
                return false;
            }
            modifiers = (byte) held;
            captured = true;
            return true;
        }
    }
}
