// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Maps real connection milestones to user-facing progress text without guessing route outcomes. */
final class FlashLinkConnectionProgress {
    enum Stage {
        LOCATING("查找电脑"),
        GATHERING("收集手机连接地址"),
        WAITING_ANSWER("等待电脑应答"),
        TRYING_DIRECT("尝试直连"),
        CONNECTING_CHANNEL("建立加密通道"),
        USING_RELAY("正在使用中继"),
        VERIFYING_HOST("验证电脑连接");

        final String label;

        Stage(String label) {
            this.label = label;
        }
    }

    private final boolean relayOnly;
    private Stage stage = Stage.LOCATING;
    private boolean relayConfirmed;

    FlashLinkConnectionProgress(boolean relayOnly) {
        this.relayOnly = relayOnly;
    }

    synchronized Stage stage() {
        return stage;
    }

    synchronized boolean relayConfirmed() {
        return relayConfirmed;
    }

    synchronized String detailText() {
        if (stage == Stage.VERIFYING_HOST && relayConfirmed) return "正在使用中继验证电脑…";
        if (stage == Stage.USING_RELAY) return "正在使用中继建立连接…";
        return "正在" + stage.label + "…";
    }

    synchronized Stage onMilestone(String event) {
        if (event == null || stage == Stage.VERIFYING_HOST) return stage;
        switch (event) {
            case "locating":
                stage = Stage.LOCATING;
                break;
            case "host_online":
            case "offer_collected":
                stage = Stage.GATHERING;
                break;
            case "offer_accepted":
            case "answer_pending":
                stage = Stage.WAITING_ANSWER;
                break;
            case "answer_handed_to_bridge":
            case "ice_checking":
                if (!relayConfirmed) {
                    stage = relayOnly ? Stage.CONNECTING_CHANNEL : Stage.TRYING_DIRECT;
                }
                break;
            default:
                break;
        }
        return stage;
    }

    synchronized Stage onNativeConnected(String localType, String remoteType) {
        if (stage == Stage.VERIFYING_HOST) return stage;
        if ("relay".equals(localType) || "relay".equals(remoteType)) {
            relayConfirmed = true;
            stage = Stage.USING_RELAY;
        }
        return stage;
    }

    synchronized Stage onRouteSelected(String route) {
        relayConfirmed = "relay".equals(route);
        stage = Stage.VERIFYING_HOST;
        return stage;
    }

    static String preparingStreamDetail(boolean reconnecting, String routeLabel) {
        boolean relay = "自建 TURN 中继".equals(routeLabel);
        if (reconnecting) {
            return relay ? "正在使用中继恢复串流…" : "正在恢复串流…";
        }
        return relay ? "正在使用中继建立串流…" : "正在建立串流…";
    }

    static String awaitingFirstFrameDetail(boolean restricted, String restrictedText, String routeLabel) {
        if (restricted) return restrictedText;
        return "自建 TURN 中继".equals(routeLabel)
                ? "已通过中继连接，正在等待首帧…"
                : "已连接，正在等待首帧…";
    }
}
