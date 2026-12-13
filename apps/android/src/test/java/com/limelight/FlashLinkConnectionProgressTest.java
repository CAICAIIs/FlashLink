// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkConnectionProgressTest {
    public static void main(String[] args) {
        // 1. Slow direct connection: follows real milestones and never claims relay.
        FlashLinkConnectionProgress direct = new FlashLinkConnectionProgress(false);
        assert direct.stage() == FlashLinkConnectionProgress.Stage.LOCATING;
        assert direct.detailText().equals("正在查找电脑…");
        assert !direct.relayConfirmed();

        direct.onMilestone("host_online");
        assert direct.stage() == FlashLinkConnectionProgress.Stage.GATHERING;
        assert direct.detailText().equals("正在收集手机连接地址…");
        direct.onMilestone("offer_collected");
        assert direct.stage() == FlashLinkConnectionProgress.Stage.GATHERING;

        direct.onMilestone("offer_accepted");
        direct.onMilestone("answer_pending");
        assert direct.stage() == FlashLinkConnectionProgress.Stage.WAITING_ANSWER;
        assert direct.detailText().equals("正在等待电脑应答…");

        direct.onMilestone("answer_handed_to_bridge");
        direct.onMilestone("ice_checking");
        assert direct.stage() == FlashLinkConnectionProgress.Stage.TRYING_DIRECT;
        assert direct.detailText().equals("正在尝试直连…");
        assert !direct.relayConfirmed();

        // Direct candidate pair connected: still does not claim relay.
        direct.onNativeConnected("srflx", "srflx");
        assert !direct.relayConfirmed();
        assert direct.stage() == FlashLinkConnectionProgress.Stage.TRYING_DIRECT;

        direct.onRouteSelected("ipv4");
        direct.onMilestone("ice_checking"); // A delayed bridge notification cannot rewind verification.
        assert direct.stage() == FlashLinkConnectionProgress.Stage.VERIFYING_HOST;
        assert direct.detailText().equals("正在验证电脑连接…");
        assert FlashLinkConnectionProgress.preparingStreamDetail(false, "IPv4 直连").equals("正在建立串流…");
        assert FlashLinkConnectionProgress.awaitingFirstFrameDetail(false, "桌面受限", "IPv4 直连")
                .equals("已连接，正在等待首帧…");

        // 2. Direct attempt that falls back to TURN relay: only announces relay once selected.
        FlashLinkConnectionProgress fallback = new FlashLinkConnectionProgress(false);
        fallback.onMilestone("locating");
        fallback.onMilestone("offer_accepted");
        fallback.onMilestone("answer_handed_to_bridge");
        assert fallback.stage() == FlashLinkConnectionProgress.Stage.TRYING_DIRECT;
        assert !fallback.detailText().contains("中继");

        fallback.onNativeConnected("relay", "srflx");
        assert fallback.relayConfirmed();
        assert fallback.stage() == FlashLinkConnectionProgress.Stage.USING_RELAY;
        assert fallback.detailText().equals("正在使用中继建立连接…");

        // Subsequent ice_checking noise cannot regress once relay is confirmed.
        fallback.onMilestone("ice_checking");
        assert fallback.stage() == FlashLinkConnectionProgress.Stage.USING_RELAY;

        fallback.onRouteSelected("relay");
        fallback.onNativeConnected("relay", "srflx");
        assert fallback.stage() == FlashLinkConnectionProgress.Stage.VERIFYING_HOST;
        assert fallback.detailText().equals("正在使用中继验证电脑…");
        assert FlashLinkConnectionProgress.preparingStreamDetail(false, "自建 TURN 中继")
                .equals("正在使用中继建立串流…");
        assert FlashLinkConnectionProgress.preparingStreamDetail(true, "自建 TURN 中继")
                .equals("正在使用中继恢复串流…");
        assert FlashLinkConnectionProgress.awaitingFirstFrameDetail(false, "桌面受限", "自建 TURN 中继")
                .equals("已通过中继连接，正在等待首帧…");
        assert FlashLinkConnectionProgress.awaitingFirstFrameDetail(true, "桌面受限", "自建 TURN 中继")
                .equals("桌面受限");

        // 3. Relay-only mode must NOT say "正在使用中继" before relay is actually selected.
        FlashLinkConnectionProgress relayOnly = new FlashLinkConnectionProgress(true);
        assert relayOnly.detailText().equals("正在查找电脑…");
        relayOnly.onMilestone("offer_accepted");
        assert relayOnly.detailText().equals("正在等待电脑应答…");
        relayOnly.onMilestone("answer_handed_to_bridge");
        assert relayOnly.stage() == FlashLinkConnectionProgress.Stage.CONNECTING_CHANNEL;
        assert !relayOnly.detailText().contains("中继");
        assert !relayOnly.relayConfirmed();

        relayOnly.onRouteSelected("relay");
        assert relayOnly.relayConfirmed();
        assert relayOnly.stage() == FlashLinkConnectionProgress.Stage.VERIFYING_HOST;
        assert relayOnly.detailText().equals("正在使用中继验证电脑…");

        System.out.println("Android connection progress checks passed");
    }
}
