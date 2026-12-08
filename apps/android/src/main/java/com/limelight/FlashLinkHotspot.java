// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Enumeration;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/** Pure Java helpers for identifying local hotspot/tethering IPv4 subnets on Android. */
final class FlashLinkHotspot {
    private static final String[] EXCLUDED_PREFIXES = {
            "rmnet", "ccmni", "pdp", "wwan", "ril",
            "tun", "tap", "ppp", "dummy", "v4-", "clat",
            "ipsec", "sit", "gre", "ip6tnl"
    };

    static final class InterfaceTarget {
        final String name;
        final Inet4Address local;
        final short prefixLength;
        final Inet4Address broadcast;

        InterfaceTarget(String name, Inet4Address local, short prefixLength, Inet4Address broadcast) {
            this.name = name;
            this.local = local;
            this.prefixLength = prefixLength;
            this.broadcast = broadcast;
        }
    }

    static boolean isExcludedName(String name) {
        if (name == null || name.isEmpty()) return true;
        String lower = name.toLowerCase(Locale.ROOT);
        if (lower.equals("lo") || lower.startsWith("lo:")) return true;
        for (String prefix : EXCLUDED_PREFIXES) {
            if (lower.startsWith(prefix)) return true;
        }
        return false;
    }

    static Inet4Address resolveBroadcast(Inet4Address local, short prefixLength, InetAddress reported) {
        if (local == null || prefixLength < 1 || prefixLength > 30) return null;
        if (reported instanceof Inet4Address && !reported.equals(local)) {
            return (Inet4Address) reported;
        }
        int mask = ~0 << (32 - prefixLength);
        int broadcast = (ipv4ToInt(local) & mask) | ~mask;
        byte[] bytes = new byte[]{
                (byte) ((broadcast >>> 24) & 0xff),
                (byte) ((broadcast >>> 16) & 0xff),
                (byte) ((broadcast >>> 8) & 0xff),
                (byte) (broadcast & 0xff)
        };
        try {
            InetAddress computed = InetAddress.getByAddress(bytes);
            if (computed instanceof Inet4Address && !computed.equals(local)) {
                return (Inet4Address) computed;
            }
        } catch (java.net.UnknownHostException ignored) { }
        return null;
    }

    static boolean isLocalCandidate(String name, boolean up, boolean loopback,
                                    boolean pointToPoint, boolean virtual,
                                    InetAddress address, short prefixLength,
                                    InetAddress broadcast, Set<String> excludedInterfaces) {
        if (!up || loopback || pointToPoint || virtual) return false;
        if (isExcludedName(name)) return false;
        if (excludedInterfaces != null && excludedInterfaces.contains(name)) return false;
        if (!(address instanceof Inet4Address)) return false;
        if (!address.isSiteLocalAddress() || address.isLoopbackAddress()
                || address.isAnyLocalAddress() || address.isLinkLocalAddress()
                || address.isMulticastAddress()) {
            return false;
        }
        return resolveBroadcast((Inet4Address) address, prefixLength, broadcast) != null;
    }

    static boolean inSubnet(Inet4Address local, short prefixLength, Inet4Address target) {
        if (local == null || target == null || prefixLength < 1 || prefixLength > 32) return false;
        int mask = prefixLength == 32 ? -1 : (~0 << (32 - prefixLength));
        return (ipv4ToInt(local) & mask) == (ipv4ToInt(target) & mask);
    }

    static List<InterfaceTarget> localInterfaces(Set<String> excludedInterfaces) {
        List<InterfaceTarget> results = new ArrayList<>();
        Enumeration<NetworkInterface> interfaces;
        try {
            interfaces = NetworkInterface.getNetworkInterfaces();
        } catch (SocketException e) {
            return results;
        }
        if (interfaces == null) return results;
        for (NetworkInterface nic : Collections.list(interfaces)) {
            try {
                boolean up = nic.isUp();
                boolean loopback = nic.isLoopback();
                boolean pointToPoint = nic.isPointToPoint();
                boolean virtual = nic.isVirtual();
                String name = nic.getName();
                for (InterfaceAddress addr : nic.getInterfaceAddresses()) {
                    InetAddress ip = addr.getAddress();
                    InetAddress broadcast = addr.getBroadcast();
                    short prefix = addr.getNetworkPrefixLength();
                    if (isLocalCandidate(name, up, loopback, pointToPoint, virtual,
                            ip, prefix, broadcast, excludedInterfaces)) {
                        Inet4Address v4 = (Inet4Address) ip;
                        Inet4Address bcast = resolveBroadcast(v4, prefix, broadcast);
                        if (bcast != null) {
                            results.add(new InterfaceTarget(name, v4, prefix, bcast));
                        }
                    }
                }
            } catch (SocketException ignored) { }
        }
        return results;
    }

    static boolean matchesLocalSubnet(InetAddress target, Set<String> excludedInterfaces) {
        if (!(target instanceof Inet4Address)) return false;
        Inet4Address v4 = (Inet4Address) target;
        for (InterfaceTarget iface : localInterfaces(excludedInterfaces)) {
            if (inSubnet(iface.local, iface.prefixLength, v4)) return true;
        }
        return false;
    }

    private static int ipv4ToInt(Inet4Address address) {
        byte[] b = address.getAddress();
        return ((b[0] & 0xff) << 24)
                | ((b[1] & 0xff) << 16)
                | ((b[2] & 0xff) << 8)
                | (b[3] & 0xff);
    }
}
