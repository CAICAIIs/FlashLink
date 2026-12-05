// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.util.Set;

public final class FlashLinkWanProbeTest {
    public static void main(String[] args) {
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
        assert FlashLinkWanProbe.failureMessage(Set.of("remote_applied","ice_failed","relay_service_configured")).contains("中转");
        assert FlashLinkWanProbe.routeLabel("relay").contains("中转");
        assert FlashLinkWanProbe.routeLabel("ipv6").equals("IPv6 直连");
        assert FlashLinkWanProbe.routeLabel("ipv4").equals("IPv4 直连");
        assert !FlashLinkWanProbe.routeLabel("unrecognized").contains("直连");
        assert FlashLinkWanProbe.offer("sdp\r\n", true, false).equals("sdp\r\na=x-flashlink-relay:1\r\n");
        assert FlashLinkWanProbe.offer("sdp", true, true).endsWith("\r\na=x-flashlink-client-turn:1\r\n");
        assert FlashLinkWanProbe.offer("sdp", false, true).equals("sdp");
        assert FlashLinkWanProbe.relayStartKbps("relay", false, 1500) == 1500;
        assert FlashLinkWanProbe.relayStartKbps("relay", true, 1500) == 0;
        assert FlashLinkWanProbe.relayStartKbps("ipv6", false, 1500) == 0;
        assert FlashLinkWanProbe.relayStartKbps("relay", false, 499) == 0;
        assert FlashLinkWanProbe.relayStartKbps("relay", false, "1500") == 0;
    }
}
