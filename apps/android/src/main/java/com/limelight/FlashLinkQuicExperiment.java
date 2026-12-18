// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;

/** A debug-only, per-pair override. The coordinator cannot provide or change this endpoint. */
final class FlashLinkQuicExperiment {
    final InetSocketAddress endpoint; // null forces the existing ICE bridge for comparison

    private FlashLinkQuicExperiment(InetSocketAddress endpoint) {
        this.endpoint = endpoint;
    }

    static FlashLinkQuicExperiment load(File files, boolean debug, String pairedPin, FlashLinkTurn turn)
            throws IOException {
        if (!debug || pairedPin == null || !pairedPin.matches("[0-9a-f]{64}")
                || !FlashLinkWanProbe.allowsRoute("direct", turn)) return null;
        File file = new File(files, "wan-test-" + pairedPin + ".txt");
        if (!file.exists()) return null;
        byte[] bytes = new byte[128];
        int size = 0;
        try (FileInputStream input = new FileInputStream(file)) {
            int n;
            while ((n = input.read(bytes, size, bytes.length - size)) > 0) {
                size += n;
                if (size == bytes.length) throw new IOException("Oversized WAN test configuration");
            }
        }
        String line = new String(bytes, 0, size, StandardCharsets.US_ASCII).replaceFirst("\\r?\\n\\z", "");
        if (line.equals("bridge-v1")) return new FlashLinkQuicExperiment(null);
        if (!line.startsWith("quic-v2 ")) throw new IOException("Unsupported WAN test configuration");
        String value = line.substring("quic-v2 ".length());
        int separator = value.lastIndexOf(':');
        if (separator <= 0 || !value.substring(separator + 1).matches("[1-9][0-9]{0,4}"))
            throw new IOException("Missing QUIC port");
        String literal = value.substring(0, separator);
        // Never submit a name to the resolver. The round trip also excludes mapped and scoped IPs.
        InetAddress ip = literal.matches("\\[[a-f0-9:]*:[a-f0-9:]*\\]")
                ? InetAddress.getByName(literal.substring(1, literal.length() - 1))
                : FlashLinkHotspot.parseIpv4(literal);
        if (ip == null) throw new IOException("Missing numeric QUIC address");
        InetSocketAddress endpoint = new InetSocketAddress(ip, Integer.parseInt(value.substring(separator + 1)));
        if (!value.equals(FlashLinkQuicDescription.endpoint(endpoint))) throw new IOException("Invalid QUIC endpoint");
        return new FlashLinkQuicExperiment(endpoint);
    }

    String selection() {
        return endpoint == null ? "bridge-v1" : "quic-v2 " + FlashLinkQuicDescription.endpoint(endpoint);
    }

    static String safeStats(String raw) {
        return raw != null && raw.matches("state=(ready|connecting|closed|revoked|cancelled|identity|binding|"
                + "protocol|timeout|network|unknown|local)( video_rx=[0-9]{1,20} audio_rx=[0-9]{1,20}"
                + " control_tx=[0-9]{1,20} control_rx=[0-9]{1,20} video_bytes=[0-9]{1,20})?")
                ? raw : "state=unknown";
    }

    // Retry only ordinary network interruptions, always within the same pinned scope.
    static boolean terminal(String stats) {
        String state = stats.split(" ", 2)[0];
        return !state.equals("state=ready") && !state.equals("state=network") && !state.equals("state=timeout");
    }
}
