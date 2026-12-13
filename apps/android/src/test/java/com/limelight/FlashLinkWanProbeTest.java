// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.Set;

public final class FlashLinkWanProbeTest {
    private static void knownAddresses() {
        String recent = "192.168.1.8:47989";
        int previousLan = FlashLinkWanProbe.addressPriority("192.168.1.8", 47989, true, recent, false);
        int changedPort = FlashLinkWanProbe.addressPriority("192.168.1.8", 48000, true, recent, false);
        int hotspot = FlashLinkWanProbe.addressPriority("172.20.10.2", 47989, true, recent, false);
        int staleLan = FlashLinkWanProbe.addressPriority("192.168.1.8", 47989, false, recent, false);
        int manual = FlashLinkWanProbe.addressPriority("pc.test", 47989, false, recent, true);
        int ipv6 = FlashLinkWanProbe.addressPriority("2001:db8::1", 47989, false, recent, false);
        int vpn = FlashLinkWanProbe.addressPriority("10.2.3.4", 47989, false, recent, true);
        int recentPublic = FlashLinkWanProbe.addressPriority("2001:db8::1", 47989, false,
                "2001:db8::1:47989", false);
        assert previousLan < changedPort && previousLan < hotspot;
        assert hotspot < recentPublic && recentPublic < manual && manual < ipv6;
        assert ipv6 < staleLan && vpn == manual;
    }

    public static void main(String[] args) {
        knownAddresses();
        String primary = "stun:primary.example:3478";
        for (String valid : new String[]{"", "stun:other.example", "stun:192.0.2.2:3478", "stun:[2001:db8::2]:3478"}) {
            assert valid.equals(FlashLinkWanProbe.checkedAlternate(primary, valid));
        }
        for (String invalid : new String[]{primary, "stun:PRIMARY.example:3478", "stun:PRIMARY.example", "--test", "turn:relay.example",
                "stun:other.example/http", "stun:user@host", "stun:host?key", "stun:host#key",
                "stun: host", "stun:host:-1", "stun:host:0", "stun:host:", "stun:host:65536"}) {
            try {
                FlashLinkWanProbe.checkedAlternate(primary, invalid);
                throw new AssertionError(invalid);
            } catch (IllegalArgumentException expected) {}
        }
        assert FlashLinkWanProbe.failureMessage(Set.of("answer_verified", "ice_pair_check_failed")) == null;
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_rejected")).contains("无法应用");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied", "ice_failed")).contains("没有收到");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied", "ice_failed", "ice_peer_request_received")).contains("手机收到了");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied", "ice_failed", "ice_peer_check_send_failed")).contains("发送");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied","ice_failed","relay_custom_configured")).contains("自建");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied", "CHANNEL_timeout")).contains("自建 TURN 中继");
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied", "ice_connected", "CHANNEL_timeout")).contains("串流通道");
        assert FlashLinkWanProbe.routeLabel("relay").equals("自建 TURN 中继");
        assert FlashLinkWanProbe.routeLabel("ipv6").equals("IPv6 直连");
        assert FlashLinkWanProbe.routeLabel("ipv4").equals("IPv4 直连");
        assert !FlashLinkWanProbe.routeLabel("unrecognized").contains("直连");
        FlashLinkTurn required = FlashLinkTurn.fromInput("person.example", "u", "p", true);
        FlashLinkTurn optional = FlashLinkTurn.fromInput("person.example", "u", "p", false);
        assert FlashLinkWanProbe.tryKnownAddresses(false, null);
        assert FlashLinkWanProbe.tryKnownAddresses(false, optional);
        assert !FlashLinkWanProbe.tryKnownAddresses(false, required);
        assert !FlashLinkWanProbe.tryKnownAddresses(true, optional);
        assert FlashLinkWanProbe.pathFallback(false, null).equals("path_fallback=known_unavailable");
        assert FlashLinkWanProbe.pathFallback(true, optional).equals("path_fallback=public_stream_unreachable");
        assert FlashLinkWanProbe.pathFallback(false, required).equals("path_fallback=none");
        assert FlashLinkWanProbe.pathFallback(true, required).equals("path_fallback=none");
        assert !FlashLinkWanProbe.identityFailure(new java.net.SocketTimeoutException());
        assert FlashLinkWanProbe.identityFailure(new javax.net.ssl.SSLHandshakeException("rejected"));
        assert FlashLinkWanProbe.identityFailure(new java.io.IOException(new java.security.cert.CertificateException()));
        assert FlashLinkWanProbe.identityFailure(new java.io.IOException(new java.security.SignatureException()));
        assert FlashLinkWanProbe.identityFailure(new java.io.IOException(new javax.net.ssl.SSLPeerUnverifiedException("pin")));
        for (String direct : new String[]{"direct", "ipv4", "ipv6"}) {
            assert FlashLinkWanProbe.allowsRoute(direct, null);
            assert FlashLinkWanProbe.allowsRoute(direct, optional);
            assert !FlashLinkWanProbe.allowsRoute(direct, required);
        }
        assert FlashLinkWanProbe.allowsRoute("relay", required);
        assert FlashLinkWanProbe.allowsRoute("relay", optional);
        assert !FlashLinkWanProbe.allowsRoute("relay", null);
        assert !FlashLinkWanProbe.allowsRoute("", required);
        assert FlashLinkWanProbe.failureMessage(Set.of("relay_required", "host_online")).contains("始终使用自建中继");
        String sdp = "a=candidate:1 1 UDP 10 192.0.2.1 12345 typ host\r\n";
        assert FlashLinkWanProbe.offer(sdp, false).equals(sdp);
        assert FlashLinkWanProbe.offer(sdp, true).equals(sdp + "a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n");
        assert !FlashLinkWanProbe.hasRelayCandidate(sdp);
        assert FlashLinkWanProbe.hasRelayCandidate(sdp + "a=candidate:2 1 UDP 20 192.0.2.2 7777 typ relay\r\n");
        assert FlashLinkWanProbe.hasRelayCandidate("  A=CANDIDATE:2 1 UDP 20 192.0.2.2 7777 typ\tRELAY raddr 192.0.2.3");
    }
}
