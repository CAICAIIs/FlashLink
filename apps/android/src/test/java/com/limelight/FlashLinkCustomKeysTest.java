// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

public final class FlashLinkCustomKeysTest {
    private static final int VK_ESCAPE = FlashLinkVirtualKeyboardLayout.VK_ESCAPE;
    private static final int VK_TAB = FlashLinkVirtualKeyboardLayout.VK_TAB;
    private static final int VK_RETURN = FlashLinkVirtualKeyboardLayout.VK_RETURN;
    private static final int VK_SPACE = FlashLinkVirtualKeyboardLayout.VK_SPACE;
    private static final int VK_PRIOR = FlashLinkVirtualKeyboardLayout.VK_PRIOR;
    private static final int VK_NEXT = FlashLinkVirtualKeyboardLayout.VK_NEXT;
    private static final int VK_LEFT = FlashLinkVirtualKeyboardLayout.VK_LEFT;
    private static final int VK_UP = FlashLinkVirtualKeyboardLayout.VK_UP;
    private static final int VK_RIGHT = FlashLinkVirtualKeyboardLayout.VK_RIGHT;
    private static final int VK_DOWN = FlashLinkVirtualKeyboardLayout.VK_DOWN;
    private static final int VK_F1 = FlashLinkVirtualKeyboardLayout.VK_F1;
    private static final int VK_F12 = FlashLinkVirtualKeyboardLayout.VK_F1 + 11;
    private static final int VK_LCONTROL = FlashLinkVirtualKeyboardLayout.VK_LCONTROL;
    private static final int VK_LMENU = FlashLinkVirtualKeyboardLayout.VK_LMENU;
    private static final int VK_LSHIFT = FlashLinkVirtualKeyboardLayout.VK_LSHIFT;
    private static final int VK_LWIN = FlashLinkVirtualKeyboardLayout.VK_LWIN;
    private static final int VK_NONE = FlashLinkVirtualKeyboardLayout.VK_NONE;
    private static final byte MOD_SHIFT = FlashLinkVirtualKeyboardLayout.MOD_SHIFT;
    private static final byte MOD_CTRL = FlashLinkVirtualKeyboardLayout.MOD_CTRL;
    private static final byte MOD_ALT = FlashLinkVirtualKeyboardLayout.MOD_ALT;
    private static final byte MOD_META = FlashLinkVirtualKeyboardLayout.MOD_META;

    private static final class Sink implements FlashLinkCustomKeys.Sender {
        final List<String> events = new ArrayList<>();

        @Override public void key(int vk, boolean down, byte modifiers) {
            events.add(String.format("0x%02X %s m=%d", vk, down ? "down" : "up", modifiers & 0xFF));
        }
    }

    private static void catalog() {
        List<FlashLinkCustomKeys.Choice> choices = FlashLinkCustomKeys.catalog();
        assert !choices.isEmpty();
        Set<Integer> seen = new HashSet<>();
        for (FlashLinkCustomKeys.Choice choice : choices) {
            assert seen.add(choice.vk) : "duplicate catalog key " + choice.vk;
            assert FlashLinkCustomKeys.supported(choice.vk);
            assert choice.label != null && !choice.label.isEmpty();
            assert FlashLinkCustomKeys.modifierBit(choice.vk) == 0;
        }
        assert has(choices, VK_ESCAPE) && has(choices, VK_TAB) && has(choices, VK_RETURN)
                && has(choices, VK_SPACE) && has(choices, VK_PRIOR) && has(choices, VK_NEXT)
                && has(choices, VK_LEFT) && has(choices, VK_UP) && has(choices, VK_RIGHT)
                && has(choices, VK_DOWN) && has(choices, VK_F1) && has(choices, VK_F12)
                && has(choices, 'A') && has(choices, '0');
        // Modifiers and the keyboard's utility slots are never offered as a main key.
        assert !has(choices, VK_LCONTROL) && !has(choices, VK_LWIN) && !has(choices, VK_NONE);
        assert !FlashLinkCustomKeys.supported(VK_NONE);
        assert !FlashLinkCustomKeys.supported(VK_LCONTROL);
        assert !FlashLinkCustomKeys.supported(VK_LMENU);
        assert FlashLinkCustomKeys.supported(0x60) && "Num0".equals(FlashLinkCustomKeys.keyLabel(0x60));
        assert "Menu".equals(FlashLinkCustomKeys.keyLabel(FlashLinkVirtualKeyboardLayout.VK_APPS));
        assert FlashLinkCustomKeys.keyLabel(0x07) == null;
        for (FlashLinkVirtualKeyboardLayout.Key key : FlashLinkVirtualKeyboardLayout.KEYS) {
            if (key.hasFnAlternate()) assert has(choices, key.fnVk) : key.fnLabel;
        }
        FlashLinkCustomKeys.Recorder recorder = new FlashLinkCustomKeys.Recorder();
        assert recorder.keyDown(1L, FlashLinkVirtualKeyboardLayout.VK_END, MOD_CTRL);
        assert "Ctrl+End".equals(FlashLinkCustomKeys.label(recorder.vk(), recorder.modifiers()));
        recorder.reset();
        assert recorder.keyDown(2L, FlashLinkVirtualKeyboardLayout.VK_INSERT, MOD_SHIFT);
        assert "Shift+Ins".equals(FlashLinkCustomKeys.label(recorder.vk(), recorder.modifiers()));
    }

    private static boolean has(List<FlashLinkCustomKeys.Choice> choices, int vk) {
        for (FlashLinkCustomKeys.Choice choice : choices) {
            if (choice.vk == vk) return true;
        }
        return false;
    }

    private static void labels() {
        assert !FlashLinkCustomKeys.supported(VK_NONE, (byte) 0);
        assert !FlashLinkCustomKeys.supported(VK_NONE, (byte) 0x10);
        assert !FlashLinkCustomKeys.supported(0x07, MOD_ALT);
        assert FlashLinkCustomKeys.supported(VK_NONE, MOD_ALT);
        assert "Alt".equals(FlashLinkCustomKeys.label(VK_NONE, MOD_ALT));
        assert "Ctrl+Alt".equals(FlashLinkCustomKeys.label(VK_NONE, (byte) (MOD_CTRL | MOD_ALT)));
        assert "Ctrl+Alt+Shift+Win".equals(FlashLinkCustomKeys.label(VK_NONE, (byte) 15));
        assert "Esc".equals(FlashLinkCustomKeys.label(VK_ESCAPE, (byte) 0));
        assert "Ctrl+C".equals(FlashLinkCustomKeys.label('C', MOD_CTRL));
        assert "Win+D".equals(FlashLinkCustomKeys.label('D', MOD_META));
        assert "Alt+Tab".equals(FlashLinkCustomKeys.label(VK_TAB, MOD_ALT));
        assert "Ctrl+Alt+Shift+Esc".equals(FlashLinkCustomKeys.label(VK_ESCAPE,
                (byte) (MOD_CTRL | MOD_ALT | MOD_SHIFT)));
        assert "Ctrl+Alt+Shift+Win+Esc".equals(FlashLinkCustomKeys.label(VK_ESCAPE,
                (byte) (MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_META)));
        // Bits outside the four modifiers must not leak into a label.
        assert "Esc".equals(FlashLinkCustomKeys.label(VK_ESCAPE, (byte) 0x70));
    }

    private static void sending() {
        Sink single = new Sink();
        new FlashLinkCustomKeys.Presses(single).tap(VK_ESCAPE, (byte) 0);
        assert single.events.equals(java.util.Arrays.asList("0x1B down m=0", "0x1B up m=0"));

        Sink combo = new Sink();
        new FlashLinkCustomKeys.Presses(combo).tap('C', MOD_CTRL);
        assert combo.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0x43 down m=2", "0x43 up m=2", "0xA2 up m=0"));

        Sink all = new Sink();
        new FlashLinkCustomKeys.Presses(all).tap(VK_ESCAPE, (byte) (MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_META));
        assert all.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0xA4 down m=6", "0xA0 down m=7", "0x5B down m=15",
                "0x1B down m=15", "0x1B up m=15",
                "0x5B up m=7", "0xA0 up m=6", "0xA4 up m=2", "0xA2 up m=0"));

        Sink ignored = new Sink();
        new FlashLinkCustomKeys.Presses(ignored).tap(VK_NONE, (byte) 0);
        new FlashLinkCustomKeys.Presses(ignored).tap(0x07, MOD_ALT);
        assert ignored.events.isEmpty();
    }

    private static void holdAndRelease() {
        Sink sink = new Sink();
        FlashLinkCustomKeys.Presses keys = new FlashLinkCustomKeys.Presses(sink);
        FlashLinkCustomKeys.Presses.Press alt = keys.press(VK_NONE, MOD_ALT);
        assert sink.events.equals(java.util.Arrays.asList("0xA4 down m=4"));
        alt.release();
        alt.release(); // Touch cancellation followed by detach.
        assert sink.events.equals(java.util.Arrays.asList("0xA4 down m=4", "0xA4 up m=0"));

        sink.events.clear();
        FlashLinkCustomKeys.Presses.Press chord = keys.press(VK_NONE, (byte) (MOD_CTRL | MOD_ALT));
        assert sink.events.equals(java.util.Arrays.asList("0xA2 down m=2", "0xA4 down m=6"));
        chord.release();
        assert sink.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0xA4 down m=6", "0xA4 up m=2", "0xA2 up m=0"));

        sink.events.clear();
        FlashLinkCustomKeys.Presses.Press ctrl = keys.press(VK_NONE, MOD_CTRL);
        FlashLinkCustomKeys.Presses.Press sprint = keys.press('W', MOD_CTRL);
        ctrl.release();
        assert sink.events.equals(java.util.Arrays.asList("0xA2 down m=2", "0x57 down m=2"));
        keys.key('W', true); // Wheel takes over while the shortcut is held.
        keys.tap('W', MOD_SHIFT); // Tapping an already held key must not inject Shift.
        sprint.release();
        keys.key('W', false);
        assert sink.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0x57 down m=2", "0xA2 up m=0", "0x57 up m=0"));

        sink.events.clear();
        keys.key(0xA3, true); // Right Ctrl on the virtual keyboard.
        FlashLinkCustomKeys.Presses.Press copy = keys.press('C', MOD_CTRL);
        keys.key(0xA3, false);
        keys.tap(VK_SPACE, (byte) 0);
        copy.release();
        assert sink.events.equals(java.util.Arrays.asList(
                "0xA3 down m=2", "0x43 down m=2", "0x20 down m=2", "0x20 up m=2",
                "0x43 up m=2", "0xA3 up m=0"));
    }

    /** Check every selectable or recordable key, including the 15 modifier-only chords. */
    private static void allCombinations() {
        List<Integer> down = new ArrayList<>();
        List<Integer> up = new ArrayList<>();
        FlashLinkCustomKeys.Presses keys = new FlashLinkCustomKeys.Presses((vk, pressed, mask) -> {
            assert vk != VK_NONE;
            (pressed ? down : up).add(vk);
        });
        for (int vk = 0; vk <= 0xff; vk++) {
            if (vk != VK_NONE && !FlashLinkCustomKeys.supported(vk)) continue;
            for (byte mask = 0; mask <= 15; mask++) {
                if (vk == VK_NONE && mask == 0) continue;
                assert FlashLinkCustomKeys.supported(vk, mask);
                FlashLinkCustomKeys.Entry entry = new FlashLinkCustomKeys.Entry(1, vk, mask, true, 0f, 1f);
                String encoded = FlashLinkCustomKeys.encode(java.util.Collections.singletonList(entry));
                assert FlashLinkCustomKeys.contains(FlashLinkCustomKeys.decode(encoded), vk, mask) : entry.label;
                down.clear();
                up.clear();
                FlashLinkCustomKeys.Presses.Press press = keys.press(vk, mask);
                assert up.isEmpty();
                assert down.size() == Integer.bitCount(mask) + (vk == VK_NONE ? 0 : 1) : entry.label;
                if (vk != VK_NONE) assert down.get(down.size() - 1) == vk;
                int actualMask = 0;
                for (int key : down) actualMask |= FlashLinkCustomKeys.modifierBit(key);
                assert actualMask == mask;
                press.release();
                java.util.Collections.reverse(down);
                assert down.equals(up) : entry.label;
            }
        }
    }

    private static void persistence() {
        List<FlashLinkCustomKeys.Entry> saved = new ArrayList<>();
        saved.add(new FlashLinkCustomKeys.Entry(1, 'C', MOD_CTRL, true, 0.25f, 0.5f));
        saved.add(new FlashLinkCustomKeys.Entry(4, VK_TAB, MOD_ALT, false, 0f, 1f));
        saved.add(new FlashLinkCustomKeys.Entry(7, VK_ESCAPE, (byte) 0, true, 1f, 0f));
        saved.add(new FlashLinkCustomKeys.Entry(8, VK_NONE, MOD_ALT, true, 0.5f, 0.5f));
        saved.add(new FlashLinkCustomKeys.Entry(9, VK_NONE, (byte) (MOD_CTRL | MOD_ALT), false, 0.5f, 0.5f));
        String encoded = FlashLinkCustomKeys.encode(saved);
        List<FlashLinkCustomKeys.Entry> loaded = FlashLinkCustomKeys.decode(encoded);
        assert loaded.size() == 5;
        assert loaded.get(3).pinned && "Alt".equals(loaded.get(3).label);
        assert "Ctrl+Alt".equals(loaded.get(4).label);
        assert FlashLinkCustomKeys.contains(loaded, VK_NONE, (byte) (MOD_CTRL | MOD_ALT));
        assert !FlashLinkCustomKeys.contains(loaded, VK_NONE, MOD_CTRL);
        assert FlashLinkCustomKeys.decode("1,0,0,1,0.5,0.5").isEmpty();
        assert loaded.get(0).id == 1 && loaded.get(0).vk == 'C' && loaded.get(0).modifiers == MOD_CTRL;
        assert loaded.get(0).pinned && Math.abs(loaded.get(0).x - 0.25f) < 0.0001f
                && Math.abs(loaded.get(0).y - 0.5f) < 0.0001f;
        assert "Ctrl+C".equals(loaded.get(0).label);
        assert !loaded.get(1).pinned && loaded.get(1).x == 0f && loaded.get(1).y == 1f;
        assert loaded.get(2).pinned && loaded.get(2).x == 1f && loaded.get(2).y == 0f;
        assert FlashLinkCustomKeys.encode(loaded).equals(encoded);

        assert FlashLinkCustomKeys.decode(null).isEmpty();
        assert FlashLinkCustomKeys.decode("").isEmpty();
        assert FlashLinkCustomKeys.decode(";;;").isEmpty();
        assert FlashLinkCustomKeys.decode("garbage").isEmpty();
        assert FlashLinkCustomKeys.decode("1,67,2").isEmpty();
        // Unsupported main keys, non-positive ids and duplicate ids are dropped.
        assert FlashLinkCustomKeys.decode("1,162,0,0,0,0").isEmpty();
        assert FlashLinkCustomKeys.decode("0,67,0,0,0,0").isEmpty();
        assert FlashLinkCustomKeys.decode("2,67,0,0,0,0;2,68,0,0,0,0").size() == 1;
        // Out-of-range positions and stray modifier bits are normalised.
        List<FlashLinkCustomKeys.Entry> wild = FlashLinkCustomKeys.decode("3,67,255,0,5,-3");
        assert wild.size() == 1 && wild.get(0).x == 1f && wild.get(0).y == 0f
                && wild.get(0).modifiers == (byte) (MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_META);
        // A damaged record keeps its neighbours.
        assert FlashLinkCustomKeys.decode("1,67,0,0,0,0;broken;2,68,0,0,0,0").size() == 2;

        StringBuilder overflow = new StringBuilder();
        for (int i = 1; i <= FlashLinkCustomKeys.MAX_ENTRIES + 6; i++) {
            if (overflow.length() > 0) overflow.append(';');
            overflow.append(i).append(',').append('A' + (i % 26)).append(",0,1,0.5,0.5");
        }
        List<FlashLinkCustomKeys.Entry> capped = FlashLinkCustomKeys.decode(overflow.toString());
        assert capped.size() == FlashLinkCustomKeys.MAX_ENTRIES;
        assert FlashLinkCustomKeys.pinnedCount(capped) == FlashLinkCustomKeys.MAX_PINNED;
        assert !FlashLinkCustomKeys.canPin(capped);
        assert capped.get(FlashLinkCustomKeys.MAX_PINNED).pinned == false;
    }

    private static void bookkeeping() {
        List<FlashLinkCustomKeys.Entry> entries = new ArrayList<>();
        assert FlashLinkCustomKeys.nextId(entries) == 1;
        assert FlashLinkCustomKeys.canPin(entries);
        entries.add(new FlashLinkCustomKeys.Entry(3, 'C', MOD_CTRL, true, 0f, 0f));
        entries.add(new FlashLinkCustomKeys.Entry(9, 'V', MOD_CTRL, false, 0f, 0f));
        assert FlashLinkCustomKeys.nextId(entries) == 10;
        assert FlashLinkCustomKeys.pinnedCount(entries) == 1;
        assert FlashLinkCustomKeys.contains(entries, 'C', MOD_CTRL);
        assert !FlashLinkCustomKeys.contains(entries, 'C', (byte) 0);
        assert FlashLinkCustomKeys.find(entries, 9) != null;
        assert FlashLinkCustomKeys.find(entries, 5) == null;

        float[] first = FlashLinkCustomKeys.defaultPosition(0);
        assert first[0] >= 0f && first[0] <= 1f && first[1] >= 0f && first[1] <= 1f;
        float[] second = FlashLinkCustomKeys.defaultPosition(1);
        assert second[1] > first[1] && second[0] == first[0];
        float[] wrapped = FlashLinkCustomKeys.defaultPosition(6);
        assert wrapped[0] > first[0];
        float[] negative = FlashLinkCustomKeys.defaultPosition(-4);
        assert negative[0] == first[0] && negative[1] == first[1];
        for (int i = 0; i < FlashLinkCustomKeys.MAX_PINNED; i++) {
            float[] spot = FlashLinkCustomKeys.defaultPosition(i);
            assert spot[0] >= 0f && spot[0] <= 1f && spot[1] >= 0f && spot[1] <= 1f;
        }
    }

    private static void placement() {
        List<FlashLinkCustomKeys.Entry> batch = new ArrayList<>();
        float[] first = FlashLinkCustomKeys.defaultPosition(0);
        for (int i = 0; i < FlashLinkCustomKeys.MAX_PINNED; i++) {
            batch.add(new FlashLinkCustomKeys.Entry(i + 1, 'A' + i, (byte) 0, false,
                    first[0], first[1]));
        }
        for (int i = 0; i < batch.size(); i++) {
            FlashLinkCustomKeys.Entry entry = batch.get(i);
            FlashLinkCustomKeys.placeForPin(batch, entry);
            entry.pinned = true;
            float[] expected = FlashLinkCustomKeys.defaultPosition(i);
            assert entry.x == expected[0] && entry.y == expected[1];
        }
        // Unpinning and repinning a manually placed shortcut keeps its position.
        FlashLinkCustomKeys.Entry moved = batch.get(2);
        moved.pinned = false;
        moved.x = 0.31f;
        moved.y = 0.72f;
        FlashLinkCustomKeys.placeForPin(batch, moved);
        assert moved.x == 0.31f && moved.y == 0.72f;

        // A slight drag should not make the previous slot available to another button.
        batch.get(0).x += 0.005f;
        moved.x = first[0];
        moved.y = first[1];
        FlashLinkCustomKeys.placeForPin(batch, moved);
        assert moved.y == FlashLinkCustomKeys.defaultPosition(2)[1];

        // Repair a duplicate after loading without displacing a later entry from its saved spot.
        List<FlashLinkCustomKeys.Entry> restored = FlashLinkCustomKeys.decode(
                "1,65,0,1,0.03,0.08;2,66,0,1,0.03,0.08;3,67,0,1,0.03,0.25");
        assert restored.get(0).y == 0.08f && restored.get(2).y == 0.25f;
        float[] third = FlashLinkCustomKeys.defaultPosition(2);
        assert restored.get(1).x == third[0] && restored.get(1).y == third[1];
        String saved = FlashLinkCustomKeys.encode(restored);
        assert saved.equals(FlashLinkCustomKeys.encode(FlashLinkCustomKeys.decode(saved)));
    }

    private static void recording() {
        FlashLinkCustomKeys.Recorder recorder = new FlashLinkCustomKeys.Recorder();
        assert !recorder.captured();
        assert !recorder.keyDown(1L, VK_LCONTROL, 0);
        assert !recorder.captured();
        assert recorder.keyDown(2L, 'C', 0);
        assert recorder.captured() && recorder.vk() == 'C' && recorder.modifiers() == MOD_CTRL;
        // The first main key wins until the recorder is reset.
        assert !recorder.keyUp(1L, false);
        assert !recorder.keyDown(3L, 'V', MOD_CTRL) && recorder.vk() == 'C';
        recorder.reset();
        assert !recorder.captured() && recorder.vk() == VK_NONE && recorder.modifiers() == 0;

        // A modifier by itself is complete on release, not on press.
        assert !recorder.keyDown(1L, VK_LMENU, 0);
        assert recorder.keyUp(1L, false);
        assert recorder.captured() && recorder.vk() == VK_NONE && recorder.modifiers() == MOD_ALT;
        assert !recorder.keyDown(2L, VK_ESCAPE, 0);
        recorder.reset();

        // Either release order captures the complete chord once.
        for (long first : new long[]{1L, 2L}) {
            assert !recorder.keyDown(1L, VK_LCONTROL, 0);
            assert !recorder.keyDown(2L, VK_LMENU, 0);
            assert recorder.keyUp(first, false);
            assert recorder.vk() == VK_NONE && recorder.modifiers() == (MOD_CTRL | MOD_ALT);
            assert !recorder.keyUp(3L - first, false);
            recorder.reset();
        }
        assert !recorder.keyDown(1L, VK_LCONTROL, 0);
        assert !recorder.keyDown(2L, VK_LMENU, 0);
        assert recorder.keyDown(3L, 'X', MOD_SHIFT);
        assert recorder.vk() == 'X' && recorder.modifiers() == (MOD_CTRL | MOD_ALT | MOD_SHIFT);
        recorder.reset();

        // A cancelled modifier must not complete or leak into the next chord.
        assert !recorder.keyDown(1L, VK_LSHIFT, 0);
        assert !recorder.keyUp(1L, true);
        assert recorder.keyDown(2L, VK_ESCAPE, 0);
        assert recorder.modifiers() == 0;
        recorder.reset();

        assert !recorder.keyDown(1L, VK_NONE, 0);
        assert !recorder.keyDown(2L, 0x07, 0);
        assert !recorder.captured();
        // Right-hand modifiers map to the same bits.
        assert !recorder.keyDown(3L, 0xA3, 0);
        assert recorder.keyDown(4L, VK_TAB, 0);
        assert recorder.modifiers() == MOD_CTRL;
    }

    private static void recordingAcrossFocusChanges() {
        FlashLinkCustomKeys.Recorder recorder = new FlashLinkCustomKeys.Recorder();
        long ctrl = 1L << 32 | VK_LCONTROL;
        long c = 1L << 32 | 'C';
        long secondKeyboardC = 2L << 32 | 'C';
        // Ctrl was sent to the stream before recording began. Its repeat and UP belong there.
        assert !recorder.consumeDown(ctrl, false, false);
        assert !recorder.consumeDown(ctrl, true, true);
        assert !recorder.consumeUp(ctrl);
        assert recorder.consumeDown(c, true, false);
        recorder.reset();
        // The editor closed on the main key's DOWN. Swallow its repeat and eventual UP.
        assert recorder.consumeDown(c, false, true);
        assert !recorder.consumeUp(secondKeyboardC);
        assert recorder.consumeUp(c);
        assert !recorder.consumeDown(c, false, false);
        // Android can drop an UP on focus loss. The next fresh press must work normally.
        assert recorder.consumeDown(c, true, false);
        assert !recorder.consumeDown(c, false, false);
        assert !recorder.consumeUp(c);

        // An old recording's late UP must not complete a new one on another keyboard.
        long otherCtrl = 2L << 32 | VK_LCONTROL;
        assert recorder.consumeDown(ctrl, true, false);
        assert !recorder.keyDown(ctrl, VK_LCONTROL, 0);
        recorder.reset();
        assert recorder.consumeDown(otherCtrl, true, false);
        assert !recorder.keyDown(otherCtrl, VK_LCONTROL, 0);
        assert recorder.consumeUp(ctrl) && !recorder.keyUp(ctrl, false);
        assert recorder.consumeUp(otherCtrl) && recorder.keyUp(otherCtrl, false);
        assert recorder.vk() == VK_NONE && recorder.modifiers() == MOD_CTRL;
    }

    private static void categoriesAndPresets() {
        List<FlashLinkCustomKeys.Choice> catalog = FlashLinkCustomKeys.catalog();
        Set<Integer> catalogVks = new HashSet<>();
        for (FlashLinkCustomKeys.Choice choice : catalog) {
            catalogVks.add(choice.vk);
        }

        // Non-COMMON categories partition the full catalog with zero duplicates or omissions.
        Set<Integer> partitioned = new HashSet<>();
        for (FlashLinkCustomKeys.Category category : FlashLinkCustomKeys.Category.values()) {
            assert category.label != null && !category.label.isEmpty();
            List<FlashLinkCustomKeys.Choice> list = FlashLinkCustomKeys.choices(category);
            assert !list.isEmpty() : "empty category " + category;
            Set<Integer> seenInTab = new HashSet<>();
            for (FlashLinkCustomKeys.Choice choice : list) {
                assert seenInTab.add(choice.vk) : "duplicate in " + category + ": " + choice.vk;
                assert catalogVks.contains(choice.vk) : "key outside catalog: " + choice.vk;
                assert FlashLinkCustomKeys.inCategory(category, choice.vk);
                if (category != FlashLinkCustomKeys.Category.COMMON) {
                    assert partitioned.add(choice.vk) : "overlapping category key: " + choice.vk;
                    assert FlashLinkCustomKeys.categoryOf(choice.vk) == category;
                }
            }
        }
        assert partitioned.equals(catalogVks) : "category partition mismatch";
        assert FlashLinkCustomKeys.categoryOf(0x60) == null;
        assert FlashLinkCustomKeys.categoryOf(VK_NONE) == null;

        // QWERTY rows cover all 26 letters in 10 / 9 / 7 layout.
        List<List<FlashLinkCustomKeys.Choice>> qwerty = FlashLinkCustomKeys.qwertyLetterRows();
        assert qwerty.size() == 3;
        assert qwerty.get(0).size() == 10 && qwerty.get(1).size() == 9 && qwerty.get(2).size() == 7;
        Set<Integer> letters = new HashSet<>();
        for (List<FlashLinkCustomKeys.Choice> row : qwerty) {
            for (FlashLinkCustomKeys.Choice choice : row) {
                assert letters.add(choice.vk);
                assert FlashLinkCustomKeys.categoryOf(choice.vk) == FlashLinkCustomKeys.Category.LETTERS;
            }
        }
        assert letters.size() == 26;

        // Quick combo presets are distinct, valid, and well-labeled.
        List<FlashLinkCustomKeys.Preset> presets = FlashLinkCustomKeys.presets();
        assert presets.size() >= 6;
        Set<String> presetLabels = new HashSet<>();
        for (FlashLinkCustomKeys.Preset preset : presets) {
            assert FlashLinkCustomKeys.supported(preset.vk);
            assert preset.modifiers != 0;
            assert preset.label.equals(FlashLinkCustomKeys.label(preset.vk, preset.modifiers));
            assert presetLabels.add(preset.label) : "duplicate preset " + preset.label;
        }

        // Responsive column counts stay positive and grow with wider viewports.
        for (int width : new int[]{240, 320, 380, 440, 540}) {
            assert FlashLinkCustomKeys.presetColumns(width) >= 2;
            for (FlashLinkCustomKeys.Category category : FlashLinkCustomKeys.Category.values()) {
                assert FlashLinkCustomKeys.columnsFor(category, width) >= 3;
            }
        }
        assert FlashLinkCustomKeys.columnsFor(FlashLinkCustomKeys.Category.DIGITS, 440) == 10;
        assert FlashLinkCustomKeys.columnsFor(FlashLinkCustomKeys.Category.DIGITS, 320) == 5;
        assert FlashLinkCustomKeys.presetColumns(440) == 4;
    }

    public static void main(String[] args) {
        catalog();
        categoriesAndPresets();
        labels();
        sending();
        holdAndRelease();
        allCombinations();
        persistence();
        bookkeeping();
        placement();
        recording();
        recordingAcrossFocusChanges();
        System.out.println("Android custom shortcut key checks passed");
    }
}
