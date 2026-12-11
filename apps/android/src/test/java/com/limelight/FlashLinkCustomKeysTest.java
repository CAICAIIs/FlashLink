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
        assert recorder.keyDown(FlashLinkVirtualKeyboardLayout.VK_END, MOD_CTRL);
        assert "Ctrl+End".equals(FlashLinkCustomKeys.label(recorder.vk(), recorder.modifiers()));
        recorder.reset();
        assert recorder.keyDown(FlashLinkVirtualKeyboardLayout.VK_INSERT, MOD_SHIFT);
        assert "Shift+Ins".equals(FlashLinkCustomKeys.label(recorder.vk(), recorder.modifiers()));
    }

    private static boolean has(List<FlashLinkCustomKeys.Choice> choices, int vk) {
        for (FlashLinkCustomKeys.Choice choice : choices) {
            if (choice.vk == vk) return true;
        }
        return false;
    }

    private static void labels() {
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
        FlashLinkCustomKeys.send(VK_ESCAPE, (byte) 0, single);
        assert single.events.equals(java.util.Arrays.asList("0x1B down m=0", "0x1B up m=0"));

        Sink combo = new Sink();
        FlashLinkCustomKeys.send('C', MOD_CTRL, combo);
        assert combo.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0x43 down m=2", "0x43 up m=2", "0xA2 up m=0"));

        Sink all = new Sink();
        FlashLinkCustomKeys.send(VK_ESCAPE, (byte) (MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_META), all);
        assert all.events.equals(java.util.Arrays.asList(
                "0xA2 down m=2", "0xA4 down m=6", "0xA0 down m=7", "0x5B down m=15",
                "0x1B down m=15", "0x1B up m=15",
                "0x5B up m=7", "0xA0 up m=6", "0xA4 up m=2", "0xA2 up m=0"));

        Sink ignored = new Sink();
        FlashLinkCustomKeys.send(VK_NONE, MOD_CTRL, ignored);
        FlashLinkCustomKeys.send('A', (byte) 0, null);
        assert ignored.events.isEmpty();
    }

    private static void persistence() {
        List<FlashLinkCustomKeys.Entry> saved = new ArrayList<>();
        saved.add(new FlashLinkCustomKeys.Entry(1, 'C', MOD_CTRL, true, 0.25f, 0.5f));
        saved.add(new FlashLinkCustomKeys.Entry(4, VK_TAB, MOD_ALT, false, 0f, 1f));
        saved.add(new FlashLinkCustomKeys.Entry(7, VK_ESCAPE, (byte) 0, true, 1f, 0f));
        String encoded = FlashLinkCustomKeys.encode(saved);
        List<FlashLinkCustomKeys.Entry> loaded = FlashLinkCustomKeys.decode(encoded);
        assert loaded.size() == 3;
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
        assert !recorder.keyDown(VK_LCONTROL, 0);
        assert !recorder.captured();
        assert recorder.keyDown('C', 0);
        assert recorder.captured() && recorder.vk() == 'C' && recorder.modifiers() == MOD_CTRL;
        // The first main key wins until the recorder is reset.
        assert !recorder.keyDown('V', MOD_CTRL) && recorder.vk() == 'C';
        recorder.reset();
        assert !recorder.captured() && recorder.vk() == VK_NONE && recorder.modifiers() == 0;

        // Releasing a modifier before the main key must not leak into the shortcut.
        assert !recorder.keyDown(VK_LSHIFT, 0);
        recorder.keyUp(VK_LSHIFT);
        assert recorder.keyDown(VK_ESCAPE, 0);
        assert recorder.modifiers() == 0;
        recorder.reset();

        // Held modifiers and the event's own flags are combined.
        assert !recorder.keyDown(VK_LMENU, 0);
        assert recorder.keyDown('V', MOD_CTRL);
        assert recorder.modifiers() == (byte) (MOD_ALT | MOD_CTRL);
        recorder.reset();

        // A modifier-only press captures nothing, and unsupported keys are ignored.
        assert !recorder.keyDown(VK_LWIN, 0);
        recorder.keyUp(VK_LWIN);
        assert !recorder.keyDown(VK_NONE, 0);
        assert !recorder.keyDown(0x07, 0);
        assert !recorder.captured();
        // Right-hand modifiers map to the same bits.
        assert !recorder.keyDown(0xA3, 0);
        assert recorder.keyDown(VK_TAB, 0);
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
        persistence();
        bookkeeping();
        placement();
        recording();
        recordingAcrossFocusChanges();
        System.out.println("Android custom shortcut key checks passed");
    }
}
