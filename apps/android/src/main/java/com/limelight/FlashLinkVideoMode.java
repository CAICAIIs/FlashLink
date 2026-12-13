// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.function.Predicate;

/** Shared by first launch, playback preferences, and the in-session resolution picker. */
public final class FlashLinkVideoMode {
    // Older saved presets are non-native to Moonlight's cutout and rotation policy.
    // Do not enumerate these in the picker.
    private static final List<String> EXTRA = Arrays.asList(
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

    // 1.2.0 always wrote a 16:9 default. Later builds chose the largest matching
    // preset up to 2560 × 1600. Neither recorded whether the user changed that default.
    boolean wasDefault(FlashLinkVideoMode legacy) {
        String previous = width >= 2560 && height >= 1440 ? "2560x1440"
                : width >= 1920 && height >= 1080 ? "1920x1080" : "1280x720";
        if (previous.equals(legacy.value())) return true;
        // Freeze the six original Moonlight resolution_values for this migration. Both
        // these and EXTRA competed for the largest matching preset in that version.
        List<String> presets = new ArrayList<>(Arrays.asList(
                "640x360", "854x480", "1280x720", "1920x1080", "2560x1440", "3840x2160"));
        presets.addAll(EXTRA);
        int bestPixels = 0;
        for (String entry : presets) {
            FlashLinkVideoMode mode = parse(entry);
            int pixels = mode.width * mode.height;
            if (mode.width <= width && mode.height <= height && pixels <= 2560 * 1600
                    && pixels > bestPixels && sameAspect(mode)) {
                previous = entry;
                bestPixels = pixels;
            }
        }
        return previous.equals(legacy.value());
    }

    // Match Moonlight's decoder selection before there is an active decoder to consult.
    static boolean codecAllowed(String mime, String format) {
        return "video/avc".equals(mime) || ("video/hevc".equals(mime) && !"neverh265".equals(format))
                || ("video/av01".equals(mime) && "forceav1".equals(format));
    }

    enum Tier {
        // Enum names are persisted. Keep existing keys when changing the display order.
        AUTO(null),
        P720(new FlashLinkVideoMode(1280, 720)),
        P1080(new FlashLinkVideoMode(1920, 1080)),
        P1440(new FlashLinkVideoMode(2560, 1440)),
        P2160(new FlashLinkVideoMode(3840, 2160));

        final FlashLinkVideoMode fixed;

        Tier(FlashLinkVideoMode fixed) { this.fixed = fixed; }

        static Tier saved(String key) {
            for (Tier tier : values()) if (tier.name().equals(key)) return tier;
            return null;
        }
    }

    static final class Choice {
        final Tier tier;
        final FlashLinkVideoMode size;
        final boolean matchVirtual;

        Choice(Tier tier, FlashLinkVideoMode size, boolean matchVirtual) {
            this.tier = tier;
            this.size = size;
            this.matchVirtual = matchVirtual;
        }

        String label() {
            return tier == Tier.AUTO ? "自动 · " + size.pixels() : size.pixels();
        }

        boolean selectedBy(Choice current) {
            if (current.tier == null) return tier != Tier.AUTO && size.sameSize(current.size);
            return tier == current.tier && matchVirtual == current.matchVirtual;
        }

        String pickerLabel() { return label() + (matchVirtual ? "（同步虚拟屏）" : ""); }
    }

    String value() { return width + "x" + height; }

    String pixels() { return width + "×" + height; }

    private boolean sameSize(FlashLinkVideoMode other) {
        return width == other.width && height == other.height;
    }

    boolean liveSize() {
        return width > 0 && height > 0 && width <= 4096 && height <= 4096
                && FlashLinkResolution.valid(FlashLinkResolution.pack(width, height));
    }

    boolean sameAspect(FlashLinkVideoMode other) {
        // 1366×768 and 854×480 are effectively 16:9.
        long a = (long) width * other.height;
        long b = (long) height * other.width;
        return Math.abs(a - b) * 100 <= Math.max(a, b);
    }

    // Contain the desktop in the controller's landscape display, without upscaling either.
    // Preserve portrait desktop orientation. Encoders require even dimensions.
    private FlashLinkVideoMode fit(FlashLinkVideoMode panel, int shortEdge, int longEdge) {
        int maxWidth = Math.min(panel.width, width >= height ? longEdge : shortEdge) & ~1;
        int maxHeight = Math.min(panel.height, height > width ? longEdge : shortEdge) & ~1;
        double scale = Math.min(1, Math.min((double) maxWidth / width, (double) maxHeight / height));
        return new FlashLinkVideoMode(Math.min(width & ~1, (int) Math.round(width * scale / 2) * 2),
                Math.min(height & ~1, (int) Math.round(height * scale / 2) * 2));
    }

    private static final int[][] LIMITS = {{3840, 2160}, {3200, 1800}, {2560, 1600}, {2560, 1440},
            {1920, 1080}, {1600, 900}, {1280, 720}, {854, 480}, {640, 360}};

    // Only Auto follows the display and the current decoder. A fixed tier is a request
    // for the same pixel dimensions on every display, including after reconnecting.
    FlashLinkVideoMode resolve(Tier tier, Desktop desktop, Predicate<FlashLinkVideoMode> supported) {
        if (tier != Tier.AUTO) return tier.fixed;
        FlashLinkVideoMode source = desktop == null ? this : desktop.mode;
        int last = 0;
        for (int[] limit : LIMITS) {
            FlashLinkVideoMode size = source.fit(this, limit[1], limit[0]);
            int packed = FlashLinkResolution.pack(size.width, size.height);
            if (packed == last) continue;
            last = packed;
            if (size.liveSize() && supported.test(size)) return size;
        }
        return null;
    }

    // When no ranges are advertised, keep Auto selectable at Moonlight's baseline.
    // A background live fit calls resolve() directly and skips any unsupported request.
    private FlashLinkVideoMode requestedSize(Tier tier, Desktop desktop, Predicate<FlashLinkVideoMode> supported) {
        FlashLinkVideoMode target = resolve(tier, desktop, supported);
        return target == null ? Tier.P720.fixed : target;
    }

    List<Choice> choices(Desktop desktop, Predicate<FlashLinkVideoMode> supported) {
        return choices(desktop, supported, null);
    }

    List<Choice> choices(Desktop desktop, Predicate<FlashLinkVideoMode> supported, FlashLinkVideoMode confirmedAuto) {
        List<Choice> choices = new ArrayList<>();
        FlashLinkVideoMode match = desktop == null ? null : desktop.virtualMatch(this, supported);
        for (Tier tier : Tier.values()) {
            // The picker explicitly marks a virtual sync. Background resolution and fixed
            // choices never request a desktop change. Equal pixel values are distinct policies.
            boolean sync = tier == Tier.AUTO && match != null;
            FlashLinkVideoMode size = tier == Tier.AUTO && confirmedAuto != null
                    ? confirmedAuto : requestedSize(tier, desktop, supported);
            choices.add(new Choice(tier, sync ? match : size, sync));
        }
        return choices;
    }

    Choice startup(String tierKey, String saved, Predicate<FlashLinkVideoMode> supported) {
        Tier tier = Tier.saved(tierKey);
        if (tier == null) {
            FlashLinkVideoMode legacy = legacySize(saved, supported);
            if (legacy != null && (tierKey != null || !wasDefault(legacy))) return new Choice(null, legacy, false);
            tier = Tier.AUTO;
        }
        return new Choice(tier, requestedSize(tier, null, supported), false);
    }

    // Before tiers existed the saved size could be a deliberate custom setting. Preserve
    // playable values until the user picks a tier. Never feed malformed dimensions to Moonlight.
    static FlashLinkVideoMode legacySize(String saved, Predicate<FlashLinkVideoMode> supported) {
        if (saved == null || !saved.matches("[1-9][0-9]{1,3}x[1-9][0-9]{1,3}")) return null;
        FlashLinkVideoMode mode = parse(saved);
        return mode.liveSize() && supported.test(mode) ? mode : null;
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

        // DESKTOP/1 PRIMARY always describes the Windows primary, even when Sunshine is
        // capturing another monitor. DISPLAYS/1 has neither primary flags nor per-screen
        // dimensions, so a list position or friendly name cannot identify the primary.
        Desktop forCapture(FlashLinkDisplayControl.Reply displays) {
            if (virtual) return this;
            return displays != null && displays.status == FlashLinkDisplayControl.Status.OK
                    && displays.names.size() == 1 && displays.names.containsKey(displays.current) ? this : null;
        }

        // A change is only useful if Windows currently letterboxes the controller. Ignore
        // missing driver lists and never guess a custom VDD mode on an older host.
        FlashLinkVideoMode virtualMatch(FlashLinkVideoMode panel, Predicate<FlashLinkVideoMode> supported) {
            if (!virtual || panel.sameAspect(mode)) return null;
            FlashLinkVideoMode best = null;
            for (String size : virtualSizes) {
                FlashLinkVideoMode candidate = FlashLinkVideoMode.parse(size);
                if (candidate.width > Math.min(panel.width, 3840) || candidate.height > Math.min(panel.height, 2160)
                        || !panel.sameAspect(candidate) || !supported.test(candidate)) continue;
                if (best == null || candidate.width * candidate.height > best.width * best.height) best = candidate;
            }
            return best;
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
