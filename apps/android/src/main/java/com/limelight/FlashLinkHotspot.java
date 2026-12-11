// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.Closeable;
import java.io.IOException;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.SocketException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Enumeration;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

/** Pure Java helpers for hotspot/LAN subnet routing, route verification, and parallel discovery. */
final class FlashLinkHotspot {
    private static final String[] EXCLUDED_PREFIXES = {
            "rmnet", "r_rmnet", "ccmni", "pdp", "wwan", "ril", "seth_lte",
            "epdg", "iwlan", "tun", "tap", "wg", "utun", "tailscale",
            "ppp", "dummy", "v4-", "clat", "ipsec", "sit", "gre", "ip6tnl"
    };

    static final class InterfaceTarget {
        final String name;
        final Inet4Address local;
        final short prefixLength;
        final Inet4Address broadcast;
        final boolean hotspot;

        InterfaceTarget(String name, Inet4Address local, short prefixLength, Inet4Address broadcast) {
            this(name, local, prefixLength, broadcast, true);
        }

        InterfaceTarget(String name, Inet4Address local, short prefixLength,
                        Inet4Address broadcast, boolean hotspot) {
            this.name = name;
            this.local = local;
            this.prefixLength = prefixLength;
            this.broadcast = broadcast;
            this.hotspot = hotspot;
        }
    }

    /** Interface metadata recorded when a host is discovered on a local subnet. */
    static final class LocalRoute {
        final String interfaceName;
        final String localAddress;
        final boolean hotspot;

        LocalRoute(String interfaceName, String localAddress, boolean hotspot) {
            this.interfaceName = interfaceName;
            this.localAddress = localAddress;
            this.hotspot = hotspot;
        }

        Inet4Address localInet4() {
            return parseIpv4(localAddress);
        }

        @Override
        public boolean equals(Object other) {
            if (this == other) return true;
            if (!(other instanceof LocalRoute)) return false;
            LocalRoute that = (LocalRoute) other;
            return hotspot == that.hotspot
                    && Objects.equals(interfaceName, that.interfaceName)
                    && Objects.equals(localAddress, that.localAddress);
        }

        @Override
        public int hashCode() {
            return Objects.hash(interfaceName, localAddress, hotspot);
        }
    }

    /** Bounded in-memory cache mapping (device fingerprint, host IP) to its discovered interface. */
    static final class RouteCache {
        private static final int MAX_ENTRIES = 64;
        private final Map<String, LocalRoute> entries = new LinkedHashMap<String, LocalRoute>(16, 0.75f, true) {
            @Override
            protected boolean removeEldestEntry(Map.Entry<String, LocalRoute> eldest) {
                return size() > MAX_ENTRIES;
            }
        };

        synchronized void put(String deviceId, String hostIp, LocalRoute route) {
            if (deviceId == null || deviceId.isEmpty() || hostIp == null || hostIp.isEmpty() || route == null) {
                return;
            }
            entries.put(key(deviceId, hostIp), route);
        }

        synchronized LocalRoute get(String deviceId, String hostIp) {
            if (deviceId == null || deviceId.isEmpty() || hostIp == null || hostIp.isEmpty()) {
                return null;
            }
            return entries.get(key(deviceId, hostIp));
        }

        synchronized void clear() {
            entries.clear();
        }

        private static String key(String deviceId, String hostIp) {
            return deviceId + "\n" + hostIp;
        }
    }

    static final class ProbeContext {
        final long deadlineNanos;
        final String expectedId;
        private final AtomicBoolean cancelled = new AtomicBoolean(false);
        private final CopyOnWriteArrayList<Closeable> closeables = new CopyOnWriteArrayList<>();

        ProbeContext(long deadlineNanos, String expectedId) {
            this.deadlineNanos = deadlineNanos;
            this.expectedId = expectedId;
        }

        long remainingMillis() {
            long remainingNanos = deadlineNanos - System.nanoTime();
            if (remainingNanos <= 0L) return 0L;
            return (remainingNanos + 999_999L) / 1_000_000L;
        }

        boolean isCancelled() {
            return cancelled.get();
        }

        void register(Closeable resource) {
            if (resource == null) return;
            closeables.add(resource);
            if (cancelled.get()) {
                closeQuietly(resource);
            }
        }

        void unregister(Closeable resource) {
            closeables.remove(resource);
        }

        void cancelAll() {
            if (cancelled.compareAndSet(false, true)) {
                for (Closeable resource : closeables) {
                    closeQuietly(resource);
                }
            }
        }

        private static void closeQuietly(Closeable resource) {
            try {
                resource.close();
            } catch (IOException ignored) { }
        }
    }

    interface DiscoveryProbe {
        String label();
        void run(ProbeContext ctx, Map<String, Map<String, String>> localFound) throws IOException;
    }

    static List<Map<String, String>> runParallelProbes(List<DiscoveryProbe> probes,
                                                       long timeoutMillis,
                                                       String expectedId) throws IOException {
        if (probes.isEmpty()) {
            throw new IOException("No Wi-Fi, hotspot, or Ethernet network");
        }
        long deadlineNanos = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(Math.max(1L, timeoutMillis));
        ProbeContext ctx = new ProbeContext(deadlineNanos, expectedId);
        int count = probes.size();
        @SuppressWarnings("unchecked")
        Map<String, Map<String, String>>[] perProbe = new Map[count];
        boolean[] succeeded = new boolean[count];
        IOException[] errors = new IOException[count];

        if (count == 1) {
            perProbe[0] = new LinkedHashMap<>();
            try {
                probes.get(0).run(ctx, perProbe[0]);
                succeeded[0] = true;
            } catch (IOException e) {
                errors[0] = e;
            }
        } else {
            Thread[] workers = new Thread[count];
            for (int i = 0; i < count; i++) {
                final int index = i;
                final DiscoveryProbe probe = probes.get(i);
                perProbe[i] = new LinkedHashMap<>();
                Thread worker = new Thread(() -> {
                    try {
                        probe.run(ctx, perProbe[index]);
                        succeeded[index] = true;
                    } catch (IOException e) {
                        if (ctx.isCancelled()) {
                            succeeded[index] = true;
                        } else {
                            errors[index] = e;
                        }
                    }
                }, "FlashLink discovery " + probe.label());
                worker.setDaemon(true);
                workers[i] = worker;
                worker.start();
            }
            boolean interrupted = false;
            for (Thread worker : workers) {
                while (worker.isAlive()) {
                    try {
                        worker.join();
                    } catch (InterruptedException e) {
                        interrupted = true;
                        ctx.cancelAll();
                    }
                }
            }
            if (interrupted) {
                Thread.currentThread().interrupt();
            }
        }

        Map<String, Map<String, String>> merged = new LinkedHashMap<>();
        boolean anySucceeded = false;
        IOException lastError = null;
        for (int i = 0; i < count; i++) {
            if (succeeded[i]) anySucceeded = true;
            if (errors[i] != null) lastError = errors[i];
            if (perProbe[i] != null) {
                for (Map.Entry<String, Map<String, String>> entry : perProbe[i].entrySet()) {
                    merged.putIfAbsent(entry.getKey(), entry.getValue());
                }
            }
        }
        if (!merged.isEmpty() || anySucceeded) {
            return new ArrayList<>(merged.values());
        }
        if (lastError != null) throw lastError;
        throw new IOException("No Wi-Fi, hotspot, or Ethernet network");
    }

    static LocalRoute parseRoute(String interfaceName, String localAddress, boolean hotspot) {
        if (interfaceName == null || interfaceName.trim().isEmpty()) return null;
        Inet4Address v4 = parseIpv4(localAddress);
        if (v4 == null || v4.isLoopbackAddress() || v4.isAnyLocalAddress() || v4.isMulticastAddress()) {
            return null;
        }
        return new LocalRoute(interfaceName.trim(), v4.getHostAddress(), hotspot);
    }

    static Inet4Address parseIpv4(String value) {
        if (value == null) return null;
        String[] parts = value.trim().split("\\.", -1);
        if (parts.length != 4) return null;
        byte[] bytes = new byte[4];
        for (int i = 0; i < 4; i++) {
            String part = parts[i];
            if (part.isEmpty() || part.length() > 3) return null;
            int octet = 0;
            for (int j = 0; j < part.length(); j++) {
                char c = part.charAt(j);
                if (c < '0' || c > '9') return null;
                octet = octet * 10 + (c - '0');
            }
            if (octet > 255) return null;
            bytes[i] = (byte) octet;
        }
        try {
            InetAddress address = InetAddress.getByAddress(bytes);
            return address instanceof Inet4Address ? (Inet4Address) address : null;
        } catch (java.net.UnknownHostException ignored) {
            return null;
        }
    }

    /**
     * Ask the OS routing table which local IPv4 address an unbound socket would use for target.
     * Connecting a UDP socket performs a synchronous kernel route lookup without sending a packet.
     */
    static Inet4Address probeRouteLocalAddress(InetAddress target, int port) {
        if (!(target instanceof Inet4Address)) return null;
        int probePort = (port > 0 && port <= 65535) ? port : 47989;
        try (DatagramSocket probe = new DatagramSocket()) {
            probe.connect(target, probePort);
            InetAddress local = probe.getLocalAddress();
            if (local instanceof Inet4Address && !local.isAnyLocalAddress() && !local.isLoopbackAddress()) {
                return (Inet4Address) local;
            }
        } catch (Exception ignored) { }
        return null;
    }

    /**
     * Confirm that target is on an active local subnet AND that unbound OS routing agrees with
     * the discovered interface (or is unambiguous when no discovered route is supplied).
     * Returns false whenever overlapping subnets or a route mismatch cannot be disambiguated,
     * allowing callers to fall back to authenticated verification and WAN fallback.
     */
    static boolean confirmLocalRoute(Inet4Address target,
                                     List<InterfaceTarget> candidates,
                                     LocalRoute expected,
                                     Inet4Address routedLocal) {
        if (target == null || candidates == null || candidates.isEmpty()) return false;
        List<InterfaceTarget> matching = new ArrayList<>();
        for (InterfaceTarget candidate : candidates) {
            if (candidate != null && inSubnet(candidate.local, candidate.prefixLength, target)) {
                matching.add(candidate);
            }
        }
        if (matching.isEmpty()) return false;

        if (expected != null) {
            InterfaceTarget expectedCandidate = null;
            for (InterfaceTarget candidate : matching) {
                if (candidate.hotspot == expected.hotspot
                        && candidate.name.equals(expected.interfaceName)
                        && candidate.local.getHostAddress().equals(expected.localAddress)) {
                    expectedCandidate = candidate;
                    break;
                }
            }
            if (expectedCandidate == null) return false;
            if (routedLocal != null) {
                return routedLocal.equals(expectedCandidate.local);
            }
            return matching.size() == 1;
        }

        if (matching.size() > 1) {
            // Multiple active local interfaces share this subnet and no discovery interface
            // was provided; do not guess which link an unbound socket will hit.
            return false;
        }
        InterfaceTarget only = matching.get(0);
        if (routedLocal != null) {
            return routedLocal.equals(only.local);
        }
        return !only.hotspot;
    }

    /**
     * Confirm that unbound OS routing during first-time pairing agrees with the interface that
     * answered discovery, so consent (bound) and NvHTTP/streaming (unbound) reach the same peer.
     * Supports routed LAN targets whose subnet is not directly attached as long as OS egress matches.
     */
    static boolean confirmPairingRoute(Inet4Address target,
                                       List<InterfaceTarget> candidates,
                                       LocalRoute expected,
                                       Inet4Address routedLocal) {
        if (expected == null) return true;
        if (target == null) return false;
        List<InterfaceTarget> matching = new ArrayList<>();
        boolean expectedInMatching = false;
        if (candidates != null) {
            for (InterfaceTarget candidate : candidates) {
                if (candidate != null && inSubnet(candidate.local, candidate.prefixLength, target)) {
                    matching.add(candidate);
                    if (candidate.hotspot == expected.hotspot
                            && candidate.name.equals(expected.interfaceName)
                            && candidate.local.getHostAddress().equals(expected.localAddress)) {
                        expectedInMatching = true;
                    }
                }
            }
        }
        if (!matching.isEmpty() && !expectedInMatching) {
            return false;
        }
        if (routedLocal != null) {
            return routedLocal.getHostAddress().equals(expected.localAddress);
        }
        return matching.size() <= 1;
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
        if (reported instanceof Inet4Address && !reported.equals(local)
                && !reported.isAnyLocalAddress() && !reported.isLoopbackAddress()
                && !reported.isMulticastAddress()
                && inSubnet(local, prefixLength, (Inet4Address) reported)) {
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
                            results.add(new InterfaceTarget(name, v4, prefix, bcast, true));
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
