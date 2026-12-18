// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashMap;

/** Per-pair local policy. Only debug builds accept a forced comparison. */
final class FlashLinkQuicExperiment {
    private enum Mode { AUTO, DIRECT, BRIDGE, ICE, TURN }

    final InetSocketAddress endpoint; // only direct UDP uses a preconfigured destination
    final boolean automatic;
    final boolean ice;
    final FlashLinkQuicDescription.Wire wire;

    private FlashLinkQuicExperiment(Mode mode, InetSocketAddress endpoint) {
        this.endpoint = endpoint;
        automatic = mode == Mode.AUTO;
        wire = mode == Mode.TURN ? FlashLinkQuicDescription.Wire.TURN
                : mode == Mode.ICE ? FlashLinkQuicDescription.Wire.ICE : FlashLinkQuicDescription.Wire.DIRECT;
        ice = wire != FlashLinkQuicDescription.Wire.DIRECT;
    }

    static FlashLinkQuicExperiment choose(File files, boolean debug, String pairedPin,
                                          FlashLinkTurn turn, String saved) throws IOException {
        if (pairedPin == null || !pairedPin.matches("[0-9a-f]{64}")) return null;
        FlashLinkQuicExperiment forced = load(files, debug, pairedPin, turn);
        if (forced != null || saved.isEmpty() || !FlashLinkWanProbe.allowsRoute("direct", turn)) return forced;
        return new FlashLinkQuicExperiment(Mode.AUTO, parse(saved, debug));
    }

    static FlashLinkQuicExperiment load(File files, boolean debug, String pairedPin, FlashLinkTurn turn)
            throws IOException {
        if (!debug || pairedPin == null || !pairedPin.matches("[0-9a-f]{64}")) return null;
        File file = new File(files, "wan-test-" + pairedPin + ".txt");
        if (!file.exists()) return null;
        byte[] bytes = new byte[128];
        int size = 0;
        try (FileInputStream input = new FileInputStream(file)) {
            int n;
            while ((n = input.read(bytes, size, bytes.length - size)) > 0) {
                size += n;
                if (size == bytes.length) {
                    if (!FlashLinkWanProbe.allowsRoute("direct", turn)) return null;
                    throw new IOException("Oversized WAN test configuration");
                }
            }
        }
        String line = new String(bytes, 0, size, StandardCharsets.US_ASCII).replaceFirst("\\r?\\n\\z", "");
        if (line.equals("quic-ice-turn-v1")) {
            if (turn == null || !turn.relayOnly) throw new IOException("QUIC TURN test requires relay-only mode");
            return new FlashLinkQuicExperiment(Mode.TURN, null);
        }
        if (!FlashLinkWanProbe.allowsRoute("direct", turn)) return null;
        if (line.equals("bridge-v1")) return new FlashLinkQuicExperiment(Mode.BRIDGE, null);
        if (line.equals("quic-ice-v1")) {
            if (turn != null) throw new IOException("QUIC ICE test requires no personal TURN");
            return new FlashLinkQuicExperiment(Mode.ICE, null);
        }
        if (!line.startsWith("quic-v2 ")) throw new IOException("Unsupported WAN test configuration");
        return new FlashLinkQuicExperiment(Mode.DIRECT, parse(line.substring("quic-v2 ".length()), true));
    }

    static InetSocketAddress parse(String value, boolean allowLoopback) throws IOException {
        if (value.length() > 64) throw new IOException("Oversized endpoint");
        int separator = value.lastIndexOf(':');
        if (separator <= 0 || !value.substring(separator + 1).matches("[1-9][0-9]{0,4}"))
            throw new IOException("Missing QUIC port");
        String literal = value.substring(0, separator);
        // Never submit a name to the resolver. The round trip also excludes mapped and scoped IPs.
        InetAddress ip = literal.matches("\\[[a-f0-9:]*:[a-f0-9:]*\\]")
                ? InetAddress.getByName(literal.substring(1, literal.length() - 1))
                : FlashLinkHotspot.parseIpv4(literal);
        if (ip == null || (!allowLoopback && (ip.isLoopbackAddress() || ip.isLinkLocalAddress())))
            throw new IOException("Invalid QUIC address");
        InetSocketAddress endpoint = new InetSocketAddress(ip, Integer.parseInt(value.substring(separator + 1)));
        if (!value.equals(FlashLinkQuicDescription.endpoint(endpoint))) throw new IOException("Invalid QUIC endpoint");
        return endpoint;
    }

    String selection() {
        if (wire == FlashLinkQuicDescription.Wire.TURN) return "quic-ice-turn-v1";
        if (ice) return "quic-ice-v1";
        if (endpoint == null) return "bridge-v1";
        return (automatic ? "auto " : "quic-v2 ") + FlashLinkQuicDescription.endpoint(endpoint);
    }

    // Only the native initial-flight observer can authorize a second signed
    // room. In particular a generic timeout might hide a failed TLS exchange.
    boolean maySwitch(String error, boolean closed, long now, long deadline) {
        return automatic && "no_response".equals(error) && !closed && now < deadline;
    }

    // Keep failures in memory only. A new network, paired device or endpoint
    // gets a new chance immediately, as does an explicit settings change.
    static final class Cooldown {
        private final LinkedHashMap<String, Long> until = new LinkedHashMap<>();

        synchronized void missed(String key, long now) {
            until.remove(key);
            if (until.size() >= 8) until.remove(until.keySet().iterator().next());
            until.put(key, now + 120_000);
        }

        synchronized boolean active(String key, long now) {
            Long end = until.get(key);
            return end != null && now < end;
        }

        synchronized void reset(String host) {
            until.keySet().removeIf(key -> key.startsWith(host + "/"));
        }
    }

    static final Cooldown cooldown = new Cooldown();

    String key(String host, long network) {
        return host + "/" + network + "/" + selection();
    }

    // Stay within the 1200-byte path floor. Use the legacy size if the
    // authenticated budget is unavailable or not aligned for the player.
    static int safeVideoPacketSize(int bytes) {
        return bytes >= 1024 && bytes <= 1136 && bytes % 16 == 0 ? bytes : 1024;
    }

    static String safeStats(String raw) {
        return raw != null && raw.matches("state=(ready|connecting|closed|revoked|cancelled|identity|binding|no_response|"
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
