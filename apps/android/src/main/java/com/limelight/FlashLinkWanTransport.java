// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.nio.charset.StandardCharsets;
import java.util.HashSet;
import java.util.Locale;
import java.util.Set;

/** Session-level attributes covered by the paired WAN/2 SDP signature. */
final class FlashLinkWanTransport {
    static final int MAX_SDP = 32 * 1024;
    private static final String NAME = "a=x-flashlink-transport";
    private static final String BRIDGE = "bridge-v1";

    private FlashLinkWanTransport() {}

    // Older coordinators answer immediately with 204. Check early while the
    // host is likely preparing its answer, then return to the old interval.
    static int answerPauseMillis(int emptyReads) {
        switch (emptyReads) {
            case 1: return 150;
            case 2: return 350;
            case 3: return 650;
            default: return 1150;
        }
    }

    enum Selection {
        NEGOTIATED("none"), LEGACY("legacy_peer"), LOCAL_BRIDGE_ONLY("quic_unavailable");

        final String fallback;
        Selection(String fallback) { this.fallback = fallback; }

        String readyEvent(String route) {
            return readyEvent(route, null);
        }

        String readyEvent(String route, String reason) {
            String path;
            switch (route) {
                case "relay": path = "personal_turn"; break;
                case "direct": case "ipv4": case "ipv6": path = "ice_direct"; break;
                default: throw new IllegalArgumentException("Unknown bridge route");
            }
            return "bridge_ready path=" + path + " transport=" + BRIDGE + " fallback="
                    + (reason == null ? fallback : reason);
        }
    }

    static String offer(String localSdp, boolean personalTurn) {
        String sdp = FlashLinkWanProbe.offer(localSdp, personalTurn);
        if (attribute(sdp) != null) throw new IllegalArgumentException("Unexpected local transport");
        // Old libdatachannel can echo unknown media attributes into the answer.
        int start = sdp.indexOf("\nm=application ") + 1;
        if (start == 0) throw new IllegalArgumentException("Missing data channel");
        String offer = sdp.substring(0, start) + NAME + ":1 offer " + BRIDGE + "\r\n" + sdp.substring(start);
        if (offer.getBytes(StandardCharsets.UTF_8).length > MAX_SDP)
            throw new IllegalArgumentException("Transport offer too large");
        return offer;
    }

    // Call only after authenticating the exact answer and checking its session.
    // Absence is allowed for old hosts. An invalid selection must never be retried as legacy.
    static Selection selection(String offerHash, String answer) {
        String value = attribute(answer);
        if (value == null) return Selection.LEGACY;
        String[] fields = value.split(" ", -1);
        if (fields.length != 5 || !"1".equals(fields[0]) || !"answer".equals(fields[1])
                || !("selected=" + BRIDGE).equals(fields[3])
                || !("offer-sha256=" + offerHash).equals(fields[4])) {
            throw new IllegalArgumentException("Invalid transport selection");
        }
        Set<String> capabilities = new HashSet<>();
        for (String name : fields[2].split(",", -1)) {
            if (capabilities.size() >= 8 || !name.matches("[a-z0-9-]{1,32}") || !capabilities.add(name))
                throw new IllegalArgumentException("Invalid transport capabilities");
        }
        if (!capabilities.contains(BRIDGE)) throw new IllegalArgumentException("No common transport");
        return capabilities.contains("quic-v2") ? Selection.LOCAL_BRIDGE_ONLY : Selection.NEGOTIATED;
    }

    private static String attribute(String sdp) {
        if (sdp.getBytes(StandardCharsets.UTF_8).length > MAX_SDP || sdp.indexOf('\0') >= 0
                || !(sdp.startsWith("v=0\r\n") || sdp.startsWith("v=0\n")))
            throw new IllegalArgumentException("Invalid SDP");
        boolean media = false;
        String value = null;
        for (String line : sdp.split("\r?\n")) {
            if (line.indexOf('\r') >= 0 || line.toLowerCase(Locale.ROOT).contains("flashlink-quic/"))
                throw new IllegalArgumentException("Invalid or mixed SDP");
            String trimmed = line.trim();
            if (trimmed.regionMatches(true, 0, "m=", 0, 2)) {
                if (media || !trimmed.regionMatches(true, 0, "m=application ", 0, "m=application ".length()))
                    throw new IllegalArgumentException("Invalid media");
                media = true;
            }
            if (!trimmed.regionMatches(true, 0, NAME, 0, NAME.length())) continue;
            if (media || value != null || !line.startsWith(NAME + ":"))
                throw new IllegalArgumentException("Invalid transport attribute");
            value = line.substring(NAME.length() + 1);
        }
        if (!media) throw new IllegalArgumentException("Missing data channel");
        return value;
    }
}
