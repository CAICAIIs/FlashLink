// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkQualityTest {
    public static void main(String[] args) {
        // The last working quality can use native dimensions and a display-capped FPS.
        // The activity-result round trip must preserve it exactly for rollback.
        FlashLinkQuality previous = new FlashLinkQuality(2280, 1080, 59, 12500);
        assert previous.equals(FlashLinkQuality.fromArray(previous.toArray()));
        assert !previous.equals(new FlashLinkQuality(2280, 1080, 59, 12000));
        assert !previous.equals(new FlashLinkQuality(2280, 1080, 60, 12500));
        assert !previous.equals(new FlashLinkQuality(1920, 1080, 59, 12500));
        assert previous.preset() == FlashLinkQuality.Preset.CUSTOM;
        assert previous.displayText().equals("自定义（12.5 Mbps） · 2280×1080 · 59 帧/秒");
        for (FlashLinkQuality.Preset preset : FlashLinkQuality.Preset.values()) {
            if (preset == FlashLinkQuality.Preset.CUSTOM) continue;
            FlashLinkQuality selected = new FlashLinkQuality(previous.width, previous.height, previous.fps, preset.kbps);
            assert selected.preset() == preset;
            assert selected.presetLabel().equals(preset.label);
            assert previous.nextChange(selected) == FlashLinkLiveSetting.Kind.BITRATE;
        }
        assert new FlashLinkQuality(1920, 1080, 60, 20001).preset() == FlashLinkQuality.Preset.CUSTOM;
        FlashLinkQuality frameRate = new FlashLinkQuality(2280, 1080, 30, 12500);
        FlashLinkQuality bitrate = new FlashLinkQuality(2280, 1080, 59, 15000);
        assert previous.nextChange(frameRate) == FlashLinkLiveSetting.Kind.FRAME_RATE;
        assert previous.nextChange(bitrate) == FlashLinkLiveSetting.Kind.BITRATE;
        FlashLinkQuality target = new FlashLinkQuality(1920, 1080, 30, 15000);
        assert previous.nextChange(target) == FlashLinkLiveSetting.Kind.FRAME_RATE;
        assert frameRate.nextChange(target) == FlashLinkLiveSetting.Kind.RESOLUTION;
        assert new FlashLinkQuality(1920, 1080, 30, 12500).nextChange(target) == FlashLinkLiveSetting.Kind.BITRATE;
        assert target.nextChange(target) == null;
        FlashLinkQuality live = new FlashLinkQuality(1920, 1080, 60, 20000);
        FlashLinkQuality queued = new FlashLinkQuality(3840, 2160, 30, 10000);
        assert queued.liveTarget(live, queued, false).equals(live);
        assert queued.liveTarget(live, queued, true).width == 3840;
        FlashLinkQuality bitrateOnly = new FlashLinkQuality(3840, 2160, 30, 40000);
        assert queued.liveTarget(live, bitrateOnly, false).equals(new FlashLinkQuality(1920, 1080, 60, 40000));
        assert !queued.equals(live) && queued.liveTarget(live, live, false).equals(live);
        // Both dialogs start with the same preferences even if the host negotiated 59 FPS.
        FlashLinkQuality negotiated = new FlashLinkQuality(1920, 1080, 59, 20000);
        FlashLinkQuality resize = new FlashLinkQuality(2560, 1440, 60, 20000);
        assert live.liveTarget(negotiated, resize, false).equals(new FlashLinkQuality(2560, 1440, 59, 20000));
        FlashLinkQuality changeFps = new FlashLinkQuality(1920, 1080, 120, 20000);
        assert live.liveTarget(negotiated, changeFps, false).equals(changeFps);
        // Auto is using 8 Mbps against the saved 20 Mbps cap. Editing only FPS or size
        // must not raise the bitrate or undo an unrelated negotiated setting.
        FlashLinkQuality reduced = new FlashLinkQuality(1920, 1080, 59, 8000);
        assert live.liveTarget(reduced, changeFps, false, true, 20000).equals(new FlashLinkQuality(1920, 1080, 120, 8000));
        assert live.liveTarget(reduced, resize, false, true, 20000).equals(new FlashLinkQuality(2560, 1440, 59, 8000));
        FlashLinkQuality restored = live.liveTarget(reduced, live, false, false, 20000);
        assert restored.equals(negotiated) && reduced.nextChange(restored) == FlashLinkLiveSetting.Kind.BITRATE;
        assert live.liveTarget(reduced, reduced, false, false, 20000).equals(reduced);
        assert queued.liveTarget(reduced, queued, false, false, 20000).equals(reduced);
        assert live.liveTarget(reduced, live, false, true, 0).equals(reduced);
        // A previously deferred 10 Mbps cap becomes actionable when enabling auto.
        // Its accompanying deferred 4K / 30 fps must stay deferred.
        FlashLinkQuality capped = queued.liveTarget(negotiated, queued, false, true, 0);
        assert capped.equals(new FlashLinkQuality(1920, 1080, 59, 10000));
        assert negotiated.nextChange(capped) == FlashLinkLiveSetting.Kind.BITRATE;
        assert target.nextChange(previous) == FlashLinkLiveSetting.Kind.RESOLUTION;
        // Matching the stream requires a virtual display reply with both exact dimensions.
        FlashLinkVideoMode.Desktop virtual = FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 1920 1080 VIRTUAL");
        assert virtual.matchesVirtual(target.width, target.height);
        assert !virtual.matchesVirtual(previous.width, previous.height);
        assert !virtual.matchesVirtual(target.width, 1200);
        assert !FlashLinkVideoMode.Desktop.parse("DESKTOP/1 OK 1920 1080 PRIMARY")
                .matchesVirtual(target.width, target.height);
        assert FlashLinkVideoMode.Desktop.parse("DESKTOP/1 UNAVAILABLE") == null;
        assert FlashLinkVideoMode.Desktop.parse("NO") == null;
        assert FlashLinkQuality.mbps(500).equals("0.5");
        assert FlashLinkQuality.mbps(150000).equals("150");
        assert previous.playbackSummary().equals("自定义 · 2280×1080 · 59 帧/秒 · 12.5 Mbps");
        assert previous.playbackSummary("自动 · 2280×1080").equals("自定义 · 自动 · 2280×1080 · 59 帧/秒 · 12.5 Mbps");
        FlashLinkQuality precise = new FlashLinkQuality(1920, 1080, 60, 12345);
        assert precise.playbackSummary().endsWith("12.345 Mbps");
        String[] rates = {"30", "60", "90", "120"};
        assert FlashLinkQuality.hasExtraRates(rates, 60);
        assert !FlashLinkQuality.hasExtraRates(rates, 119.9f);
        assert previous.frameRates(rates, 60, false).equals(java.util.List.of(30, 59, 60));
        assert precise.frameRates(rates, 60, true).equals(java.util.List.of(30, 60, 90, 120));
        assert precise.frameRates(rates, 89.9f, false).equals(java.util.List.of(30, 60, 90));
        assert precise.frameRates(rates, 144, false).equals(java.util.List.of(30, 60, 90, 120, 144));
        assert FlashLinkQuality.fromArray(null) == null;
        assert FlashLinkQuality.fromArray(new int[]{1920, 1080, 60}) == null;
        assert FlashLinkQuality.fromArray(new int[]{1920, 1080, 60, 0}) == null;

        // Only the active mode belongs on the shortcut. The dialog retains bitrate details.
        FlashLinkQuality savedHigh = new FlashLinkQuality(1920, 1080, 60, 20000);
        FlashLinkQuality steppedDown = new FlashLinkQuality(1920, 1080, 60, 12000);
        assert steppedDown.shortcutMode(FlashLinkLiveSetting.State.READY, 20000).equals("自动");
        assert savedHigh.shortcutMode(FlashLinkLiveSetting.State.READY, 20000).equals("自动");
        for (FlashLinkLiveSetting.State state : new FlashLinkLiveSetting.State[]{
                FlashLinkLiveSetting.State.NEW, FlashLinkLiveSetting.State.PROBING,
                FlashLinkLiveSetting.State.SETTING, FlashLinkLiveSetting.State.VERIFYING,
                FlashLinkLiveSetting.State.UNKNOWN}) {
            assert steppedDown.shortcutMode(state, 20000).equals("自动");
            String hint = FlashLinkQuality.autoBitrateHint(steppedDown, state, 20000);
            assert hint.contains("当前目标码率尚未确认");
            assert hint.contains("上限 20 Mbps");
        }
        FlashLinkQuality manualSmooth = new FlashLinkQuality(1920, 1080, 60, 10000);
        FlashLinkQuality manualUltra = new FlashLinkQuality(1920, 1080, 60, 40000);
        assert manualSmooth.shortcutMode(FlashLinkLiveSetting.State.READY, 0).equals("流畅");
        assert savedHigh.shortcutMode(FlashLinkLiveSetting.State.READY, 0).equals("高清");
        assert manualUltra.shortcutMode(FlashLinkLiveSetting.State.READY, 0).equals("超清");
        assert steppedDown.shortcutMode(FlashLinkLiveSetting.State.READY, 0).equals("自定义");
        assert savedHigh.shortcutMode(FlashLinkLiveSetting.State.UNAVAILABLE, 20000).equals("高清");
        assert steppedDown.shortcutMode(FlashLinkLiveSetting.State.UNAVAILABLE, 20000).equals("自定义");
        assert FlashLinkQuality.autoBitrateHint(steppedDown, FlashLinkLiveSetting.State.READY, 20000)
                .contains("主机确认的目标码率 12 / 上限 20 Mbps");
        assert FlashLinkQuality.autoBitrateHint(steppedDown, FlashLinkLiveSetting.State.READY, 20000)
                .contains("临时降档");
        assert !FlashLinkQuality.autoBitrateHint(savedHigh, FlashLinkLiveSetting.State.READY, 20000)
                .contains("临时降档");
        assert FlashLinkQuality.autoBitrateHint(steppedDown, FlashLinkLiveSetting.State.UNKNOWN, 20000)
                .contains("重新打开画面设置核实");
        assert FlashLinkQuality.autoBitrateHint(manualSmooth, FlashLinkLiveSetting.State.READY, 0)
                .contains("主机确认的目标码率 10 Mbps");
        assert FlashLinkQuality.autoBitrateHint(savedHigh, FlashLinkLiveSetting.State.UNAVAILABLE, 20000)
                .contains("当前连接无法实时调节");

        System.out.println("Android stream quality checks passed");
    }
}
