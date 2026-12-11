// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.EnumMap;
import java.util.Map;

/**
 * Pure configuration, preset visibility, normalized safe-area layout, responsive sizing,
 * and persistence codec for FlashLink's virtual wheel and virtual gamepad overlay.
 */
final class FlashLinkGamepadLayout {
    static final float MIN_OPACITY = 0.20f;
    static final float MAX_OPACITY = 1.00f;
    static final float DEFAULT_OPACITY = 0.72f;

    static final float MIN_GLOBAL_SCALE = 0.65f;
    static final float MAX_GLOBAL_SCALE = 1.45f;
    static final float DEFAULT_GLOBAL_SCALE = 1.00f;

    static final float MIN_ELEMENT_SCALE = 0.65f;
    static final float MAX_ELEMENT_SCALE = 1.60f;
    static final float DEFAULT_ELEMENT_SCALE = 1.00f;

    static final float MIN_RESPONSIVE_SCALE = 0.78f;
    static final float MAX_RESPONSIVE_SCALE = 1.30f;

    private static final String FORMAT_VERSION = "v2";
    private static final String LEGACY_FORMAT_VERSION = "v1";

    enum Preset {
        OFF("关闭"),
        WHEEL_ONLY("仅轮盘"),
        COMPACT("精简手柄"),
        FULL("完整手柄");

        final String label;

        Preset(String label) {
            this.label = label;
        }

        boolean showsOverlay() {
            return this != OFF;
        }

        boolean isGamepadPreset() {
            return this == COMPACT || this == FULL;
        }

        static Preset parse(String name, Preset fallback) {
            if (name == null) return fallback;
            for (Preset preset : values()) {
                if (preset.name().equalsIgnoreCase(name.trim())) return preset;
            }
            return fallback;
        }
    }

    /**
     * Ergonomic Xbox / handheld-style default positions and base sizes (at 360dp reference height).
     *
     * Verified non-overlapping across 16:9 phones (640x360dp), 20:9 phones (800x360dp), and
     * tablets while keeping the center viewport wide open for gameplay and camera touch-dragging.
     */
    enum ElementId {
        WHEEL("虚拟轮盘", 0.04f, 0.72f, 132, 132),
        DPAD("十字方向键", 0.31f, 0.90f, 104, 104),
        RIGHT_STICK("右摇杆", 0.69f, 0.90f, 112, 112),
        FACE_BUTTONS("ABXY 按键", 0.96f, 0.68f, 132, 132),
        LT("LT 扳机", 0.03f, 0.05f, 64, 38),
        LB("LB 肩键", 0.17f, 0.05f, 64, 36),
        RT("RT 扳机", 0.97f, 0.05f, 64, 38),
        RB("RB 肩键", 0.83f, 0.05f, 64, 36),
        BACK("Back", 0.44f, 0.05f, 54, 28),
        START("Start", 0.56f, 0.05f, 54, 28),
        L3("L3", 0.03f, 0.27f, 46, 30),
        R3("R3", 0.97f, 0.27f, 46, 30);

        final String label;
        final float defaultX;
        final float defaultY;
        final int baseWidthDp;
        final int baseHeightDp;

        ElementId(String label, float defaultX, float defaultY, int baseWidthDp, int baseHeightDp) {
            this.label = label;
            this.defaultX = defaultX;
            this.defaultY = defaultY;
            this.baseWidthDp = baseWidthDp;
            this.baseHeightDp = baseHeightDp;
        }

        boolean defaultVisibleFor(Preset preset) {
            if (preset == null || preset == Preset.OFF) return false;
            if (preset == Preset.WHEEL_ONLY) return this == WHEEL;
            if (preset == Preset.COMPACT) {
                return this == WHEEL || this == FACE_BUTTONS
                        || this == LB || this == RB || this == LT || this == RT
                        || this == START || this == BACK;
            }
            return true;
        }

        static ElementId parse(String name) {
            if (name == null) return null;
            for (ElementId id : values()) {
                if (id.name().equalsIgnoreCase(name.trim())) return id;
            }
            return null;
        }
    }

    static final class ElementConfig {
        final ElementId id;
        float x;
        float y;
        float scale;
        boolean visible;

        ElementConfig(ElementId id, float x, float y, float scale, boolean visible) {
            this.id = id;
            this.x = clampFraction(x, id.defaultX);
            this.y = clampFraction(y, id.defaultY);
            this.scale = clampElementScale(scale);
            this.visible = visible;
        }

        ElementConfig copy() {
            return new ElementConfig(id, x, y, scale, visible);
        }
    }

    static final class Profile {
        Preset preset = Preset.OFF;
        FlashLinkVirtualWheelLogic.MappingMode wheelMode = FlashLinkVirtualWheelLogic.MappingMode.WASD;
        float opacity = DEFAULT_OPACITY;
        float globalScale = DEFAULT_GLOBAL_SCALE;
        boolean hapticEnabled = true;
        final EnumMap<ElementId, ElementConfig> elements = new EnumMap<>(ElementId.class);

        Profile() {
            resetElementsToPreset(preset);
        }

        ElementConfig element(ElementId id) {
            ElementConfig config = elements.get(id);
            if (config == null) {
                config = new ElementConfig(id, id.defaultX, id.defaultY,
                        DEFAULT_ELEMENT_SCALE, id.defaultVisibleFor(preset));
                elements.put(id, config);
            }
            return config;
        }

        /**
         * Switches preset while preserving custom positions and scales.
         *
         * Entering a gamepad preset (COMPACT / FULL) automatically aligns the directional wheel
         * to LEFT_STICK so all on-screen controls speak unified Xbox gamepad input out of the box;
         * switching back from a gamepad preset to WHEEL_ONLY restores WASD for KBM play.
         */
        void applyPreset(Preset next) {
            if (next == null) return;
            Preset previous = this.preset;
            preset = next;
            if (next.isGamepadPreset() && !previous.isGamepadPreset()) {
                wheelMode = FlashLinkVirtualWheelLogic.MappingMode.LEFT_STICK;
            } else if (next == Preset.WHEEL_ONLY && previous.isGamepadPreset()) {
                wheelMode = FlashLinkVirtualWheelLogic.MappingMode.WASD;
            }
            applyPresetVisibility(next);
        }

        private void applyPresetVisibility(Preset target) {
            for (ElementId id : ElementId.values()) {
                element(id).visible = id.defaultVisibleFor(target);
            }
        }

        /** Restores default positions, scales, opacity, and visibility for the current preset. */
        void resetLayout() {
            opacity = DEFAULT_OPACITY;
            globalScale = DEFAULT_GLOBAL_SCALE;
            resetElementsToPreset(preset);
        }

        private void resetElementsToPreset(Preset targetPreset) {
            for (ElementId id : ElementId.values()) {
                elements.put(id, new ElementConfig(id, id.defaultX, id.defaultY,
                        DEFAULT_ELEMENT_SCALE, id.defaultVisibleFor(targetPreset)));
            }
        }

        /** True when at least one gamepad-backed control (analog wheel or gamepad button/stick) is shown. */
        boolean usesHostGamepad() {
            if (!preset.showsOverlay()) return false;
            if (element(ElementId.WHEEL).visible && wheelMode.isAnalog()) return true;
            for (ElementId id : ElementId.values()) {
                if (id != ElementId.WHEEL && element(id).visible) return true;
            }
            return false;
        }

        boolean hasVisibleElement() {
            if (!preset.showsOverlay()) return false;
            for (ElementId id : ElementId.values()) {
                if (element(id).visible) return true;
            }
            return false;
        }

        int hiddenCountForCurrentPreset() {
            if (!preset.showsOverlay()) return 0;
            int hidden = 0;
            for (ElementId id : ElementId.values()) {
                if (id.defaultVisibleFor(preset) && !element(id).visible) hidden++;
            }
            return hidden;
        }

        void showAllForCurrentPreset() {
            for (ElementId id : ElementId.values()) {
                if (id.defaultVisibleFor(preset)) {
                    element(id).visible = true;
                }
            }
        }
    }

    private FlashLinkGamepadLayout() {}

    /**
     * Scales base dp sizes proportionally to the available safe area (referenced against a 640x360dp
     * landscape phone) so controls stay non-overlapping on compact phones and comfortable on tablets.
     */
    static float responsiveScale(float safeWidthDp, float safeHeightDp) {
        if (!Float.isFinite(safeWidthDp) || !Float.isFinite(safeHeightDp)
                || safeWidthDp <= 0f || safeHeightDp <= 0f) {
            return 1.0f;
        }
        float byHeight = safeHeightDp / 360f;
        float byWidth = safeWidthDp / 640f;
        return clamp(Math.min(byHeight, byWidth), MIN_RESPONSIVE_SCALE, MAX_RESPONSIVE_SCALE);
    }

    static float clampOpacity(float value) {
        if (!Float.isFinite(value)) return DEFAULT_OPACITY;
        return clamp(value, MIN_OPACITY, MAX_OPACITY);
    }

    static float clampGlobalScale(float value) {
        if (!Float.isFinite(value)) return DEFAULT_GLOBAL_SCALE;
        return clamp(value, MIN_GLOBAL_SCALE, MAX_GLOBAL_SCALE);
    }

    static float clampElementScale(float value) {
        if (!Float.isFinite(value)) return DEFAULT_ELEMENT_SCALE;
        return clamp(value, MIN_ELEMENT_SCALE, MAX_ELEMENT_SCALE);
    }

    static float clampFraction(float value, float fallback) {
        if (!Float.isFinite(value)) return fallback;
        return clamp(value, 0f, 1f);
    }

    static String encode(Profile profile) {
        StringBuilder out = new StringBuilder();
        out.append(FORMAT_VERSION).append('|')
                .append(profile.preset.name()).append('|')
                .append(profile.wheelMode.name()).append('|')
                .append(round4(clampOpacity(profile.opacity))).append('|')
                .append(round4(clampGlobalScale(profile.globalScale))).append('|')
                .append(profile.hapticEnabled ? 1 : 0).append('|');
        boolean first = true;
        for (Map.Entry<ElementId, ElementConfig> entry : profile.elements.entrySet()) {
            ElementConfig cfg = entry.getValue();
            if (!first) out.append(';');
            first = false;
            out.append(cfg.id.name()).append(',')
                    .append(round4(clampFraction(cfg.x, cfg.id.defaultX))).append(',')
                    .append(round4(clampFraction(cfg.y, cfg.id.defaultY))).append(',')
                    .append(round4(clampElementScale(cfg.scale))).append(',')
                    .append(cfg.visible ? 1 : 0);
        }
        return out.toString();
    }

    static Profile decode(String encoded) {
        Profile profile = new Profile();
        if (encoded == null || encoded.isEmpty()) return profile;
        String[] parts = encoded.split("\\|", -1);
        if (parts.length < 6) return profile;
        String version = parts[0].trim();
        boolean isLegacyV1 = LEGACY_FORMAT_VERSION.equals(version);
        if (!FORMAT_VERSION.equals(version) && !isLegacyV1) {
            return profile;
        }
        profile.preset = Preset.parse(parts[1], Preset.OFF);
        profile.wheelMode = FlashLinkVirtualWheelLogic.MappingMode.parse(
                parts[2], FlashLinkVirtualWheelLogic.MappingMode.WASD);
        profile.opacity = clampOpacity(parseFloat(parts[3], DEFAULT_OPACITY));
        profile.globalScale = clampGlobalScale(parseFloat(parts[4], DEFAULT_GLOBAL_SCALE));
        profile.hapticEnabled = !"0".equals(parts[5].trim());

        // Initialize element defaults for the decoded preset before applying saved overrides.
        // Legacy v1 layouts upgrade element coordinates to the non-overlapping v2 defaults.
        profile.applyPresetVisibility(profile.preset);
        if (!isLegacyV1 && parts.length >= 7 && !parts[6].isEmpty()) {
            for (String record : parts[6].split(";")) {
                String[] fields = record.split(",");
                if (fields.length != 5) continue;
                ElementId id = ElementId.parse(fields[0]);
                if (id == null) continue;
                float x = clampFraction(parseFloat(fields[1], id.defaultX), id.defaultX);
                float y = clampFraction(parseFloat(fields[2], id.defaultY), id.defaultY);
                float scale = clampElementScale(parseFloat(fields[3], DEFAULT_ELEMENT_SCALE));
                boolean visible = "1".equals(fields[4].trim());
                profile.elements.put(id, new ElementConfig(id, x, y, scale, visible));
            }
        }
        return profile;
    }

    private static float parseFloat(String raw, float fallback) {
        try {
            return Float.parseFloat(raw.trim());
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }

    private static String round4(float value) {
        return Float.toString(Math.round(value * 10000f) / 10000f);
    }

    private static float clamp(float value, float min, float max) {
        return Math.max(min, Math.min(max, value));
    }
}
