// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.HashSet;
import java.util.List;
import java.util.Map;

public final class FlashLinkResolutionTest {
    private static final int HD = FlashLinkResolution.pack(1280, 720);
    private static final int FULL_HD = FlashLinkResolution.pack(1920, 1080);
    private static final FlashLinkLiveSetting.Result ACK = FlashLinkLiveSetting.Result.APPLIED;

    private static final class Host implements FlashLinkResolution.Listener {
        final FlashLinkResolution size = new FlashLinkResolution(this);
        int target, saved, restored, failures;
        @Override public boolean request(int value) { target = value; return true; }
        @Override public void finished(int value, boolean remember) {
            if (remember) saved = value;
            else restored = value;
        }
        @Override public void unconfirmed() { failures++; }
    }

    private static void checkModes() throws IOException {
        String[] base = {"640x360", "854x480", "1280x720", "1920x1080", "2560x1440", "3840x2160"};
        List<String> modes = FlashLinkVideoMode.presets(base);
        assert new HashSet<>(modes).size() == modes.size();
        for (String size : modes) {
            FlashLinkVideoMode mode = FlashLinkVideoMode.parse(size);
            assert mode.value().equals(size) && mode.liveSize();
        }
        assert modes.contains("1920x1200") && modes.contains("2560x1600");
        assert new FlashLinkVideoMode(2560, 1600).initialResolution(base).equals("2560x1600");
        assert new FlashLinkVideoMode(3840, 2560).initialResolution(base).equals("2160x1440");
        assert new FlashLinkVideoMode(3840, 2160).initialResolution(base).equals("2560x1440");
        assert FlashLinkVideoMode.landscape(1080, 2400).initialResolution(base).equals("2400x1080");
        assert FlashLinkVideoMode.landscape(1170, 2532).aspect().equals("19.5:9");
        assert FlashLinkVideoMode.landscape(2400, 1080).aspect().equals("20:9");
        assert new FlashLinkVideoMode(3440, 1440).initialResolution(base).equals("2560x1080");
        assert new FlashLinkVideoMode(2048, 1536).initialResolution(base).equals("2048x1536");
        assert new FlashLinkVideoMode(1366, 768).aspect().equals("16:9");
        assert !new FlashLinkVideoMode(3840, 2560).liveSize();

        String reply = FlashLinkDisplayControl.readLine(new ByteArrayInputStream(
                "DESKTOP/1 OK 2560 1600 PRIMARY\n".getBytes(StandardCharsets.US_ASCII)));
        FlashLinkVideoMode.Desktop primary = FlashLinkVideoMode.Desktop.parse(reply);
        assert primary != null && !primary.virtual && primary.mode.value().equals("2560x1600");
        assert primary.mode.aspect().equals("16:10");
        assert !primary.mode.sameAspect(new FlashLinkVideoMode(1920, 1080));
        FlashLinkVideoMode selected = new FlashLinkVideoMode(1920, 1080);
        assert primary.mode.nearestSize(modes, selected, mode -> true).equals("1920x1200");
        assert primary.mode.nearestSize(modes, selected, mode -> mode.height <= 1080).equals("1600x1000");
        assert primary.mode.nearestSize(modes, selected, mode -> false) == null;
        assert primary.mode.nearestSize(modes, primary.mode, mode -> true).equals("2560x1600");
        FlashLinkVideoMode panel = new FlashLinkVideoMode(3840, 2560);
        assert panel.nearestSize(modes, panel, mode -> true).equals("3000x2000");
        assert panel.nearestSize(modes, panel, mode -> mode.width <= 2560).equals("2160x1440");
        FlashLinkVideoMode phone = FlashLinkVideoMode.landscape(1080, 2400);
        assert phone.nearestSize(modes, phone, mode -> mode.width <= 1920).equals("1600x720");
        assert phone.nearestSize(modes, phone, mode -> mode.width < 1600) == null;
        // Browsing categories must neither reorder native preference indices nor hide larger streams.
        modes.add("2732x1844");
        modes.add("1366x768");
        List<String> original = new java.util.ArrayList<>(modes);
        Map<String, List<String>> groups = FlashLinkVideoMode.groups(modes, "1920x1080", primary);
        assert groups.keySet().iterator().next().equals("16:10");
        assert groups.get("16:9").get(3).equals("1366x768");
        assert groups.get("16:9").contains("3840x2160");
        assert groups.get("16:10").size() == 4 && groups.get("").contains("2732x1844");
        assert groups.values().stream().mapToInt(List::size).sum() == modes.size();
        assert modes.equals(original);
        assert FlashLinkVideoMode.groups(modes, "2400x1080", null).keySet().iterator().next().equals("20:9");
        assert new FlashLinkVideoMode(3440, 1440).aspect().equals("≈21:9");
        FlashLinkVideoMode.Desktop virtual = FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 1920 1200 VIRTUAL");
        assert virtual != null && virtual.virtual && primary.mode.sameAspect(virtual.mode);
        FlashLinkVideoMode.Desktop vdd = FlashLinkVideoMode.Desktop.parse(
                "DESKTOP/1 OK 2560 1600 VIRTUAL 2400x1080 2560x1600 1600x720");
        FlashLinkVideoMode wide = new FlashLinkVideoMode(2412, 1080);
        modes.add(wide.value());
        assert vdd != null && vdd.localShortcut(wide, modes, m -> true).equals("2400x1080");
        assert vdd.localShortcut(wide, modes, m -> m.width <= 1920).equals("1600x720");
        assert vdd.canSuggestSync("2400x1080") && !vdd.canSuggestSync(wide.value());
        assert primary.mode.value().equals("2560x1600") && !primary.canSuggestSync("2400x1080");
        assert primary.localShortcut(wide, modes, m -> true).equals("2412x1080");
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 VIRTUAL 2411x1080") == null;
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 PRIMARY 2400x1080") == null;
        assert !FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 7680 4320 PRIMARY").mode.liveSize();
        String largeReply = FlashLinkDisplayControl.readLine(new ByteArrayInputStream(
                "DESKTOP/1 OK 16384 10240 PRIMARY\n".getBytes(StandardCharsets.US_ASCII)));
        FlashLinkVideoMode.Desktop large = FlashLinkVideoMode.Desktop.parse(largeReply);
        assert large != null && large.mode.label().contains("16384 × 10240") && !large.mode.liveSize();
        for (String invalid : new String[]{"NO", "DESKTOP/1 UNAVAILABLE", "DESKTOP/1 OK 0 1600 PRIMARY",
                "DESKTOP/1 OK 67456 1080 PRIMARY", "DESKTOP/1 OK 2560 1600 SECONDARY",
                "DESKTOP/1 OK 2560 1600 PRIMARY extra", "DESKTOP/1 OK 2560 -1 PRIMARY"}) {
            assert FlashLinkVideoMode.Desktop.parse(invalid) == null;
        }
    }

    public static void main(String[] args) throws IOException {
        checkModes();
        // This AVC decoder rejects option 0 at every size. Option 1 must get
        // another chance with 4K bounds even after trying 720p under option 0.
        FlashLinkDecoderBounds bounds = new FlashLinkDecoderBounds(1280, 720, 3840, (w, h) -> true);
        for (int width : new int[]{3840, 2560, 1920, 1280}) {
            assert bounds.option() == 0 && bounds.width() == width;
            assert bounds.retry(true);
        }
        assert bounds.option() == 1 && bounds.width() == 3840;
        FlashLinkDecoderBounds tablet = new FlashLinkDecoderBounds(1920, 1080, 4096,
                (w, h) -> w <= 2560 && h <= 1600);
        assert tablet.width() == 2560 && tablet.height() == 1600;
        FlashLinkDecoderBounds lowRam = new FlashLinkDecoderBounds(1280, 720, 1920,
                (w, h) -> h <= 1200);
        assert lowRam.width() == 1920 && lowRam.height() == 1200;
        FlashLinkDecoderBounds legacy = new FlashLinkDecoderBounds(1280, 720, 4096,
                (w, h) -> w <= 1920 && h <= 1080);
        assert legacy.width() == 1920 && legacy.height() == 1080;
        // A codec without adaptive playback tries its startup geometry once per option.
        FlashLinkDecoderBounds fixed = new FlashLinkDecoderBounds(1280, 720, 0, null);
        assert fixed.atStartupSize() && fixed.retry(true) && fixed.width() == 1280;
        assert fixed.option() == 1 && !fixed.retry(false);

        assert FlashLinkResolution.valid(FULL_HD);
        assert !FlashLinkResolution.valid(0);
        assert !FlashLinkResolution.valid(FlashLinkResolution.pack(1921, 1080));
        assert !FlashLinkResolution.valid(FlashLinkResolution.pack(4096, 4096));
        Host host = new Host();
        assert host.size.begin(HD, FULL_HD);
        host.size.response(ACK, FULL_HD);
        assert host.size.pending() && host.saved == 0;
        host.size.presented(FULL_HD);
        assert host.saved == FULL_HD && !host.size.pending();
        assert host.size.begin(FULL_HD, HD);
        host.size.presented(HD);
        assert host.size.pending() && host.saved == FULL_HD;
        host.size.response(ACK, HD);
        assert host.saved == HD;
        host.size.inputTooSmall(FULL_HD); // A delayed callback from the previous geometry.
        assert host.failures == 0 && !host.size.pending();
        host.size.inputTooSmall(HD); // A later keyframe exceeds the codec's actual input capacity.
        assert host.target == FULL_HD && host.size.pending();
        host.size.response(ACK, FULL_HD);
        host.size.presented(FULL_HD);
        assert host.saved == FULL_HD && !host.size.pending();

        host = new Host();
        assert host.size.begin(HD, FULL_HD);
        int token = host.size.generation();
        host.size.response(ACK, FULL_HD); // Missing output triggers a reverse request.
        host.size.timeout(token);
        assert host.target == HD && host.size.pending();
        host.size.timeout(token);
        assert host.failures == 0;
        host.size.response(ACK, HD);
        assert host.size.pending() && host.restored == 0;
        host.size.presented(HD);
        assert host.saved == 0 && host.restored == HD && !host.size.pending();

        assert host.size.begin(HD, FULL_HD);
        host.size.presented(FULL_HD);
        host.size.timeout(host.size.generation());
        host.size.timeout(host.size.generation()); // In-session rollback also failed.
        assert host.saved == 0 && host.failures == 1 && !host.size.pending();
        assert host.size.begin(HD, FULL_HD);
        host.size.response(FlashLinkLiveSetting.Result.REJECTED, HD);
        assert !host.size.pending() && host.saved == 0;
        host.size.close();
        host.size.response(ACK, FULL_HD);
        assert host.saved == 0;
        System.out.println("Android resolution confirmation checks passed");
    }
}
