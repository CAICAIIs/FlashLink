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
    static final String DISCOVER = "auto";
    private enum Mode { DIRECT, BRIDGE, ICE, TURN, FALLBACK_TURN }

    final InetSocketAddress endpoint; // only direct UDP uses a preconfigured destination
    final boolean automatic;
    final boolean ice;
    private final boolean fallbackTurn;
    final FlashLinkQuicDescription.Wire wire;

    static boolean supportsIce() {
        try {
            return FlashLinkQuicTunnel.iceAvailable();
        } catch (LinkageError missing) {
            return false;
        }
    }

    private FlashLinkQuicExperiment(Mode mode, InetSocketAddress endpoint) {
        this(mode, endpoint, false);
    }

    private FlashLinkQuicExperiment(Mode mode, InetSocketAddress endpoint, boolean automatic) {
        this.endpoint = endpoint;
        this.automatic = automatic;
        fallbackTurn = mode == Mode.FALLBACK_TURN;
        wire = mode == Mode.TURN || fallbackTurn ? FlashLinkQuicDescription.Wire.TURN
                : mode == Mode.ICE ? FlashLinkQuicDescription.Wire.ICE : FlashLinkQuicDescription.Wire.DIRECT;
        ice = wire != FlashLinkQuicDescription.Wire.DIRECT;
    }

    static FlashLinkQuicExperiment choose(File files, boolean debug, String pairedPin,
                                          FlashLinkTurn turn, String saved) throws IOException {
        if (pairedPin == null || !pairedPin.matches("[0-9a-f]{64}")) return null;
        FlashLinkQuicExperiment forced = load(files, debug, pairedPin, turn);
        if (forced != null || saved.isEmpty()) return forced;
        if (saved.equals(DISCOVER))
            return new FlashLinkQuicExperiment(turn != null && turn.relayOnly ? Mode.TURN : Mode.ICE, null, true);
        if (!FlashLinkWanProbe.allowsRoute("direct", turn)) return null;
        return new FlashLinkQuicExperiment(Mode.DIRECT, parse(saved, debug), true);
    }

    // Describes the effective request, never the negotiated transport.
    static String preference(FlashLinkQuicExperiment policy) {
        if (policy == null) return "compatibility";
        if (!policy.automatic) return "debug";
        return policy.ice ? "auto" : "fixed";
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
        if (line.equals("bridge-v1")) return new FlashLinkQuicExperiment(Mode.BRIDGE, null);
        if (!FlashLinkWanProbe.allowsRoute("direct", turn)) return null;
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
        if (ice) {
            String kind = wire == FlashLinkQuicDescription.Wire.TURN ? "quic-ice-turn-v1" : "quic-ice-v1";
            return automatic ? "auto " + kind : kind;
        }
        if (endpoint == null) return "bridge-v1";
        return (automatic ? "auto " : "quic-v2 ") + FlashLinkQuicDescription.endpoint(endpoint);
    }

    // Only automatic discovery can opt into a second, separately signed
    // TURN room. Debug overrides and fixed endpoints keep their own policy.
    boolean mixed(FlashLinkTurn turn) {
        return automatic && wire == FlashLinkQuicDescription.Wire.ICE && turn != null && !turn.relayOnly;
    }

    FlashLinkQuicExperiment personalRelay(FlashLinkTurn turn) {
        if (!mixed(turn)) throw new IllegalArgumentException("No optional personal TURN");
        return new FlashLinkQuicExperiment(Mode.FALLBACK_TURN, null, true);
    }

    // A fallback can require TURN for this attempt even though the saved
    // preference remains automatic. Keep that choice across interruptions.
    boolean recoverOnPersonalRelay(FlashLinkTurn turn) {
        return fallbackTurn || mixed(turn);
    }

    // A verified silent checklist permits a fresh signed bridge room without
    // a TURN setting, or a fresh personal TURN room when one was configured.
    boolean mayRetrySilentIce(String error, FlashLinkTurn turn, boolean closed, long now, long deadline) {
        return automaticDirectIce(turn) && "ice_no_response".equals(error) && !closed && now < deadline;
    }

    String bridgeReason(boolean nativeIce, int channels) {
        if (!automatic || !ice) return null;
        if (channels > 6) return "quic_audio_limit";
        return nativeIce ? null : "quic_ice_unavailable";
    }

    static String withoutBridgeMessage(String reason) {
        if ("quic_audio_limit".equals(reason))
            return "QUIC 跨网连接暂不支持 7.1 声道。请改用立体声或 5.1 声道。";
        if ("quic_ice_unavailable".equals(reason))
            return "此版本缺少 QUIC 跨网组件，请更新手机端。";
        if ("quic_description_host_unavailable".equals(reason))
            return "电脑端未提供所需的 QUIC 连接方式。请检查电脑端版本和跨网设置。";
        if ("quic_description_service_unavailable".equals(reason))
            return "信令服务不支持所需的 QUIC 连接方式。请更新或更换信令服务。";
        return "此版本没有兼容通道。请在高级连接设置中将跨网传输改为自动模式。";
    }

    // Never enable the silent-check shortcut or retry local gathering
    // on TURN. A gathering failure there can be an authentication error.
    boolean automaticDirectIce(FlashLinkTurn turn) {
        return automatic && wire == FlashLinkQuicDescription.Wire.ICE && (turn == null || mixed(turn));
    }

    // Only the native initial-flight observer can authorize a second signed
    // room. In particular a generic timeout might hide a failed TLS exchange.
    boolean maySwitch(String error, boolean closed, long now, long deadline) {
        return automatic && !ice && "no_response".equals(error) && !closed && now < deadline;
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
        return raw != null && raw.matches("state=(ready|connecting|closed|revoked|cancelled|identity|binding|no_response|ice_no_response|"
                + "protocol|timeout|network|unknown|local)( video_rx=[0-9]{1,20} audio_rx=[0-9]{1,20}"
                + " control_tx=[0-9]{1,20} control_rx=[0-9]{1,20} video_bytes=[0-9]{1,20}"
                + "( path=(direct_udp|ice_direct|personal_turn) transport=quic-v2)?)?")
                ? raw : "state=unknown";
    }

    static String readyPath(String status, String legacyPath) {
        if (status.endsWith(" path=personal_turn transport=quic-v2")) return "personal_turn";
        if (status.endsWith(" path=ice_direct transport=quic-v2")) return "ice_direct";
        if (status.endsWith(" path=direct_udp transport=quic-v2")) return "direct_udp";
        // A library from before path reporting only returned the counters.
        return legacyPath;
    }

    static String safeMetrics(String raw) {
        return raw != null && raw.matches("family=ipv[46] mtu=[0-9]{1,20} datagram=[0-9]{1,20}"
                + " rtt_us=[0-9]{1,20} lost=[0-9]{1,20} control_drop=[0-9]{1,20} audio_drop=[0-9]{1,20}"
                + "( control_peak=[0-9]{1,20} audio_peak=[0-9]{1,20} video_peak=[0-9]{1,20}"
                + " control_wait_us=[0-9]{1,20} audio_wait_us=[0-9]{1,20} video_wait_us=[0-9]{1,20}"
                + " video_drop=[0-9]{1,20})?")
                ? raw : "";
    }

    static String safeMapping(String value) {
        return "same".equals(value) || "changed".equals(value) || "primary_only".equals(value)
                || "alternate_only".equals(value) ? value : "unknown";
    }

    // Retry only ordinary network interruptions, always within the same pinned scope.
    static boolean terminal(String stats) {
        String state = stats.split(" ", 2)[0];
        return !state.equals("state=ready") && !state.equals("state=network") && !state.equals("state=timeout");
    }
}
