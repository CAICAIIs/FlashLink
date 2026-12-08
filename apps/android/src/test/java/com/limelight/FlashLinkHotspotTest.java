// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.util.Collections;
import java.util.Set;

public final class FlashLinkHotspotTest {
    public static void main(String[] args) throws Exception {
        Inet4Address apIp = v4("192.168.180.1");
        Inet4Address apBroadcast = v4("192.168.180.255");
        Inet4Address macIp = v4("192.168.180.152");
        Inet4Address otherIp = v4("192.168.181.152");

        // Subnet matching
        assert FlashLinkHotspot.inSubnet(apIp, (short) 24, macIp);
        assert !FlashLinkHotspot.inSubnet(apIp, (short) 24, otherIp);
        assert FlashLinkHotspot.inSubnet(v4("10.0.0.1"), (short) 8, v4("10.255.0.5"));
        assert FlashLinkHotspot.inSubnet(v4("172.20.10.1"), (short) 28, v4("172.20.10.14"));
        assert !FlashLinkHotspot.inSubnet(v4("172.20.10.1"), (short) 28, v4("172.20.10.17"));
        assert !FlashLinkHotspot.inSubnet(apIp, (short) 0, macIp);
        assert !FlashLinkHotspot.inSubnet(apIp, (short) 33, macIp);

        // Typical Android hotspot / USB tethering interfaces are accepted
        for (String name : new String[]{"ap0", "wlan1", "swlan0", "ap_br_wlan2", "rndis0", "ncm0", "usb0"}) {
            assert FlashLinkHotspot.isLocalCandidate(
                    name, true, false, false, false, apIp, (short) 24, apBroadcast, Collections.emptySet())
                    : "Expected hotspot interface to be accepted: " + name;
        }

        // Cellular, VPN, loopback, and excluded interfaces are rejected
        for (String name : new String[]{"lo", "rmnet_data0", "ccmni0", "tun0", "ppp0", "v4-rmnet_data0", "dummy0", ""}) {
            assert !FlashLinkHotspot.isLocalCandidate(
                    name, true, false, false, false, apIp, (short) 24, apBroadcast, Collections.emptySet())
                    : "Expected non-hotspot interface to be rejected: " + name;
        }

        // Explicitly excluded ConnectivityManager non-LAN interfaces are rejected
        Set<String> excluded = Collections.singleton("wlan1");
        assert !FlashLinkHotspot.isLocalCandidate(
                "wlan1", true, false, false, false, apIp, (short) 24, apBroadcast, excluded);

        // Non-private, link-local, down, point-to-point, or invalid broadcast addresses are rejected
        assert !FlashLinkHotspot.isLocalCandidate(
                "ap0", false, false, false, false, apIp, (short) 24, apBroadcast, Collections.emptySet());
        assert !FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, true, false, apIp, (short) 24, apBroadcast, Collections.emptySet());
        assert !FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, false, false, v4("8.8.8.8"), (short) 24, v4("8.8.8.255"), Collections.emptySet());
        assert !FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, false, false, v4("169.254.1.1"), (short) 16, v4("169.254.255.255"), Collections.emptySet());
        assert !FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, false, false, apIp, (short) 31, apBroadcast, Collections.emptySet());

        // Null reported broadcast is derived from local IP + prefix length for ROMs that omit it
        assert FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, false, false, apIp, (short) 24, null, Collections.emptySet());
        assert apBroadcast.equals(FlashLinkHotspot.resolveBroadcast(apIp, (short) 24, null));
        assert v4("172.20.10.15").equals(
                FlashLinkHotspot.resolveBroadcast(v4("172.20.10.1"), (short) 28, null));
        assert FlashLinkHotspot.resolveBroadcast(apIp, (short) 31, null) == null;
    }

    private static Inet4Address v4(String ip) throws Exception {
        return (Inet4Address) InetAddress.getByName(ip);
    }
}
