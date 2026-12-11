// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.Closeable;
import java.io.IOException;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

public final class FlashLinkHotspotTest {
    public static void main(String[] args) throws Exception {
        testSubnetAndInterfaceFiltering();
        testRouteParsingAndCache();
        testConfirmLocalRoute();
        testConfirmPairingRoute();
        testParallelSharedDeadlineAndMultiInterfaceDiscovery();
        testManualIpAmbiguityAcrossOverlappingInterfaces();
        testTargetedPairingIgnoresWrongFingerprintAndCancelsSiblings();
        testPartialProbeFailureStillReturnsOtherInterface();
    }

    private static void testSubnetAndInterfaceFiltering() throws Exception {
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
        for (String name : new String[]{
                "lo", "rmnet_data0", "r_rmnet_data0", "ccmni0", "seth_lte0", "epdg0", "iwlan0",
                "tun0", "wg0", "utun0", "tailscale0", "ppp0", "v4-rmnet_data0", "dummy0", ""
        }) {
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

        // Null, 0.0.0.0, or out-of-subnet reported broadcast is derived from local IP + prefix length
        assert FlashLinkHotspot.isLocalCandidate(
                "ap0", true, false, false, false, apIp, (short) 24, null, Collections.emptySet());
        assert apBroadcast.equals(FlashLinkHotspot.resolveBroadcast(apIp, (short) 24, null));
        assert apBroadcast.equals(FlashLinkHotspot.resolveBroadcast(apIp, (short) 24, v4("0.0.0.0")));
        assert apBroadcast.equals(FlashLinkHotspot.resolveBroadcast(apIp, (short) 24, v4("255.255.255.255")));
        assert apBroadcast.equals(FlashLinkHotspot.resolveBroadcast(apIp, (short) 24, v4("192.168.181.255")));
        assert v4("172.20.10.15").equals(
                FlashLinkHotspot.resolveBroadcast(v4("172.20.10.1"), (short) 28, null));
        assert FlashLinkHotspot.resolveBroadcast(apIp, (short) 31, null) == null;
    }

    private static void testRouteParsingAndCache() {
        assert FlashLinkHotspot.parseIpv4("192.168.43.1") != null;
        assert FlashLinkHotspot.parseIpv4("256.0.0.1") == null;
        assert FlashLinkHotspot.parseIpv4("example.com") == null;
        assert FlashLinkHotspot.parseIpv4("192.168.1") == null;

        assert FlashLinkHotspot.parseRoute("", "192.168.43.1", true) == null;
        assert FlashLinkHotspot.parseRoute("ap0", "127.0.0.1", true) == null;
        assert FlashLinkHotspot.parseRoute("ap0", "0.0.0.0", true) == null;

        FlashLinkHotspot.LocalRoute wifi = FlashLinkHotspot.parseRoute("wlan0", "192.168.43.25", false);
        FlashLinkHotspot.LocalRoute hotspot = FlashLinkHotspot.parseRoute("ap0", "192.168.43.1", true);
        assert wifi != null && !wifi.hotspot;
        assert hotspot != null && hotspot.hotspot;

        // Same host IP on two different devices resolves to each device's own interface
        FlashLinkHotspot.RouteCache cache = new FlashLinkHotspot.RouteCache();
        String idA = repeat('a', 64);
        String idB = repeat('b', 64);
        cache.put(idA, "192.168.43.10", wifi);
        cache.put(idB, "192.168.43.10", hotspot);
        assert wifi.equals(cache.get(idA, "192.168.43.10"));
        assert hotspot.equals(cache.get(idB, "192.168.43.10"));
        assert cache.get(idA, "192.168.43.11") == null;
    }

    private static void testConfirmLocalRoute() throws Exception {
        // Non-overlapping Wi-Fi + Hotspot
        FlashLinkHotspot.InterfaceTarget wifi = new FlashLinkHotspot.InterfaceTarget(
                "wlan0", v4("192.168.1.25"), (short) 24, v4("192.168.1.255"), false);
        FlashLinkHotspot.InterfaceTarget hotspot = new FlashLinkHotspot.InterfaceTarget(
                "ap0", v4("192.168.180.1"), (short) 24, v4("192.168.180.255"), true);
        List<FlashLinkHotspot.InterfaceTarget> disjoint = Arrays.asList(wifi, hotspot);

        FlashLinkHotspot.LocalRoute wifiRoute = new FlashLinkHotspot.LocalRoute("wlan0", "192.168.1.25", false);
        FlashLinkHotspot.LocalRoute hotspotRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.180.1", true);

        assert FlashLinkHotspot.confirmLocalRoute(v4("192.168.1.100"), disjoint, wifiRoute, v4("192.168.1.25"));
        assert FlashLinkHotspot.confirmLocalRoute(v4("192.168.180.152"), disjoint, hotspotRoute, v4("192.168.180.1"));
        // VPN or wrong egress route rejects local-link fast path
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.180.152"), disjoint, hotspotRoute, v4("10.8.0.2"));
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.180.152"), disjoint, null, v4("10.8.0.2"));
        // Cached address (expected == null) on unambiguous hotspot succeeds when OS routes via ap0
        assert FlashLinkHotspot.confirmLocalRoute(v4("192.168.180.152"), disjoint, null, v4("192.168.180.1"));
        // Public IP is never local
        assert !FlashLinkHotspot.confirmLocalRoute(v4("203.0.113.5"), disjoint, null, v4("192.168.1.25"));

        // Overlapping Wi-Fi + Hotspot on 192.168.43.0/24
        FlashLinkHotspot.InterfaceTarget wifiOverlap = new FlashLinkHotspot.InterfaceTarget(
                "wlan0", v4("192.168.43.25"), (short) 24, v4("192.168.43.255"), false);
        FlashLinkHotspot.InterfaceTarget apOverlap = new FlashLinkHotspot.InterfaceTarget(
                "ap0", v4("192.168.43.1"), (short) 24, v4("192.168.43.255"), true);
        List<FlashLinkHotspot.InterfaceTarget> overlap = Arrays.asList(wifiOverlap, apOverlap);
        FlashLinkHotspot.LocalRoute wifiOverlapRoute = new FlashLinkHotspot.LocalRoute("wlan0", "192.168.43.25", false);
        FlashLinkHotspot.LocalRoute apOverlapRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.43.1", true);

        // Confirmed when OS egress matches discovered hotspot interface
        assert FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, apOverlapRoute, v4("192.168.43.1"));
        // Rejected when OS routes to Wi-Fi while host was discovered on hotspot (and vice versa)
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, apOverlapRoute, v4("192.168.43.25"));
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, wifiOverlapRoute, v4("192.168.43.1"));
        // Rejected when OS route cannot be probed and subnets overlap
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, apOverlapRoute, null);
        // Rejected when no discovered interface is available and subnets overlap
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, null, v4("192.168.43.1"));
        // Rejected when discovered route is stale (old local IP)
        FlashLinkHotspot.LocalRoute staleRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.43.99", true);
        assert !FlashLinkHotspot.confirmLocalRoute(v4("192.168.43.10"), overlap, staleRoute, v4("192.168.43.1"));
    }

    private static void testConfirmPairingRoute() throws Exception {
        FlashLinkHotspot.InterfaceTarget wifi = new FlashLinkHotspot.InterfaceTarget(
                "wlan0", v4("192.168.1.25"), (short) 24, v4("192.168.1.255"), false);
        FlashLinkHotspot.InterfaceTarget hotspot = new FlashLinkHotspot.InterfaceTarget(
                "ap0", v4("192.168.180.1"), (short) 24, v4("192.168.180.255"), true);
        List<FlashLinkHotspot.InterfaceTarget> disjoint = Arrays.asList(wifi, hotspot);
        FlashLinkHotspot.LocalRoute wifiRoute = new FlashLinkHotspot.LocalRoute("wlan0", "192.168.1.25", false);
        FlashLinkHotspot.LocalRoute hotspotRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.180.1", true);

        // Normal Wi-Fi, hotspot, and routed corporate LAN (target in 192.168.2.0/24 routed via wlan0)
        assert FlashLinkHotspot.confirmPairingRoute(v4("192.168.1.10"), disjoint, wifiRoute, v4("192.168.1.25"));
        assert FlashLinkHotspot.confirmPairingRoute(v4("192.168.180.152"), disjoint, hotspotRoute, v4("192.168.180.1"));
        assert FlashLinkHotspot.confirmPairingRoute(v4("192.168.2.10"), disjoint, wifiRoute, v4("192.168.1.25"));
        // VPN or cellular hijack rejects pairing before sending consent
        assert !FlashLinkHotspot.confirmPairingRoute(v4("192.168.180.152"), disjoint, hotspotRoute, v4("10.8.0.2"));
        assert !FlashLinkHotspot.confirmPairingRoute(v4("192.168.2.10"), disjoint, wifiRoute, v4("10.8.0.2"));

        // Overlapping Wi-Fi + hotspot on 192.168.43.0/24
        FlashLinkHotspot.InterfaceTarget wifiOverlap = new FlashLinkHotspot.InterfaceTarget(
                "wlan0", v4("192.168.43.25"), (short) 24, v4("192.168.43.255"), false);
        FlashLinkHotspot.InterfaceTarget apOverlap = new FlashLinkHotspot.InterfaceTarget(
                "ap0", v4("192.168.43.1"), (short) 24, v4("192.168.43.255"), true);
        List<FlashLinkHotspot.InterfaceTarget> overlap = Arrays.asList(wifiOverlap, apOverlap);
        FlashLinkHotspot.LocalRoute wifiOverlapRoute = new FlashLinkHotspot.LocalRoute("wlan0", "192.168.43.25", false);
        FlashLinkHotspot.LocalRoute apOverlapRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.43.1", true);

        assert FlashLinkHotspot.confirmPairingRoute(v4("192.168.43.10"), overlap, apOverlapRoute, v4("192.168.43.1"));
        assert !FlashLinkHotspot.confirmPairingRoute(v4("192.168.43.10"), overlap, wifiOverlapRoute, v4("192.168.43.1"));
        assert !FlashLinkHotspot.confirmPairingRoute(v4("192.168.43.10"), overlap, apOverlapRoute, null);
        // Stale route on active subnet is rejected even if routedLocal happens to match
        FlashLinkHotspot.LocalRoute staleRoute = new FlashLinkHotspot.LocalRoute("ap0", "192.168.43.99", true);
        assert !FlashLinkHotspot.confirmPairingRoute(v4("192.168.43.10"), overlap, staleRoute, v4("192.168.43.99"));
    }

    private static void testParallelSharedDeadlineAndMultiInterfaceDiscovery() throws Exception {
        String idA = repeat('1', 64);
        String idB = repeat('2', 64);
        FlashLinkHotspot.DiscoveryProbe wifiProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "wlan0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                sleepQuietly(15);
                found.put(idA, entry(idA, "WiFi-PC", "192.168.1.10:47989", "wlan0", "192.168.1.25", "lan"));
                waitUntilDeadline(ctx);
            }
        };
        FlashLinkHotspot.DiscoveryProbe hotspotProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "ap0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                sleepQuietly(60);
                found.put(idB, entry(idB, "Hotspot-PC", "192.168.180.152:47989", "ap0", "192.168.180.1", "hotspot"));
                // Also test deduplication when the same fingerprint appears on a second interface
                found.put(idA, entry(idA, "WiFi-PC-Dup", "192.168.180.10:47989", "ap0", "192.168.180.1", "hotspot"));
                waitUntilDeadline(ctx);
            }
        };

        long started = System.nanoTime();
        List<Map<String, String>> results = FlashLinkHotspot.runParallelProbes(
                Arrays.asList(wifiProbe, hotspotProbe), 220, null);
        long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - started);

        // Two probes share one 220ms deadline rather than running serially (~440ms)
        assert elapsedMs < 380 : "Expected parallel shared deadline, got " + elapsedMs + "ms";
        assert results.size() == 2 : "Expected both Wi-Fi and Hotspot hosts, got " + results.size();
        assert idA.equals(results.get(0).get("id")) && "wlan0".equals(results.get(0).get("interface"));
        assert idB.equals(results.get(1).get("id")) && "ap0".equals(results.get(1).get("interface"));
    }

    private static void testManualIpAmbiguityAcrossOverlappingInterfaces() throws Exception {
        String idA = repeat('a', 64);
        String idB = repeat('b', 64);
        FlashLinkHotspot.DiscoveryProbe wifiProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "wlan0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                sleepQuietly(5);
                found.put(idA, entry(idA, "PC-A", "192.168.43.10:47989", "wlan0", "192.168.43.25", "lan"));
            }
        };
        FlashLinkHotspot.DiscoveryProbe hotspotProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "ap0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                sleepQuietly(40);
                found.put(idB, entry(idB, "PC-B", "192.168.43.10:47989", "ap0", "192.168.43.1", "hotspot"));
            }
        };

        // Without expectedId, both overlapping interfaces finish and return both distinct devices
        List<Map<String, String>> results = FlashLinkHotspot.runParallelProbes(
                Arrays.asList(wifiProbe, hotspotProbe), 1500, null);
        assert results.size() == 2 : "Expected 2 ambiguous devices, got " + results.size();
        assert idA.equals(results.get(0).get("id"));
        assert idB.equals(results.get(1).get("id"));
    }

    private static void testTargetedPairingIgnoresWrongFingerprintAndCancelsSiblings() throws Exception {
        String idA = repeat('a', 64);
        String idB = repeat('b', 64);
        AtomicBoolean wifiCancelled = new AtomicBoolean(false);
        CountDownLatch wifiClosedLatch = new CountDownLatch(1);

        FlashLinkHotspot.DiscoveryProbe wifiProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "wlan0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                Closeable handle = () -> {
                    wifiCancelled.set(true);
                    wifiClosedLatch.countDown();
                };
                ctx.register(handle);
                try {
                    // PC-A replies first on Wi-Fi, but does not match expectedId (idB) -> ignored
                    sleepQuietly(5);
                    if (ctx.expectedId == null || ctx.expectedId.equals(idA)) {
                        found.put(idA, entry(idA, "PC-A", "192.168.43.10:47989", "wlan0", "192.168.43.25", "lan"));
                    }
                    long remaining = ctx.remainingMillis();
                    if (remaining > 0 && !ctx.isCancelled()) {
                        wifiClosedLatch.await(remaining, TimeUnit.MILLISECONDS);
                    }
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                } finally {
                    ctx.unregister(handle);
                }
            }
        };

        FlashLinkHotspot.DiscoveryProbe hotspotProbe = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "ap0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                sleepQuietly(35);
                if (ctx.expectedId == null || ctx.expectedId.equals(idB)) {
                    found.put(idB, entry(idB, "PC-B", "192.168.43.10:47989", "ap0", "192.168.43.1", "hotspot"));
                    if (ctx.expectedId != null) ctx.cancelAll();
                }
            }
        };

        long started = System.nanoTime();
        List<Map<String, String>> results = FlashLinkHotspot.runParallelProbes(
                Arrays.asList(wifiProbe, hotspotProbe), 1500, idB);
        long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - started);

        assert results.size() == 1 : "Expected only matched target PC-B, got " + results.size();
        assert idB.equals(results.get(0).get("id"));
        assert "ap0".equals(results.get(0).get("interface"));
        assert wifiCancelled.get() : "Expected sibling Wi-Fi probe to be cancelled upon expectedId match";
        assert elapsedMs < 500 : "Expected early exit on expectedId match, took " + elapsedMs + "ms";
    }

    private static void testPartialProbeFailureStillReturnsOtherInterface() throws Exception {
        String idB = repeat('c', 64);
        FlashLinkHotspot.DiscoveryProbe brokenWifi = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "wlan0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) throws IOException {
                throw new IOException("simulated Wi-Fi send failure");
            }
        };
        FlashLinkHotspot.DiscoveryProbe workingHotspot = new FlashLinkHotspot.DiscoveryProbe() {
            @Override public String label() { return "ap0"; }
            @Override public void run(FlashLinkHotspot.ProbeContext ctx, Map<String, Map<String, String>> found) {
                found.put(idB, entry(idB, "Hotspot-PC", "192.168.180.152:47989", "ap0", "192.168.180.1", "hotspot"));
            }
        };

        List<Map<String, String>> results = FlashLinkHotspot.runParallelProbes(
                Arrays.asList(brokenWifi, workingHotspot), 200, null);
        assert results.size() == 1 && idB.equals(results.get(0).get("id"));

        boolean threw = false;
        try {
            FlashLinkHotspot.runParallelProbes(Collections.singletonList(brokenWifi), 200, null);
        } catch (IOException expected) {
            threw = true;
        }
        assert threw : "Expected IOException when every probe fails";
    }

    private static Map<String, String> entry(String id, String name, String host,
                                             String iface, String local, String transport) {
        Map<String, String> map = new LinkedHashMap<>();
        map.put("id", id);
        map.put("name", name);
        map.put("host", host);
        map.put("interface", iface);
        map.put("localAddress", local);
        map.put("transport", transport);
        return map;
    }

    private static void waitUntilDeadline(FlashLinkHotspot.ProbeContext ctx) {
        while (!ctx.isCancelled()) {
            long remaining = ctx.remainingMillis();
            if (remaining <= 0) break;
            sleepQuietly(Math.min(remaining, 25));
        }
    }

    private static void sleepQuietly(long millis) {
        try {
            Thread.sleep(millis);
        } catch (InterruptedException ignored) {
            Thread.currentThread().interrupt();
        }
    }

    private static String repeat(char c, int count) {
        char[] chars = new char[count];
        Arrays.fill(chars, c);
        return new String(chars);
    }

    private static Inet4Address v4(String ip) throws Exception {
        return (Inet4Address) InetAddress.getByName(ip);
    }
}
