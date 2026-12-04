// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * Standard 75% exploded keyboard layout (80 PC keys + 1 top-right dock action slot).
 * Every row spans exactly 16.00 key units (U) across 6 rows.
 */
final class FlashLinkVirtualKeyboardLayout {
    static final int ROWS = 6;
    static final float TOTAL_UNITS = 16.0f;

    // Windows Virtual-Key codes (sent as 0x8000 | vk to Moonlight/Sunshine).
    static final int VK_NONE = 0;
    static final int VK_BACK = 0x08;
    static final int VK_TAB = 0x09;
    static final int VK_RETURN = 0x0D;
    static final int VK_PAUSE = 0x13;
    static final int VK_CAPITAL = 0x14;
    static final int VK_ESCAPE = 0x1B;
    static final int VK_SPACE = 0x20;
    static final int VK_PRIOR = 0x21;
    static final int VK_NEXT = 0x22;
    static final int VK_END = 0x23;
    static final int VK_HOME = 0x24;
    static final int VK_LEFT = 0x25;
    static final int VK_UP = 0x26;
    static final int VK_RIGHT = 0x27;
    static final int VK_DOWN = 0x28;
    static final int VK_SNAPSHOT = 0x2C;
    static final int VK_INSERT = 0x2D;
    static final int VK_DELETE = 0x2E;
    static final int VK_LWIN = 0x5B;
    static final int VK_APPS = 0x5D;
    static final int VK_F1 = 0x70;
    static final int VK_LSHIFT = 0xA0;
    static final int VK_RSHIFT = 0xA1;
    static final int VK_LCONTROL = 0xA2;
    static final int VK_LMENU = 0xA4;
    static final int VK_RMENU = 0xA5;
    static final int VK_OEM_1 = 0xBA;      // ; :
    static final int VK_OEM_PLUS = 0xBB;   // = +
    static final int VK_OEM_COMMA = 0xBC;  // , <
    static final int VK_OEM_MINUS = 0xBD;  // - _
    static final int VK_OEM_PERIOD = 0xBE; // . >
    static final int VK_OEM_2 = 0xBF;      // / ?
    static final int VK_OEM_3 = 0xC0;      // ` ~
    static final int VK_OEM_4 = 0xDB;      // [ {
    static final int VK_OEM_5 = 0xDC;      // \ |
    static final int VK_OEM_6 = 0xDD;      // ] }
    static final int VK_OEM_7 = 0xDE;      // ' "

    // Moonlight KeyboardPacket modifier bits.
    static final byte MOD_NONE = 0x00;
    static final byte MOD_SHIFT = 0x01;
    static final byte MOD_CTRL = 0x02;
    static final byte MOD_ALT = 0x04;
    static final byte MOD_META = 0x08;

    enum Style { PRIMARY, SECONDARY, ACCENT, UTILITY }

    enum Action { KEY, MODIFIER, FN, DOCK }

    static final class Key {
        final int index;
        final int row;
        final float xU;
        final float widthU;
        final String label;
        final String shiftLabel;
        final String fnLabel;
        final int vk;
        final int fnVk;
        final byte modifierMask;
        final Style style;
        final Action action;

        Key(int index, int row, float xU, float widthU, String label, String shiftLabel,
            String fnLabel, int vk, int fnVk, byte modifierMask, Style style, Action action) {
            this.index = index;
            this.row = row;
            this.xU = xU;
            this.widthU = widthU;
            this.label = label;
            this.shiftLabel = shiftLabel;
            this.fnLabel = fnLabel;
            this.vk = vk;
            this.fnVk = fnVk;
            this.modifierMask = modifierMask;
            this.style = style;
            this.action = action;
        }

        boolean hasFnAlternate() {
            return fnVk != VK_NONE;
        }
    }

    static final List<Key> KEYS = buildKeys();

    private FlashLinkVirtualKeyboardLayout() {}

    static int hitTest(float x, float y, float gridWidth, float gridHeight) {
        if (gridWidth <= 0f || gridHeight <= 0f || x < 0f || y < 0f || x > gridWidth || y > gridHeight) {
            return -1;
        }
        int row = Math.min(ROWS - 1, (int) (y / (gridHeight / ROWS)));
        float u = x / (gridWidth / TOTAL_UNITS);
        for (int i = 0; i < KEYS.size(); i++) {
            Key key = KEYS.get(i);
            if (key.row == row && u >= key.xU && u <= key.xU + key.widthU) {
                return i;
            }
        }
        return -1;
    }

    private static List<Key> buildKeys() {
        List<Key> keys = new ArrayList<>(82);
        RowBuilder r0 = new RowBuilder(keys, 0);
        r0.add("Esc", null, null, VK_ESCAPE, VK_NONE, MOD_NONE, Style.ACCENT, Action.KEY, 1.0f);
        r0.gap(0.25f);
        for (int i = 0; i < 4; i++) {
            r0.add("F" + (i + 1), null, null, VK_F1 + i, VK_NONE, MOD_NONE, Style.PRIMARY, Action.KEY, 1.0f);
        }
        r0.gap(0.25f);
        for (int i = 4; i < 8; i++) {
            r0.add("F" + (i + 1), null, null, VK_F1 + i, VK_NONE, MOD_NONE, Style.SECONDARY, Action.KEY, 1.0f);
        }
        r0.gap(0.25f);
        for (int i = 8; i < 12; i++) {
            r0.add("F" + (i + 1), null, null, VK_F1 + i, VK_NONE, MOD_NONE, Style.PRIMARY, Action.KEY, 1.0f);
        }
        r0.gap(0.25f);
        r0.add("Del", null, "Ins", VK_DELETE, VK_INSERT, MOD_NONE, Style.SECONDARY, Action.KEY, 1.0f);
        r0.add("收起", null, null, VK_NONE, VK_NONE, MOD_NONE, Style.UTILITY, Action.DOCK, 1.0f);

        RowBuilder r1 = new RowBuilder(keys, 1);
        r1.dual("`", "~", VK_OEM_3, 1.0f);
        String[] digits = {"1", "2", "3", "4", "5", "6", "7", "8", "9", "0"};
        String[] shiftedDigits = {"!", "@", "#", "$", "%", "^", "&", "*", "(", ")"};
        int[] digitVks = {'1', '2', '3', '4', '5', '6', '7', '8', '9', '0'};
        for (int i = 0; i < digits.length; i++) {
            r1.dual(digits[i], shiftedDigits[i], digitVks[i], 1.0f);
        }
        r1.dual("-", "_", VK_OEM_MINUS, 1.0f);
        r1.dual("=", "+", VK_OEM_PLUS, 1.0f);
        r1.add("Backspace", null, null, VK_BACK, VK_NONE, MOD_NONE, Style.SECONDARY, Action.KEY, 2.0f);
        r1.add("Home", null, "End", VK_HOME, VK_END, MOD_NONE, Style.SECONDARY, Action.KEY, 1.0f);

        RowBuilder r2 = new RowBuilder(keys, 2);
        r2.add("Tab", null, null, VK_TAB, VK_NONE, MOD_NONE, Style.SECONDARY, Action.KEY, 1.5f);
        for (char c : "QWERTYUIOP".toCharArray()) {
            r2.letter(c);
        }
        r2.dual("[", "{", VK_OEM_4, 1.0f);
        r2.dual("]", "}", VK_OEM_6, 1.0f);
        r2.dual("\\", "|", VK_OEM_5, 1.5f);
        r2.add("PgUp", null, "PrtSc", VK_PRIOR, VK_SNAPSHOT, MOD_NONE, Style.SECONDARY, Action.KEY, 1.0f);

        RowBuilder r3 = new RowBuilder(keys, 3);
        r3.add("Caps", null, null, VK_CAPITAL, VK_NONE, MOD_NONE, Style.SECONDARY, Action.KEY, 1.75f);
        for (char c : "ASDFGHJKL".toCharArray()) {
            r3.letter(c);
        }
        r3.dual(";", ":", VK_OEM_1, 1.0f);
        r3.dual("'", "\"", VK_OEM_7, 1.0f);
        r3.add("Enter", null, null, VK_RETURN, VK_NONE, MOD_NONE, Style.ACCENT, Action.KEY, 2.25f);
        r3.add("PgDn", null, "Pause", VK_NEXT, VK_PAUSE, MOD_NONE, Style.SECONDARY, Action.KEY, 1.0f);

        RowBuilder r4 = new RowBuilder(keys, 4);
        r4.add("Shift", null, null, VK_LSHIFT, VK_NONE, MOD_SHIFT, Style.SECONDARY, Action.MODIFIER, 2.25f);
        for (char c : "ZXCVBNM".toCharArray()) {
            r4.letter(c);
        }
        r4.dual(",", "<", VK_OEM_COMMA, 1.0f);
        r4.dual(".", ">", VK_OEM_PERIOD, 1.0f);
        r4.dual("/", "?", VK_OEM_2, 1.0f);
        r4.add("Shift", null, null, VK_RSHIFT, VK_NONE, MOD_SHIFT, Style.SECONDARY, Action.MODIFIER, 1.75f);
        r4.add("↑", null, "PgUp", VK_UP, VK_PRIOR, MOD_NONE, Style.ACCENT, Action.KEY, 1.0f);

        RowBuilder r5 = new RowBuilder(keys, 5);
        r5.add("Ctrl", null, null, VK_LCONTROL, VK_NONE, MOD_CTRL, Style.SECONDARY, Action.MODIFIER, 1.25f);
        r5.add("Win", null, null, VK_LWIN, VK_NONE, MOD_META, Style.SECONDARY, Action.MODIFIER, 1.25f);
        r5.add("Alt", null, null, VK_LMENU, VK_NONE, MOD_ALT, Style.SECONDARY, Action.MODIFIER, 1.25f);
        r5.add("Space", null, null, VK_SPACE, VK_NONE, MOD_NONE, Style.ACCENT, Action.KEY, 6.25f);
        r5.add("Alt", null, "Menu", VK_RMENU, VK_APPS, MOD_ALT, Style.SECONDARY, Action.MODIFIER, 1.25f);
        r5.add("Fn", null, null, VK_NONE, VK_NONE, MOD_NONE, Style.SECONDARY, Action.FN, 1.25f);
        r5.gap(0.5f);
        r5.add("←", null, "Home", VK_LEFT, VK_HOME, MOD_NONE, Style.ACCENT, Action.KEY, 1.0f);
        r5.add("↓", null, "PgDn", VK_DOWN, VK_NEXT, MOD_NONE, Style.ACCENT, Action.KEY, 1.0f);
        r5.add("→", null, "End", VK_RIGHT, VK_END, MOD_NONE, Style.ACCENT, Action.KEY, 1.0f);

        return Collections.unmodifiableList(keys);
    }

    private static final class RowBuilder {
        private final List<Key> out;
        private final int row;
        private float cursor;

        RowBuilder(List<Key> out, int row) {
            this.out = out;
            this.row = row;
        }

        void gap(float units) {
            cursor += units;
        }

        void letter(char upper) {
            add(String.valueOf(upper), null, null, upper, VK_NONE, MOD_NONE,
                    Style.PRIMARY, Action.KEY, 1.0f);
        }

        void dual(String base, String shifted, int vk, float widthU) {
            add(base, shifted, null, vk, VK_NONE, MOD_NONE, Style.PRIMARY, Action.KEY, widthU);
        }

        void add(String label, String shiftLabel, String fnLabel, int vk, int fnVk,
                 byte modifierMask, Style style, Action action, float widthU) {
            out.add(new Key(out.size(), row, cursor, widthU, label, shiftLabel, fnLabel,
                    vk, fnVk, modifierMask, style, action));
            cursor += widthU;
        }
    }
}
