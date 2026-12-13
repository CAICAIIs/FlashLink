// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.List;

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

    private static void checkFixedChoices(List<FlashLinkVideoMode.Choice> choices) {
        assert choices.size() == 5;
        assert choices.get(0).tier == FlashLinkVideoMode.Tier.AUTO;
        String[] keys = {"P720", "P1080", "P1440", "P2160"};
        String[] values = {"1280x720", "1920x1080", "2560x1440", "3840x2160"};
        String[] labels = {"1280×720", "1920×1080", "2560×1440", "3840×2160"};
        for (int i = 0; i < keys.length; i++) {
            FlashLinkVideoMode.Choice choice = choices.get(i + 1);
            assert choice.tier == FlashLinkVideoMode.Tier.saved(keys[i]);
            assert choice.size.value().equals(values[i]) && choice.size.liveSize();
            assert choice.pickerLabel().equals(labels[i]) && choice.label().equals(labels[i]);
            assert !choice.matchVirtual;
            assert choice.selectedBy(choice) && !choice.selectedBy(choices.get(0));
        }
    }

    private static void checkModes() throws IOException {
        FlashLinkVideoMode phone = FlashLinkVideoMode.landscape(1080, 2400);
        List<FlashLinkVideoMode.Choice> local = phone.choices(null, mode -> true);
        checkFixedChoices(local);
        assert local.get(0).label().equals("自动 · 2400×1080");
        // Once Auto has fitted a remote desktop, both entry points show the confirmed pixels.
        FlashLinkVideoMode fitted = new FlashLinkVideoMode(1728, 1080);
        List<FlashLinkVideoMode.Choice> settings = phone.choices(null, mode -> true, fitted);
        List<FlashLinkVideoMode.Choice> inGame = phone.choices(
                FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 PRIMARY"), mode -> false, fitted);
        assert settings.get(0).pickerLabel().equals("自动 · 1728×1080");
        for (int i = 0; i < settings.size(); i++) {
            assert settings.get(i).pickerLabel().equals(inGame.get(i).pickerLabel());
        }
        FlashLinkVideoMode tablet = new FlashLinkVideoMode(2560, 1600);
        assert tablet.choices(null, mode -> true).get(0).pickerLabel().equals("自动 · 2560×1600");
        FlashLinkVideoMode small = new FlashLinkVideoMode(1280, 720);
        List<FlashLinkVideoMode.Choice> limited = small.choices(null, m -> m.width <= 1280);
        checkFixedChoices(limited);
        assert limited.get(0).size.value().equals(limited.get(1).size.value());
        assert limited.get(0).pickerLabel().equals("自动 · 1280×720");
        assert limited.get(1).pickerLabel().equals("1280×720");
        assert !limited.get(0).selectedBy(limited.get(1));
        assert limited.get(0).selectedBy(limited.get(0));
        // A legacy size that matches a standard tier should check that row, never Auto.
        FlashLinkVideoMode.Choice restored = small.startup("FIXED", "1280x720", m -> true);
        assert restored.tier == null && limited.get(1).selectedBy(restored) && !limited.get(0).selectedBy(restored);
        assert phone.startup(null, "1920x1080", m -> true).tier == FlashLinkVideoMode.Tier.AUTO;
        assert phone.startup(null, "2048x1536", m -> true).tier == null;
        assert phone.startup("AUTO", "1280x720", m -> true).size.value().equals("2400x1080");
        // Previously persisted adaptive tiers are now standard fixed requests, including
        // on a smaller display. A temporarily limited live decoder must not shrink them.
        assert small.startup("P720", "1600x720", m -> false).size.value().equals("1280x720");
        assert small.startup("P1080", "2400x1080", m -> false).size.value().equals("1920x1080");
        assert small.startup("P1440", "3200x1440", m -> false).size.value().equals("2560x1440");
        assert small.startup("P2160", null, m -> false).size.value().equals("3840x2160");
        assert small.startup("AUTO", null, m -> false).size.value().equals("1280x720");
        assert phone.resolve(FlashLinkVideoMode.Tier.AUTO, null, m -> m.width <= 1920).value().equals("1920x864");
        checkFixedChoices(phone.choices(null, mode -> false));
        assert phone.resolve(FlashLinkVideoMode.Tier.AUTO, null, mode -> false) == null;
        assert !FlashLinkVideoMode.codecAllowed("video/av01", "auto");
        assert FlashLinkVideoMode.codecAllowed("video/av01", "forceav1");
        assert FlashLinkVideoMode.codecAllowed("video/hevc", "auto");
        assert !FlashLinkVideoMode.codecAllowed("video/hevc", "neverh265");
        assert FlashLinkVideoMode.codecAllowed("video/avc", "neverh265");
        // AVC stops at 1920; the HEVC decoder's 4K ceiling cannot raise a forced-AVC launch.
        assert phone.resolve(FlashLinkVideoMode.Tier.AUTO, null,
                m -> m.width <= 1920 || FlashLinkVideoMode.codecAllowed("video/hevc", "neverh265"))
                .value().equals("1920x864");
        assert phone.wasDefault(FlashLinkVideoMode.parse("1920x1080"));
        assert !phone.wasDefault(FlashLinkVideoMode.parse("1280x720"));
        assert FlashLinkVideoMode.parse("2412x1080").wasDefault(FlashLinkVideoMode.parse("2400x1080"));
        assert FlashLinkVideoMode.parse("2560x1600").wasDefault(FlashLinkVideoMode.parse("2560x1440"));
        assert FlashLinkVideoMode.parse("2560x1600").wasDefault(FlashLinkVideoMode.parse("2560x1600"));
        assert FlashLinkVideoMode.parse("1600x900").wasDefault(FlashLinkVideoMode.parse("1600x900"));
        for (String display : new String[]{"1920x1080", "2560x1440", "3840x2160"}) {
            assert !FlashLinkVideoMode.parse(display).wasDefault(FlashLinkVideoMode.parse("1600x900"));
        }
        FlashLinkVideoMode uhd = FlashLinkVideoMode.parse("3840x2160");
        assert uhd.wasDefault(FlashLinkVideoMode.parse("2560x1440"));
        assert !uhd.wasDefault(uhd);
        assert FlashLinkVideoMode.Tier.saved("P720") == FlashLinkVideoMode.Tier.P720;
        assert FlashLinkVideoMode.Tier.saved("unknown") == null && FlashLinkVideoMode.Tier.saved(null) == null;
        for (String invalid : new String[]{null, "", "1280x", "0x0", "2461x1080", "9999999999x9999", "4096x4096"})
            assert FlashLinkVideoMode.legacySize(invalid, mode -> true) == null;
        assert FlashLinkVideoMode.legacySize("2048x1536", mode -> false) == null;
        assert FlashLinkVideoMode.legacySize("2048x1536", mode -> true).value().equals("2048x1536");
        assert !new FlashLinkVideoMode(65536 + 1920, 1080).liveSize();
        for (String display : new String[]{"3840x2160", "2732x1844", "5120x2880", "2533x1171", "1366x768",
                "7680x4320", "2400x1080", "1440x1440", "2560x1600", "1280x720"}) {
            FlashLinkVideoMode panel = FlashLinkVideoMode.parse(display);
            List<FlashLinkVideoMode.Choice> choices = panel.choices(null, mode -> true);
            checkFixedChoices(choices);
            FlashLinkVideoMode.Choice auto = choices.get(0);
            assert !auto.matchVirtual && auto.size.liveSize() && auto.size.sameAspect(panel);
            assert auto.size.width <= Math.min(panel.width, 3840) && auto.size.height <= Math.min(panel.height, 2160);
            assert !auto.label().contains(":");
        }

        String reply = FlashLinkDisplayControl.readLine(new ByteArrayInputStream(
                "DESKTOP/1 OK 2560 1600 PRIMARY\n".getBytes(StandardCharsets.US_ASCII)));
        FlashLinkVideoMode.Desktop primary = FlashLinkVideoMode.Desktop.parse(reply);
        assert primary != null && !primary.virtual && primary.mode.value().equals("2560x1600");
        List<FlashLinkVideoMode.Choice> physical = phone.choices(primary, mode -> true);
        checkFixedChoices(physical);
        assert physical.get(0).size.value().equals("1728x1080") && !physical.get(0).matchVirtual;
        assert phone.resolve(FlashLinkVideoMode.Tier.P2160, primary, m -> false).value().equals("3840x2160");
        assert primary.mode.value().equals("2560x1600");
        FlashLinkVideoMode.Desktop portrait = FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 1080 1920 PRIMARY");
        assert phone.choices(portrait, m -> true).get(0).size.value().equals("608x1080");
        checkFixedChoices(phone.choices(portrait, m -> true));

        FlashLinkVideoMode.Desktop vdd = FlashLinkVideoMode.Desktop.parse(
                "DESKTOP/1 OK 2560 1600 VIRTUAL 2400x1080 2560x1600 1600x720");
        FlashLinkVideoMode wide = new FlashLinkVideoMode(2412, 1080);
        // A background fit is always video-only, even if the virtual screen advertises a better mode.
        assert wide.resolve(FlashLinkVideoMode.Tier.AUTO, vdd, m -> true).value().equals("1728x1080");
        List<FlashLinkVideoMode.Choice> virtual = wide.choices(vdd, mode -> true);
        assert virtual.get(0).matchVirtual && virtual.get(0).size.value().equals("2400x1080");
        assert virtual.get(0).pickerLabel().equals("自动 · 2400×1080（同步虚拟屏）");
        checkFixedChoices(virtual);
        assert !virtual.get(0).selectedBy(wide.startup("AUTO", null, m -> true));
        assert wide.resolve(FlashLinkVideoMode.Tier.P1080, vdd, m -> false).value().equals("1920x1080");
        List<FlashLinkVideoMode.Choice> unsupported = wide.choices(vdd, mode -> false);
        checkFixedChoices(unsupported);
        assert !unsupported.get(0).matchVirtual;
        assert vdd.virtualMatch(wide, m -> m.width <= 1920).value().equals("1600x720");
        assert vdd.virtualMatch(wide, m -> false) == null;
        assert vdd.virtualMatch(new FlashLinkVideoMode(1920, 1200), m -> true) == null;
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 1920 1200 VIRTUAL").virtualMatch(wide, m -> true) == null;
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 VIRTUAL 2411x1080") == null;
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 2560 1600 PRIMARY 2400x1080") == null;
        assert !FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 7680 4320 PRIMARY").mode.liveSize();
        String largeReply = FlashLinkDisplayControl.readLine(new ByteArrayInputStream(
                "DESKTOP/1 OK 16384 10240 PRIMARY\n".getBytes(StandardCharsets.US_ASCII)));
        FlashLinkVideoMode.Desktop large = FlashLinkVideoMode.Desktop.parse(largeReply);
        assert large != null && large.mode.pixels().contains("16384×10240") && !large.mode.liveSize();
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
