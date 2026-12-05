// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.URI;
import java.util.Set;

final class FlashLinkWanProbe {
    private FlashLinkWanProbe() {}

    static String routeLabel(String route) {
        switch (route) {
            case "relay": return "服务器中转（TURN）";
            case "ipv6": return "IPv6 直连";
            case "ipv4": return "IPv4 直连";
            case "direct": return "P2P 直连";
            default: return "跨网连接";
        }
    }

    static String offer(String sdp, boolean peerSupportsRelay, boolean custom) {
        if (!peerSupportsRelay) return sdp;
        return sdp + (sdp.endsWith("\n") ? "" : "\r\n") + "a=x-flashlink-relay:1\r\n"
                + (custom ? "a=x-flashlink-client-turn:1\r\n" : "");
    }

    static int relayStartKbps(String route, boolean custom, Object suggestion) {
        if (!"relay".equals(route) || custom || !(suggestion instanceof Integer)) return 0;
        int kbps = (Integer) suggestion;
        return FlashLinkLiveSetting.Kind.BITRATE.valid(kbps) ? kbps : 0;
    }

    /** Only an explicitly configured STUN destination can be passed to the bridge. */
    static String checkedAlternate(String primary, String value) {
        if (value.isEmpty()) return "";
        URI first = stunUri(primary), second = stunUri(value);
        int firstPort = first.getPort() < 0 ? 3478 : first.getPort();
        int secondPort = second.getPort() < 0 ? 3478 : second.getPort();
        if (first.getHost().equalsIgnoreCase(second.getHost()) && firstPort == secondPort) {
            throw new IllegalArgumentException("Duplicate STUN endpoint");
        }
        return value;
    }

    private static URI stunUri(String value) {
        if (!value.startsWith("stun:") || value.endsWith(":")) throw new IllegalArgumentException("Invalid STUN endpoint");
        URI uri = URI.create("stun://" + value.substring(5));
        if (uri.getHost() == null || uri.getRawUserInfo() != null || uri.getRawQuery() != null
                || uri.getRawFragment() != null || !uri.getRawPath().isEmpty() || value.contains("%")
                || uri.getPort() == 0 || uri.getPort() > 65535) {
            throw new IllegalArgumentException("Invalid STUN endpoint");
        }
        return uri;
    }

    /** Describe only the milestones observed on this phone in this signed session. */
    static String failureMessage(Set<String> events) {
        if (!events.contains("offer_collected") && events.contains("host_online")) {
            if (events.contains("relay_custom_configured"))
                return "手机未能收集连接地址。请检查自建 TURN 的地址、凭据和 UDP 网络，或恢复默认中转。";
            if (events.contains("relay_service_configured"))
                return "手机已获取中转配置，但未能收集连接地址。请检查 UDP 网络和中转服务的可用配额。";
        }
        if (events.contains("remote_rejected"))
            return "电脑应答已通过验签，但手机的连接引擎无法应用其中的连接信息。";
        if (!events.contains("remote_applied") || !events.contains("ice_failed")) return null;
        if (events.contains("relay_custom_configured"))
            return "未能建立跨网通道。请检查自建 TURN 的地址、凭据及 UDP 可达性，或在高级连接设置中恢复默认中转。";
        if (events.contains("relay_service_configured"))
            return "未能建立跨网通道。请检查两端网络能否使用 UDP，并复制诊断查看直连和中转候选。";
        if (events.contains("relay_unsupported"))
            return "未能建立直连。当前协调服务或电脑版本未提供中转，请确认服务和两端 FlashLink 均已更新。";
        if (events.contains("relay_custom_unreadable"))
            return "本机无法读取自建 TURN 凭据，直连也未成功。请在高级连接设置中重新保存凭据或恢复默认中转。";
        if (events.contains("relay_custom_unsupported"))
            return "直连未成功。请更新协调服务和电脑端以启用自建 TURN，或在高级连接设置中恢复默认中转。";
        if (events.contains("relay_service_invalid") || events.contains("relay_no_local_credentials"))
            return "未能建立跨网通道。本次手机未获得可用的中转配置，请检查协调服务或在高级连接设置中配置自建 TURN。";
        if (events.contains("ice_peer_request_received") || events.contains("ice_pair_response_received"))
            return "手机收到了电脑的直连探测或回应，但未能建立可用的直连路径。";
        if (events.contains("ice_peer_check_send_failed") && !events.contains("ice_peer_check_sent"))
            return "手机已验证电脑应答，但发送直连探测时发生网络错误。";
        return "电脑应答已验证。手机在直连探测结束前没有收到电脑的有效探测或回应。";
    }
}
