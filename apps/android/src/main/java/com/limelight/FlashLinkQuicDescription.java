// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.util.HashSet;
import java.util.Set;

/** Direct UDP uses an explicitly saved address. ICE uses the authenticated native agent only. */
final class FlashLinkQuicDescription {
    static final String OFFER = "FlashLink-QUIC/1 offer quic-v2 direct";
    private static final String CAPABILITY = "paired-transport-v2";
    private static final String ICE_CAPABILITY = "paired-quic-ice-v1";

    private FlashLinkQuicDescription() {}

    static boolean eligible(boolean enabled, boolean signerReady, FlashLinkTurn turn, InetSocketAddress known) {
        return enabled && signerReady && known != null && FlashLinkWanProbe.allowsRoute("direct", turn);
    }

    static boolean supports(Object protocol, Object[] capabilities, boolean ice) {
        if (!Integer.valueOf(2).equals(protocol) || capabilities.length > 64)
            throw new IllegalArgumentException("Invalid signaling protocol");
        Set<String> seen = new HashSet<>();
        for (Object name : capabilities) {
            if (!(name instanceof String) || !((String) name).matches("[a-z0-9-]{1,64}") || !seen.add((String) name))
                throw new IllegalArgumentException("Invalid signaling capability");
        }
        return seen.contains(ice ? ICE_CAPABILITY : CAPABILITY);
    }

    // A missing flag is an older host. JSON null and strings are invalid.
    static boolean hostSupports(Object flag, Object base) {
        if (!(base instanceof Integer) || (Integer) base < 1032 || (Integer) base > 65514
                || (flag != null && !(flag instanceof Boolean)))
            throw new IllegalArgumentException("Invalid host location");
        return Boolean.TRUE.equals(flag);
    }

    static String endpoint(InetSocketAddress known) {
        InetAddress ip = known.getAddress();
        if (ip == null || ip.isAnyLocalAddress() || ip.isMulticastAddress() || known.getPort() == 0
                || "255.255.255.255".equals(ip.getHostAddress()))
            throw new IllegalArgumentException("Invalid paired endpoint");
        String address = ip instanceof Inet6Address ? "[" + ipv6((Inet6Address) ip) + "]" : ip.getHostAddress();
        return address + ":" + known.getPort();
    }

    // Java's getHostAddress() may expand all eight groups. Match Rust SocketAddr's
    // shortest form, compressing the first longest run of at least two zero groups.
    private static String ipv6(Inet6Address address) {
        byte[] bytes = address.getAddress();
        int[] words = new int[8];
        int start = -1, length = 1, run = 0;
        for (int i = 0; i < words.length; i++) {
            words[i] = (bytes[2 * i] & 255) << 8 | (bytes[2 * i + 1] & 255);
            run = words[i] == 0 ? run + 1 : 0;
            if (run > length) {
                length = run;
                start = i + 1 - run;
            }
        }
        if (address.getScopeId() != 0 || (start == 0 && length == 5 && words[5] == 0xffff))
            throw new IllegalArgumentException("Scoped or mapped address");
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < words.length; i++) {
            if (i == start) {
                out.append("::");
                i += length - 1;
            } else {
                if (i > 0 && i != start + length) out.append(':');
                out.append(Integer.toHexString(words[i]));
            }
        }
        return out.toString();
    }

    // Called only after WAN/2 verification against the pinned host and the current session.
    static void checkAnswer(String answer, String offerHash, String endpoint, int base) {
        String expected = "FlashLink-QUIC/1 answer quic-v2 direct " + offerHash + " " + endpoint + " " + base;
        if (!expected.equals(answer)) throw new IllegalArgumentException("Mismatched signed QUIC answer");
    }

    // Check the signed transcript binding here. Native code parses the complete
    // description and checks the nominated pair before starting QUIC.
    static void checkIceAnswer(String answer, String offerHash, int base) {
        String header = "FlashLink-QUIC/1 answer quic-v2 ice-udp " + offerHash + " " + base + "\r\n";
        if (!answer.startsWith(header) || answer.length() == header.length())
            throw new IllegalArgumentException("Mismatched signed QUIC ICE answer");
    }
}
