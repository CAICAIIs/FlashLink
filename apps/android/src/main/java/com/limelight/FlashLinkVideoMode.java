// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.Predicate;

/** Shared by first launch, playback preferences, and the in-session resolution picker. */
public final class FlashLinkVideoMode {
    // Moonlight supplies the original 16:9 choices in resolution_values.
    static final List<String> EXTRA = Arrays.asList(
            "1600x900",
            "1280x800", "1600x1000", "1920x1200", "2560x1600",
            "1440x960", "1920x1280", "2160x1440", "3000x2000",
            "2560x1080", "3440x1440",
            "1024x768", "1600x1200", "2048x1536",
            "1560x720", "2340x1080", "2532x1170", "3120x1440",
            "1600x720", "2400x1080", "3200x1440");

    final int width, height;

    FlashLinkVideoMode(int width, int height) {
        this.width = width;
        this.height = height;
    }

    static FlashLinkVideoMode landscape(int width, int height) {
        return new FlashLinkVideoMode(Math.max(width, height), Math.min(width, height));
    }

    static FlashLinkVideoMode parse(String value) {
        String[] size = value.split("x");
        return new FlashLinkVideoMode(Integer.parseInt(size[0]), Integer.parseInt(size[1]));
    }

    public static boolean isExtraPreset(int width, int height) {
        return EXTRA.contains(width + "x" + height);
    }

    static List<String> presets(String[] base) {
        List<String> modes = new ArrayList<>(Arrays.asList(base));
        modes.addAll(EXTRA);
        return modes;
    }

    // Use the Android panel only to seed a new installation. The PC is unknown until paired.
    String initialResolution(String[] base) {
        int bestPixels = 0;
        String best = null;
        for (String entry : presets(base)) {
            FlashLinkVideoMode mode = parse(entry);
            int pixels = mode.width * mode.height;
            if (mode.width <= width && mode.height <= height && pixels <= 2560 * 1600
                    && pixels > bestPixels && sameAspect(mode)) {
                best = entry;
                bestPixels = pixels;
            }
        }
        if (best != null) return best;
        if (width >= 2560 && height >= 1440) return "2560x1440";
        if (width >= 1920 && height >= 1080) return "1920x1080";
        return "1280x720";
    }

    String value() { return width + "x" + height; }

    String pixels() { return width + " × " + height; }

    boolean liveSize() {
        return FlashLinkResolution.valid(FlashLinkResolution.pack(width, height));
    }

    boolean sameAspect(FlashLinkVideoMode other) {
        // 1366×768 and 854×480 are effectively 16:9.
        long a = (long) width * other.height;
        long b = (long) height * other.width;
        return Math.abs(a - b) * 100 <= Math.max(a, b);
    }

    // A screen shortcut targets its actual size. An aspect correction targets the current load.
    String nearestSize(List<String> sizes, FlashLinkVideoMode target, Predicate<FlashLinkVideoMode> supported) {
        long distance = Long.MAX_VALUE;
        String best = null;
        for (String size : sizes) {
            FlashLinkVideoMode mode = parse(size);
            if (mode.width > width || mode.height > height || !sameAspect(mode) || !mode.liveSize()) continue;
            long delta = Math.abs((long) target.width * target.height - (long) mode.width * mode.height);
            if (delta < distance && supported.test(mode)) {
                best = size;
                distance = delta;
            }
        }
        return best;
    }

    private String group() {
        if (sameAspect(new FlashLinkVideoMode(16, 9))) return "16:9";
        if (sameAspect(new FlashLinkVideoMode(16, 10))) return "16:10";
        if (sameAspect(new FlashLinkVideoMode(3, 2))) return "3:2";
        if (sameAspect(new FlashLinkVideoMode(4, 3))) return "4:3";
        if (sameAspect(new FlashLinkVideoMode(39, 18))) return "19.5:9";
        if (sameAspect(new FlashLinkVideoMode(20, 9))) return "20:9";
        if (sameAspect(new FlashLinkVideoMode(2560, 1080))) return "≈21:9";
        return "";
    }

    String aspect() {
        String group = group();
        return group.isEmpty() ? String.format(Locale.ROOT, "%.2f:1", (double) width / height) : group;
    }

    String label() { return pixels() + "  ·  " + aspect(); }

    // Keep discovery order separate from Moonlight's indices for native-size warnings.
    static Map<String, List<String>> groups(List<String> sizes, String selected, Desktop desktop) {
        Map<String, List<String>> groups = new LinkedHashMap<>();
        if (desktop != null) groups.put(desktop.mode.group(), new ArrayList<>());
        if (sizes.contains(selected)) groups.put(parse(selected).group(), new ArrayList<>());
        for (String size : sizes) {
            List<String> group = groups.computeIfAbsent(parse(size).group(), key -> new ArrayList<>());
            if (!group.contains(size)) group.add(size);
        }
        groups.values().removeIf(List::isEmpty);
        for (List<String> group : groups.values()) {
            group.sort(Comparator.comparingInt(size -> parse(size).width));
        }
        return groups;
    }

    static final class Desktop {
        final FlashLinkVideoMode mode;
        final boolean virtual;
        final List<String> virtualSizes = new ArrayList<>();

        private Desktop(FlashLinkVideoMode mode, boolean virtual) {
            this.mode = mode;
            this.virtual = virtual;
        }

        boolean matchesVirtual(int width, int height) {
            return virtual && mode.width == width && mode.height == height;
        }

        // Prefer modes the driver actually enumerated, including custom ones. The host validates
        // again when applying. A missing/truncated list must not prevent a manual stream choice.
        String localShortcut(FlashLinkVideoMode panel, List<String> sizes, Predicate<FlashLinkVideoMode> supported) {
            if (!virtualSizes.isEmpty()) {
                String match = panel.nearestSize(virtualSizes, panel, supported);
                if (match != null) return match;
            }
            return panel.nearestSize(sizes, panel, supported);
        }

        boolean canSuggestSync(String size) {
            return virtual && (virtualSizes.isEmpty() || virtualSizes.contains(size));
        }

        static Desktop parse(String reply) {
            String[] fields = reply.split(" ", -1);
            if (fields.length < 5 || !fields[0].equals("DESKTOP/1") || !fields[1].equals("OK")
                    || !fields[2].matches("[1-9][0-9]{0,4}") || !fields[3].matches("[1-9][0-9]{0,4}")
                    || !(fields[4].equals("VIRTUAL") || fields.length == 5 && fields[4].equals("PRIMARY"))) return null;
            int width = Integer.parseInt(fields[2]), height = Integer.parseInt(fields[3]);
            if (width > 0xffff || height > 0xffff) return null;
            Desktop desktop = new Desktop(new FlashLinkVideoMode(width, height), fields[4].equals("VIRTUAL"));
            for (int i = 5; i < fields.length; i++) {
                if (!fields[i].matches("[1-9][0-9]{1,3}x[1-9][0-9]{1,3}")
                        || !FlashLinkVideoMode.parse(fields[i]).liveSize()) return null;
                desktop.virtualSizes.add(fields[i]);
            }
            return desktop;
        }
    }
}
