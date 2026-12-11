// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.RouteInfo;

import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.Socket;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;

final class FlashLinkDiscovery {
    private static final int PORT = 47980;
    private static final long SCAN_TIMEOUT_MS = 1500L;

    static final String KEY_INTERFACE = "interface";
    static final String KEY_LOCAL_ADDRESS = "localAddress";
    static final String KEY_TRANSPORT = "transport";
    static final String TRANSPORT_HOTSPOT = "hotspot";
    static final String TRANSPORT_LAN = "lan";

    private static final FlashLinkHotspot.RouteCache RECENT_ROUTES = new FlashLinkHotspot.RouteCache();

    /** Live OS socket binding resolved from a discovered interface route. */
    static final class RouteBinding {
        private final Network network;
        private final Inet4Address localAddress;

        private RouteBinding(Network network, Inet4Address localAddress) {
            this.network = network;
            this.localAddress = localAddress;
        }

        static RouteBinding forNetwork(Network network) {
            return network == null ? null : new RouteBinding(network, null);
        }

        static RouteBinding forLocalAddress(Inet4Address localAddress) {
            return localAddress == null ? null : new RouteBinding(null, localAddress);
        }

        void bind(Socket socket) throws IOException {
            if (network != null) {
                network.bindSocket(socket);
            } else if (localAddress != null) {
                socket.bind(new InetSocketAddress(localAddress, 0));
            }
        }
    }

    static FlashLinkHotspot.LocalRoute routeFor(String id, String hostIp) {
        return RECENT_ROUTES.get(id, hostIp);
    }

    static FlashLinkHotspot.LocalRoute routeFromMap(Map<String, String> entry) {
        if (entry == null) return null;
        return FlashLinkHotspot.parseRoute(
                entry.get(KEY_INTERFACE),
                entry.get(KEY_LOCAL_ADDRESS),
                TRANSPORT_HOTSPOT.equals(entry.get(KEY_TRANSPORT)));
    }

    static RouteBinding resolveBinding(Context context, FlashLinkHotspot.LocalRoute route, String targetHost) {
        if (context == null || route == null || targetHost == null) return null;
        Inet4Address target = FlashLinkHotspot.parseIpv4(targetHost);
        if (target == null) return null;
        ConnectivityManager cm = (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        if (!route.hotspot) {
            if (cm == null) return null;
            for (Network network : lanNetworks(cm)) {
                LinkProperties link = cm.getLinkProperties(network);
                if (link == null || !route.interfaceName.equals(link.getInterfaceName())) continue;
                if (!hasIpv4Address(link, route.localAddress)) continue;
                if (matchesLanTarget(link, target)) {
                    return RouteBinding.forNetwork(network);
                }
            }
            return null;
        }
        Set<String> excluded = allManagedInterfaceNames(cm);
        for (FlashLinkHotspot.InterfaceTarget iface : FlashLinkHotspot.localInterfaces(excluded)) {
            if (route.interfaceName.equals(iface.name)
                    && route.localAddress.equals(iface.local.getHostAddress())
                    && FlashLinkHotspot.inSubnet(iface.local, iface.prefixLength, target)) {
                return RouteBinding.forLocalAddress(iface.local);
            }
        }
        return null;
    }

    static boolean onLocalLink(Context context, String host) {
        return onLocalLink(context, host, 47989, null);
    }

    static boolean onLocalLink(Context context, String host, int port, FlashLinkHotspot.LocalRoute route) {
        if (host == null || !android.util.Patterns.IP_ADDRESS.matcher(host).matches()) return false;
        ConnectivityManager cm = (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        if (cm == null) return false;
        InetAddress address;
        try {
            address = InetAddress.getByName(host);
        } catch (java.net.UnknownHostException ignored) {
            return false;
        }
        if (!(address instanceof Inet4Address)) {
            Network network = cm.getActiveNetwork();
            NetworkCapabilities caps = cm.getNetworkCapabilities(network);
            if (!isLanCapabilities(caps)) {
                return false;
            }
            LinkProperties link = cm.getLinkProperties(network);
            if (link == null) return false;
            for (RouteInfo routeInfo : link.getRoutes()) {
                InetAddress gateway = routeInfo.getGateway();
                if (!routeInfo.isDefaultRoute() && (gateway == null || gateway.isAnyLocalAddress())
                        && routeInfo.matches(address)) {
                    return true;
                }
            }
            return false;
        }

        Inet4Address v4 = (Inet4Address) address;
        List<FlashLinkHotspot.InterfaceTarget> candidates = activeLocalInterfaces(cm);
        Inet4Address routedLocal = FlashLinkHotspot.probeRouteLocalAddress(v4, port);
        return FlashLinkHotspot.confirmLocalRoute(v4, candidates, route, routedLocal);
    }

    static boolean matchesPairingRoute(Context context, String host, int port, FlashLinkHotspot.LocalRoute route) {
        if (route == null) return true;
        if (context == null || host == null) return false;
        Inet4Address v4 = FlashLinkHotspot.parseIpv4(host);
        if (v4 == null) return false;
        ConnectivityManager cm = (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        List<FlashLinkHotspot.InterfaceTarget> candidates = activeLocalInterfaces(cm);
        Inet4Address routedLocal = FlashLinkHotspot.probeRouteLocalAddress(v4, port);
        return FlashLinkHotspot.confirmPairingRoute(v4, candidates, route, routedLocal);
    }

    static List<Map<String, String>> scan(Context context) throws IOException {
        return scan(context, null, null);
    }

    static List<Map<String, String>> scan(Context context, String address) throws IOException {
        return scan(context, address, null);
    }

    static List<Map<String, String>> scan(Context context, String address, String expectedId) throws IOException {
        InetAddress target = null;
        if (address != null) {
            if (address.contains(":") || !android.util.Patterns.IP_ADDRESS.matcher(address).matches()) {
                throw new IllegalArgumentException("Expected an IPv4 address");
            }
            target = InetAddress.getByName(address);
            if (target.isLoopbackAddress() || target.isAnyLocalAddress() || target.isMulticastAddress()) {
                throw new IllegalArgumentException("Expected a LAN host address");
            }
        }
        ConnectivityManager cm = (ConnectivityManager) context.getSystemService(Context.CONNECTIVITY_SERVICE);
        Set<String> excluded = nonLanInterfaceNames(cm);
        Set<String> seenInterfaces = new HashSet<>();
        List<FlashLinkHotspot.DiscoveryProbe> probes = new ArrayList<>();
        IOException prepError = null;

        if (cm != null) {
            for (Network network : lanNetworks(cm)) {
                LinkProperties link = cm.getLinkProperties(network);
                if (link == null || link.getInterfaceName() == null) continue;
                String ifaceName = link.getInterfaceName();
                excluded.add(ifaceName);
                if (!seenInterfaces.add(ifaceName)) continue;

                Inet4Address local = localIpv4ForLink(link, target instanceof Inet4Address ? (Inet4Address) target : null);
                FlashLinkHotspot.LocalRoute route = local == null
                        ? null
                        : new FlashLinkHotspot.LocalRoute(ifaceName, local.getHostAddress(), false);
                if (target == null) {
                    try {
                        Set<InetAddress> destinations = broadcastTargets(link);
                        probes.add(new UdpProbe(ifaceName, network, null, (short) 0, destinations, null, route));
                    } catch (IOException e) {
                        prepError = e;
                    }
                } else if (matchesLanTarget(link, target)) {
                    probes.add(new UdpProbe(ifaceName, network, null, (short) 0, Collections.singleton(target), target, route));
                }
            }
        }

        // Probe active phone hotspot / tethering IPv4 subnets in parallel with Wi-Fi / Ethernet.
        for (FlashLinkHotspot.InterfaceTarget iface : FlashLinkHotspot.localInterfaces(excluded)) {
            if (!seenInterfaces.add(iface.name + "/" + iface.local.getHostAddress())) continue;
            FlashLinkHotspot.LocalRoute route = new FlashLinkHotspot.LocalRoute(
                    iface.name, iface.local.getHostAddress(), true);
            if (target == null) {
                // Only send subnet-directed broadcast on hotspot sockets: limited broadcast
                // (255.255.255.255) on an unbound-network socket follows the default route.
                probes.add(new UdpProbe(iface.name, null, iface.local, iface.prefixLength,
                        Collections.singleton(iface.broadcast), null, route));
            } else if (target instanceof Inet4Address
                    && FlashLinkHotspot.inSubnet(iface.local, iface.prefixLength, (Inet4Address) target)) {
                probes.add(new UdpProbe(iface.name, null, iface.local, iface.prefixLength,
                        Collections.singleton(target), target, route));
            }
        }

        if (probes.isEmpty()) {
            if (prepError != null) throw prepError;
            throw new IOException("No Wi-Fi, hotspot, or Ethernet network");
        }

        List<Map<String, String>> results = FlashLinkHotspot.runParallelProbes(probes, SCAN_TIMEOUT_MS, expectedId);
        for (Map<String, String> pc : results) {
            String id = pc.get("id");
            String host = pc.get("host");
            FlashLinkHotspot.LocalRoute route = routeFromMap(pc);
            if (id != null && host != null && route != null) {
                int split = host.lastIndexOf(':');
                String hostIp = split > 0 ? host.substring(0, split) : host;
                RECENT_ROUTES.put(id, hostIp, route);
            }
        }
        return results;
    }

    private static boolean isLanCapabilities(NetworkCapabilities capabilities) {
        return capabilities != null
                && !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                && (capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
                || capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET));
    }

    private static List<Network> lanNetworks(ConnectivityManager cm) {
        Set<Network> ordered = new LinkedHashSet<>();
        Network active = cm.getActiveNetwork();
        if (active != null) ordered.add(active);
        Collections.addAll(ordered, cm.getAllNetworks());
        List<Network> lan = new ArrayList<>();
        for (Network network : ordered) {
            if (isLanCapabilities(cm.getNetworkCapabilities(network))) {
                lan.add(network);
            }
        }
        return lan;
    }

    private static List<FlashLinkHotspot.InterfaceTarget> activeLocalInterfaces(ConnectivityManager cm) {
        List<FlashLinkHotspot.InterfaceTarget> candidates = new ArrayList<>();
        Set<String> excluded = nonLanInterfaceNames(cm);
        if (cm != null) {
            for (Network network : lanNetworks(cm)) {
                LinkProperties link = cm.getLinkProperties(network);
                if (link == null || link.getInterfaceName() == null) continue;
                String ifaceName = link.getInterfaceName();
                excluded.add(ifaceName);
                for (LinkAddress la : link.getLinkAddresses()) {
                    if (la.getAddress() instanceof Inet4Address) {
                        Inet4Address v4 = (Inet4Address) la.getAddress();
                        short prefix = (short) la.getPrefixLength();
                        Inet4Address bcast = FlashLinkHotspot.resolveBroadcast(v4, prefix, null);
                        candidates.add(new FlashLinkHotspot.InterfaceTarget(ifaceName, v4, prefix, bcast, false));
                    }
                }
            }
        }
        candidates.addAll(FlashLinkHotspot.localInterfaces(excluded));
        return candidates;
    }

    private static Set<String> nonLanInterfaceNames(ConnectivityManager cm) {
        Set<String> excluded = new HashSet<>();
        if (cm == null) return excluded;
        for (Network network : cm.getAllNetworks()) {
            if (isLanCapabilities(cm.getNetworkCapabilities(network))) {
                continue;
            }
            LinkProperties link = cm.getLinkProperties(network);
            if (link != null && link.getInterfaceName() != null) {
                excluded.add(link.getInterfaceName());
            }
        }
        return excluded;
    }

    private static Set<String> allManagedInterfaceNames(ConnectivityManager cm) {
        Set<String> excluded = new HashSet<>();
        if (cm == null) return excluded;
        for (Network network : cm.getAllNetworks()) {
            LinkProperties link = cm.getLinkProperties(network);
            if (link != null && link.getInterfaceName() != null) {
                excluded.add(link.getInterfaceName());
            }
        }
        return excluded;
    }

    private static boolean hasIpv4Address(LinkProperties link, String expectedIpv4) {
        for (LinkAddress la : link.getLinkAddresses()) {
            if (la.getAddress() instanceof Inet4Address
                    && expectedIpv4.equals(la.getAddress().getHostAddress())) {
                return true;
            }
        }
        return false;
    }

    private static Inet4Address localIpv4ForLink(LinkProperties link, Inet4Address target) {
        Inet4Address fallback = null;
        for (LinkAddress la : link.getLinkAddresses()) {
            if (la.getAddress() instanceof Inet4Address) {
                Inet4Address v4 = (Inet4Address) la.getAddress();
                if (target != null && FlashLinkHotspot.inSubnet(v4, (short) la.getPrefixLength(), target)) {
                    return v4;
                }
                if (fallback == null) fallback = v4;
            }
        }
        return fallback;
    }

    private static boolean matchesLanTarget(LinkProperties link, InetAddress target) {
        for (RouteInfo route : link.getRoutes()) {
            if (!route.isDefaultRoute() && route.matches(target)) {
                return true;
            }
        }
        if (target instanceof Inet4Address) {
            Inet4Address v4 = (Inet4Address) target;
            for (LinkAddress la : link.getLinkAddresses()) {
                if (la.getAddress() instanceof Inet4Address
                        && FlashLinkHotspot.inSubnet((Inet4Address) la.getAddress(), (short) la.getPrefixLength(), v4)) {
                    return true;
                }
            }
        }
        return false;
    }

    private static Set<InetAddress> broadcastTargets(LinkProperties link) throws IOException {
        Set<InetAddress> destinations = new LinkedHashSet<>();
        NetworkInterface nic = NetworkInterface.getByName(link.getInterfaceName());
        if (nic != null) {
            for (InterfaceAddress addr : nic.getInterfaceAddresses()) {
                InetAddress broadcast = addr.getBroadcast();
                if (broadcast instanceof Inet4Address && !broadcast.isAnyLocalAddress()) {
                    destinations.add(broadcast);
                }
            }
        }
        destinations.add(InetAddress.getByName("255.255.255.255"));
        // A Windows hotspot (and the Android emulator) may itself be the LAN gateway.
        for (RouteInfo route : link.getRoutes()) {
            if (route.isDefaultRoute() && route.getGateway() instanceof Inet4Address) {
                destinations.add(route.getGateway());
            }
        }
        return destinations;
    }

    private static final class UdpProbe implements FlashLinkHotspot.DiscoveryProbe {
        private final String label;
        private final Network network;
        private final Inet4Address bindAddress;
        private final short bindPrefixLength;
        private final Set<InetAddress> destinations;
        private final InetAddress target;
        private final FlashLinkHotspot.LocalRoute route;

        UdpProbe(String label, Network network, Inet4Address bindAddress, short bindPrefixLength,
                 Set<InetAddress> destinations, InetAddress target,
                 FlashLinkHotspot.LocalRoute route) {
            this.label = label;
            this.network = network;
            this.bindAddress = bindAddress;
            this.bindPrefixLength = bindPrefixLength;
            this.destinations = destinations;
            this.target = target;
            this.route = route;
        }

        @Override
        public String label() {
            return label;
        }

        @Override
        public void run(FlashLinkHotspot.ProbeContext ctx,
                        Map<String, Map<String, String>> found) throws IOException {
            if (ctx.isCancelled()) return;
            String nonce = UUID.randomUUID().toString().replace("-", "");
            byte[] request = ("FLASHLINK_DISCOVER/1 " + nonce + "\n").getBytes(StandardCharsets.US_ASCII);
            try (DatagramSocket socket = bindAddress != null
                    ? new DatagramSocket(new InetSocketAddress(bindAddress, 0))
                    : new DatagramSocket()) {
                ctx.register(socket);
                try {
                    if (ctx.isCancelled()) return;
                    if (network != null) network.bindSocket(socket);
                    socket.setBroadcast(target == null);
                    IOException sendError = null;
                    boolean sent = false;
                    for (InetAddress dest : destinations) {
                        try {
                            socket.send(new DatagramPacket(request, request.length, dest, PORT));
                            sent = true;
                        } catch (IOException e) {
                            sendError = e;
                        }
                    }
                    if (!sent && sendError != null) throw sendError;

                    byte[] buffer = new byte[512];
                    while (found.size() < 64 && !ctx.isCancelled()) {
                        long remaining = ctx.remainingMillis();
                        if (remaining <= 0) break;
                        socket.setSoTimeout((int) Math.min(remaining, Integer.MAX_VALUE));
                        DatagramPacket packet = new DatagramPacket(buffer, buffer.length);
                        try {
                            socket.receive(packet);
                        } catch (SocketTimeoutException e) {
                            break;
                        } catch (SocketException e) {
                            if (ctx.isCancelled()) break;
                            throw e;
                        }
                        if (!(packet.getAddress() instanceof Inet4Address) || packet.getPort() != PORT
                                || (target != null && !target.equals(packet.getAddress()))
                                || (bindAddress != null && bindPrefixLength > 0
                                && !FlashLinkHotspot.inSubnet(bindAddress, bindPrefixLength, (Inet4Address) packet.getAddress()))
                                || packet.getLength() >= buffer.length) continue;
                        String line = new String(buffer, 0, packet.getLength(), StandardCharsets.UTF_8);
                        if (!line.endsWith("\n")) continue;
                        String[] fields = line.substring(0, line.length() - 1).split(" ", 5);
                        if (fields.length != 5 || !fields[0].equals("FLASHLINK_HOST/1") || !fields[1].equals(nonce)
                                || !fields[2].matches("[0-9]{1,5}") || !fields[3].matches("[0-9a-f]{64}")) continue;
                        int port = Integer.parseInt(fields[2]);
                        String name = fields[4].trim();
                        if (port < 1032 || port > 65514 || name.isEmpty() || name.length() > 100
                                || fields[4].codePoints().anyMatch(c -> Character.isISOControl(c)
                                || Character.getType(c) == Character.FORMAT || c == 0xfffd)) continue;
                        if (ctx.expectedId != null && !ctx.expectedId.equals(fields[3])) {
                            continue;
                        }
                        Map<String, String> pc = new LinkedHashMap<>();
                        pc.put("id", fields[3]);
                        pc.put("name", name);
                        pc.put("host", packet.getAddress().getHostAddress() + ":" + port);
                        if (route != null) {
                            pc.put(KEY_INTERFACE, route.interfaceName);
                            pc.put(KEY_LOCAL_ADDRESS, route.localAddress);
                            pc.put(KEY_TRANSPORT, route.hotspot ? TRANSPORT_HOTSPOT : TRANSPORT_LAN);
                        }
                        found.putIfAbsent(fields[3], pc);
                        if (ctx.expectedId != null) {
                            ctx.cancelAll();
                            break;
                        }
                        if (target != null) {
                            // Unicast on this single interface received its reply; sibling interfaces
                            // keep running in parallel to catch overlapping subnets / ambiguity.
                            break;
                        }
                    }
                } finally {
                    ctx.unregister(socket);
                }
            }
        }
    }
}
