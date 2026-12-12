// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.nio.file.Path;
import java.util.Arrays;
import java.util.HashMap;
import java.util.Map;
import java.util.Set;
import javax.xml.parsers.DocumentBuilderFactory;
import org.w3c.dom.Element;
import org.w3c.dom.NodeList;

public final class FlashLinkSettingsLayoutTest {
    public static void main(String[] args) throws Exception {
        assert FlashLinkSettingsLayout.cardSlot(0, 1) == FlashLinkSettingsLayout.CardSlot.SINGLE;
        assert FlashLinkSettingsLayout.cardSlot(0, 2) == FlashLinkSettingsLayout.CardSlot.TOP;
        assert FlashLinkSettingsLayout.cardSlot(1, 2) == FlashLinkSettingsLayout.CardSlot.BOTTOM;
        assert FlashLinkSettingsLayout.cardSlot(0, 4) == FlashLinkSettingsLayout.CardSlot.TOP;
        assert FlashLinkSettingsLayout.cardSlot(1, 4) == FlashLinkSettingsLayout.CardSlot.MIDDLE;
        assert FlashLinkSettingsLayout.cardSlot(2, 4) == FlashLinkSettingsLayout.CardSlot.MIDDLE;
        assert FlashLinkSettingsLayout.cardSlot(3, 4) == FlashLinkSettingsLayout.CardSlot.BOTTOM;

        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(0, 84, 0, 48, 0, 112, 0, 0),
                new int[] {0, 112, 0, 48});
        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(0, 64, 0, 48, 96, 0, 0, 0),
                new int[] {96, 64, 0, 48});
        assert Arrays.equals(
                FlashLinkSettingsLayout.safePadding(-4, 0, 0, 0, 0, 0, 0, 0),
                new int[] {0, 0, 0, 0});

        assert "视频分辨率".equals(FlashLinkSettingsLayout.cleanLabel(" 视频分辨率 "));
        assert FlashLinkSettingsLayout.cleanLabel(null) == null;

        // Audio and the shared trackpad slider are inserted by the activity.
        Map<String, Element> main = preferences("fl_playback");
        assert main.keySet().equals(Set.of("quality", "flashlink_touchscreen_trackpad", "peripherals", "advanced"));
        assert main.get("flashlink_touchscreen_trackpad").getAttribute("android:defaultValue").equals("false");
        Map<String, Element> advanced = preferences("fl_playback_advanced");
        assert advanced.keySet().containsAll(Set.of("video_format", "checkbox_enable_hdr", "frame_pacing",
                "flashlink_stream_status", "list_audio_config"));
        Map<String, Element> peripherals = preferences("fl_playback_peripherals");
        assert peripherals.get("checkbox_vibrate_osc").getAttribute("android:dependency").isEmpty();
        assert peripherals.get("checkbox_usb_bind_all").getAttribute("android:dependency").equals("checkbox_usb_driver");
        assert peripherals.get("analog_scrolling").getAttribute("android:dependency").equals("checkbox_mouse_emulation");
        assert peripherals.get("seekbar_vibrate_fallback_strength").getAttribute("android:dependency")
                .equals("checkbox_vibrate_fallback");
        for (String key : peripherals.keySet()) assert !advanced.containsKey(key) : key;
    }

    private static Map<String, Element> preferences(String page) throws Exception {
        Path xml = Path.of("apps/android/src/main/res/xml", page + ".xml");
        NodeList rows = DocumentBuilderFactory.newInstance().newDocumentBuilder()
                .parse(xml.toFile()).getElementsByTagName("*");
        Map<String, Element> entries = new HashMap<>();
        Set<String> retired = Set.of("checkbox_enable_sops", "list_languages", "checkbox_small_icon_mode",
                "checkbox_enable_perf_overlay", "checkbox_enable_post_stream_toast", "checkbox_disable_warnings",
                "checkbox_show_onscreen_controls", "checkbox_only_show_L3R3", "seekbar_osc_opacity",
                "checkbox_host_audio", "checkbox_touchscreen_trackpad");
        for (int i = 0; i < rows.getLength(); i++) {
            Element row = (Element) rows.item(i);
            if (row.getTagName().equals("PreferenceScreen") || row.getTagName().equals("PreferenceCategory")) continue;
            String key = row.getAttribute("android:key");
            assert !key.isEmpty() && !retired.contains(key) : page + " " + key;
            assert !entries.containsKey(key) : key;
            entries.put(key, row);
        }
        for (Element row : entries.values()) {
            String dependency = row.getAttribute("android:dependency");
            assert dependency.isEmpty() || entries.containsKey(dependency) : page + " " + dependency;
        }
        return entries;
    }
}
