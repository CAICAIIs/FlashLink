// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.URI;
import java.security.cert.CertificateException;
import java.util.Set;
import javax.net.ssl.SSLException;

final class FlashLinkWanProbe {
    private FlashLinkWanProbe() {}

    static String routeLabel(String route) {
        switch (route) {
            case "relay": return "自建 TURN 中继";
            case "ipv6": return "IPv6 直连";
            case "ipv4": return "IPv4 直连";
            case "direct": return "P2P 直连";
            default: return "跨网连接";
        }
    }

    static boolean tryKnownAddresses(boolean retryWithIce, FlashLinkTurn turn) {
        return FlashLinkSession.tryAddresses(retryWithIce, turn != null && turn.relayOnly);
    }

    // A previous endpoint only ranks current candidates. Never resurrect a deleted override.
    static int addressPriority(String host, int port, boolean local, String previous, boolean manual) {
        boolean recent = (host + ":" + port).equals(previous);
        java.net.Inet4Address v4 = FlashLinkHotspot.parseIpv4(host);
        boolean privateV4 = v4 != null && (v4.isSiteLocalAddress() || v4.isLinkLocalAddress());
        return FlashLinkSession.addressPriority(local, recent, manual, privateV4);
    }

    // The HTTP client and control socket may wrap a failed TLS handshake in an IOException.
    static boolean identityFailure(Throwable failure) {
        for (Throwable cause = failure; cause != null; cause = cause.getCause()) {
            if (cause instanceof SSLException || cause instanceof CertificateException
                    || cause instanceof java.security.SignatureException) return true;
        }
        return false;
    }

    static boolean authorizationRejected(int status) {
        return status == 401 || status == 403;
    }

    // Read the status before tearing down the tunnel: close() loses the peer's reason.
    static int quicFailure(String stats) {
        String state = FlashLinkQuicExperiment.safeStats(stats).split(" ", 2)[0];
        switch (state) {
            case "state=revoked": return FlashLinkSession.AUTH_REVOKED;
            case "state=identity": return FlashLinkSession.IDENTITY_CHANGED;
            case "state=ready": return 0;
            case "state=network":
            case "state=timeout": return FlashLinkSession.NETWORK_ERROR;
            default: return FlashLinkSession.SETUP_ERROR;
        }
    }

    // A paired host response is distinct from a coordinator or pairing-code rejection.
    static void checkPairedHttp(int status) throws PeerRejected {
        if (authorizationRejected(status)) throw new PeerRejected(FlashLinkSession.AUTH_REVOKED);
    }

    static int preparationKind(Throwable failure, boolean httpError, int tunnelFailure) {
        if (identityFailure(failure)) return FlashLinkSession.IDENTITY_CHANGED;
        if (failure instanceof PeerRejected) return ((PeerRejected) failure).kind;
        if (tunnelFailure == FlashLinkSession.IDENTITY_CHANGED || tunnelFailure == FlashLinkSession.AUTH_REVOKED)
            return tunnelFailure;
        if (failure instanceof java.io.IOException && !httpError
                && tunnelFailure != FlashLinkSession.SETUP_ERROR)
            return FlashLinkSession.NETWORK_ERROR;
        return FlashLinkSession.SETUP_ERROR;
    }

    static void checkQuicPeer(String status) throws PeerRejected {
        int kind = quicFailure(status);
        if (kind == FlashLinkSession.AUTH_REVOKED || kind == FlashLinkSession.IDENTITY_CHANGED)
            throw new PeerRejected(kind);
    }

    static final class PeerRejected extends Exception {
        final int kind;
        PeerRejected(int kind) { this.kind = kind; }
    }

    static String pathFallback(boolean retryWithIce, FlashLinkTurn turn) {
        if (turn != null && turn.relayOnly) return "path_fallback=none";
        return retryWithIce ? "path_fallback=public_stream_unreachable" : "path_fallback=known_unavailable";
    }

    static boolean allowsRoute(String route, FlashLinkTurn turn) {
        if ("relay".equals(route)) return turn != null;
        boolean direct = "direct".equals(route) || "ipv4".equals(route) || "ipv6".equals(route);
        return direct && (turn == null || !turn.relayOnly);
    }

    static String offer(String sdp, boolean usingPersonalTurn) {
        if (!usingPersonalTurn) return sdp;
        return sdp + (sdp.endsWith("\n") ? "" : "\r\n") + "a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n";
    }

    // Only the phone has a personal TURN allocation. An answer containing a relay
    // address would let a legacy host send traffic through its own relay.
    static boolean hasRelayCandidate(String sdp) {
        String prefix = "a=candidate:";
        for (String raw : sdp.split("\n")) {
            String line = raw.trim();
            if (!line.regionMatches(true, 0, prefix, 0, prefix.length())) continue;
            String[] fields = line.split("\\s+", 9);
            if (fields.length >= 8 && "relay".equalsIgnoreCase(fields[7])) return true;
        }
        return false;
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

    static URI stunUri(String value) {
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
        if (events.contains("relay_required") && !(events.contains("ice_connected") || events.contains("ice_completed"))
                && (!events.contains("offer_collected") || events.contains("ice_failed") || events.contains("peer_failed")
                    || events.contains("negotiation_timeout") || events.contains("CHANNEL_timeout"))) {
            return "已设为始终使用自建中继，此次未能通过它连接。请检查 TURN 地址、凭据、UDP 监听端口和中继端口段。";
        }
        if (!events.contains("offer_collected") && events.contains("host_online") && events.contains("relay_custom_configured"))
            return "手机未能收集连接地址。请检查自建 TURN 的地址、凭据和 UDP 网络。";
        if (events.contains("remote_rejected"))
            return "电脑应答已通过验签，但手机的连接引擎无法应用其中的连接信息。";
        if (!events.contains("remote_applied") || !(events.contains("ice_failed")
                || events.contains("negotiation_timeout") || events.contains("CHANNEL_timeout"))) return null;
        if (events.contains("ice_connected") || events.contains("ice_completed"))
            return "两端已找到可用的网络路径，但串流通道未能打开。请重试或复制最近跨网诊断。";
        if (events.contains("relay_custom_configured"))
            return "未能建立跨网通道。请检查自建 TURN 的地址、用户名和密码，并确认服务器已放行 UDP 监听端口和中继端口段。";
        if (events.contains("relay_custom_unsupported"))
            return "直连未成功。请更新电脑端和协调服务，以使用已配置的自建 TURN 中继。";
        String next = "可更换网络重试，或在「高级连接设置」配置「自建 TURN 中继」。";
        if (events.contains("ice_peer_request_received") || events.contains("ice_pair_response_received"))
            return "手机收到了电脑的探测回应，但未能建立直连。" + next;
        if (events.contains("ice_peer_check_send_failed") && !events.contains("ice_peer_check_sent"))
            return "手机发送直连探测时发生网络错误。" + next;
        return "未能建立 P2P 直连，手机没有收到电脑的有效探测或回应。" + next;
    }
}
