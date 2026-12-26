// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Instrumentation;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Base64;
import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.StreamConfiguration;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketAddress;
import java.nio.charset.StandardCharsets;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.Arrays;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Disposable emulator only. Exchange synthetic loopback probes through the real debug APK. */
public final class FlashLinkQuicTunnelTest extends Instrumentation {
    private static final int FRAME_BYTES = 32 * 1024 + 8;
    private Bundle args;
    private String stage = "identity";

    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        args = arguments;
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        try {
            LimelightCryptoProvider identity = PlatformBinding.getCryptoProvider(getTargetContext());
            if (args.getString("mode").equals("certificate")) {
                result.putString("temporary_der", Base64.encodeToString(
                        identity.getClientCertificate().getEncoded(), Base64.NO_WRAP));
            } else if (args.containsKey("ipv6Turn")) {
                // Only the client-to-TURN listener is IPv6. The disposable server
                // still allocates a single IPv4 relay for the signed offer.
                FlashLinkTurn target = FlashLinkTurn.fromInput(args.getString("turn"), "u", "p", true);
                try (DatagramSocket local = new DatagramSocket(0, InetAddress.getByName("::1"));
                     DatagramSocket remote = new DatagramSocket()) {
                    remote.connect(InetAddress.getByName(target.host), target.port);
                    new Forwarder(local, remote).start();
                    args.putString("turn", "[::1]:" + local.getLocalPort());
                    result.putString("result", exercise(identity));
                }
            } else {
                result.putString("result", exercise(identity));
            }
            finish(-1, result);
        } catch (Throwable failure) {
            StringBuilder types = new StringBuilder(stage);
            for (Throwable t = failure; t != null; t = t.getCause())
                types.append(" ").append(t.getClass().getSimpleName());
            result.putString("error", types.toString());
            finish(0, result);
        }
    }

    private X509Certificate certificate(String key) throws Exception {
        return (X509Certificate) CertificateFactory.getInstance("X.509")
                .generateCertificate(new ByteArrayInputStream(Base64.decode(args.getString(key), Base64.DEFAULT)));
    }

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    private static void checkDefaultStream(String id) {
        StreamConfiguration stream = FlashLinkGame.streamConfigurationForPlayback(id).build();
        check(FlashLinkWanRoute.quicPlaybackPacketSize(id) == 0
                && stream.getRemote() == StreamConfiguration.STREAM_CFG_AUTO && stream.getMaxPacketSize() == 1392);
    }

    // The disposable emulator reaches a one-shot loopback listener on the
    // test PC. No TURN credential is supplied in instrumentation arguments.
    private FlashLinkTurn personalTurn(String mode) throws Exception {
        if (!args.containsKey("turn")) return null;
        String password = "invalid";
        if (mode.equals("turn") || mode.equals("legacy") || mode.equals("mixed")) {
            byte[] bytes = new byte[64];
            try (Socket socket = new Socket()) {
                socket.connect(new InetSocketAddress("10.0.2.2", Integer.parseInt(args.getString("secretPort"))), 3000);
                socket.setSoTimeout(3000);
                new DataInputStream(socket.getInputStream()).readFully(bytes);
                socket.getOutputStream().write('1');
            }
            password = new String(bytes, StandardCharsets.US_ASCII);
        }
        return FlashLinkTurn.fromInput(args.getString("turn"), "flashlink-test", password, !args.containsKey("mixed"));
    }

    private String exercise(LimelightCryptoProvider identity) throws Exception {
        stage = "configuration";
        checkDefaultStream(null);
        int port = Integer.parseInt(args.getString("quic"));
        int base = Integer.parseInt(args.getString("base"));
        X509Certificate host = certificate("host");
        String pin = FlashLinkConsent.fingerprint(host);
        String alternate = args.containsKey("alternate") ? "stun:10.0.2.2:" + args.getString("alternate") : "";
        FlashLinkSignalProfile profile = new FlashLinkSignalProfile(
                "https://127.0.0.1:" + args.getString("port"), "stun:10.0.2.2:" + args.getString("stun"), alternate,
                FlashLinkConsent.fingerprint(certificate("server")),
                "-----BEGIN CERTIFICATE-----\n" + args.getString("server") + "\n-----END CERTIFICATE-----");
        File files = getTargetContext().getFilesDir();
        String mode = args.getString("mode");
        if (args.containsKey("checkQuicOnlyHost")) {
            check(FlashLinkWanRoute.hasLegacyBridge(getTargetContext()));
            checkCompatibilityRejected(host, identity, profile, "host_legacy_bridge_unavailable");
        } else if (mode.equals("badpin") && !FlashLinkWanRoute.hasLegacyBridge(getTargetContext())) {
            // A null profile proves neither legacy-only request reached signaling.
            checkCompatibilityRejected(host, identity, null, "legacy_bridge_unavailable");
            try (FlashLinkWanRoute pairing =
                         new FlashLinkWanRoute(getTargetContext(), identity, new FlashLinkReconnect())) {
                pairing.openPairing("12345678", null, ignored -> {});
                throw new AssertionError("missing pairing bridge");
            } catch (FlashLinkWanRoute.Rejected rejected) {
                check(FlashLinkWanRoute.PAIRING_UNAVAILABLE.equals(rejected.getMessage()));
            }
        }
        stage = "local-turn-settings";
        FlashLinkTurn turn = personalTurn(mode);
        stage = "route-setting";
        boolean ice = "1".equals(args.getString("ice"));
        boolean auto = args.containsKey("autoRoute");
        boolean compatible = args.containsKey("compatMode");
        String mixed = args.getString("mixed", "");
        String fallback = mixed.isEmpty() || mixed.equals("direct") ? "none" : mixed;
        FlashLinkReconnect recovery = new FlashLinkReconnect();
        FlashLinkWanRoute[] replacement = {null};
        File override = new File(files, "wan-test-" + pin + ".txt");
        String saved = auto ? FlashLinkQuicExperiment.DISCOVER : ice ? "" : "127.0.0.1:" + port;
        android.content.SharedPreferences settings = getTargetContext()
                .getSharedPreferences("flashlink-wan-routes", 0);
        String addressKey = "quic-" + pin, modeKey = "quic-discover-" + pin;
        check(!override.exists() && !settings.contains(addressKey) && !settings.contains(modeKey));
        if (ice && !auto) check(override.createNewFile());
        try {
            if (auto || compatible) {
                check(FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin).equals(FlashLinkQuicExperiment.DISCOVER));
                // Existing numeric endpoints take precedence over the new default.
                String fixed = "127.0.0.1:" + port;
                check(settings.edit().putString(addressKey, fixed).commit());
                check(FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin).equals(fixed));
                FlashLinkWanSettings.saveQuic(getTargetContext(), pin, FlashLinkQuicExperiment.DISCOVER);
                check(!settings.contains(addressKey) && settings.getBoolean(modeKey, false));
                check(FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin).equals(FlashLinkQuicExperiment.DISCOVER));
                FlashLinkWanSettings.saveQuic(getTargetContext(), pin, "");
                check(!settings.contains(addressKey) && !settings.getBoolean(modeKey, true)
                        && FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin).isEmpty());
                // Exercise the actual unconfigured path, not a saved opt-in.
                if (auto) check(settings.edit().remove(modeKey).commit());
            } else if (!ice) check(settings.edit().putString(addressKey, saved).commit());
            if (ice && !auto) {
                try (FileOutputStream stream = new FileOutputStream(override)) {
                    String setting = turn == null ? "quic-ice-v1\n" : "quic-ice-turn-v1\n";
                    stream.write(setting.getBytes(StandardCharsets.US_ASCII));
                }
            }
            if (!auto && !compatible && turn == null) {
                FlashLinkTurn forced = new FlashLinkTurn("turn.invalid", 3478, "u", "p", true);
                check(FlashLinkQuicExperiment.choose(files, BuildConfig.DEBUG, pin, forced, saved) == null);
            }
            FlashLinkQuicExperiment test = FlashLinkQuicExperiment.choose(files, BuildConfig.DEBUG, pin, turn,
                    FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin));
            boolean legacyTurn = turn != null && !ice && !auto;
            if (auto) check(test != null && test.ice && test.automatic && test.endpoint == null
                    && test.wire == (turn == null || !turn.relayOnly
                    ? FlashLinkQuicDescription.Wire.ICE : FlashLinkQuicDescription.Wire.TURN));
            else check(compatible || legacyTurn ? test == null : test != null && test.ice == ice && test.automatic != ice);
            try (DatagramSocket local = auto || compatible || ice || legacyTurn ? null : new DatagramSocket(test.endpoint);
                 DatagramSocket remote = local == null ? null : new DatagramSocket();
                 FlashLinkWanRoute initial = new FlashLinkWanRoute(getTargetContext(), host, identity, recovery)) {
                FlashLinkWanRoute route = initial;
                // 10.0.2.2 is the emulator alias of the host's 127.0.0.1.
                if (!ice && mode.equals("direct")) {
                    remote.connect(InetAddress.getByName("10.0.2.2"), port);
                    new Forwarder(local, remote).start();
                }
                stage = "reservation";
                long stale = FlashLinkQuicTunnel.create();
                check(stale > 0 && FlashLinkQuicTunnel.create() == 0);
                check(FlashLinkQuicTunnel.videoPacketSize(stale) == 0);
                FlashLinkQuicTunnel.close(stale);
                stage = "connect";
                ComputerDetails.AddressTuple address;
                long started = SystemClock.elapsedRealtime();
                String timing = "";
                try {
                    if (mode.equals("blackhole") || mode.equals("legacy") || mode.equals("ice_silent"))
                        return bridge(route, test, profile, local, host, pin, identity, base, mode.equals("legacy"), turn);
                    long[] retried = {0};
                    FlashLinkWanRoute.Opened opened = initial.openPreferred(test, turn, profile, ignored -> {}, () -> {
                        check(mixed.equals("ice_no_response") && replacement[0] == null && !initial.usingQuic());
                        retried[0] = SystemClock.elapsedRealtime();
                        return replacement[0] = new FlashLinkWanRoute(getTargetContext(), host, identity, recovery,
                                initial.requestedAt);
                    });
                    if (mixed.equals("ice_no_response")) {
                        check(opened.route == replacement[0] && retried[0] > started);
                        timing = " direct_attempt_ms=" + (retried[0] - started);
                        started = retried[0];
                    } else check(opened.route == initial);
                    if (mixed.equals("direct_lost") || mixed.equals("direct_degraded")) {
                        timing = " initial_ready_ms=" + (SystemClock.elapsedRealtime() - started);
                        check(FlashLinkWanDiagnostics.latest(getTargetContext(), pin)
                                .contains("ice_mapping=" + args.getString("mapping")));
                        timing += transfer(initial, mixed, base, recovery);
                        stage = "relay-recovery";
                        started = SystemClock.elapsedRealtime();
                        replacement[0] = new FlashLinkWanRoute(getTargetContext(), host, identity, recovery);
                        opened = replacement[0].openPreferred(test, turn, profile, ignored -> {}, () -> {
                            throw new AssertionError("unexpected third attempt");
                        });
                        check(opened.route == replacement[0] && !turn.relayOnly);
                    }
                    route = opened.route;
                    address = opened.address;
                } catch (Exception rejected) {
                    if (mode.equals("badpin") && FlashLinkWanProbe.identityFailure(rejected)) return "rejected";
                    String report = FlashLinkWanDiagnostics.latest(getTargetContext(), pin);
                    if (mode.equals("badturn") && rejected instanceof FlashLinkWanRoute.Rejected
                            && report.contains("quic_turn_gather_failed") && !report.contains("bridge_ready")
                            && !report.contains("quic_ready")) return "rejected";
                    if (mode.equals("unsupported") && rejected instanceof FlashLinkWanRoute.Rejected
                            && report.contains("quic_description_host_unavailable")
                            && !report.contains("bridge_ready")) return "rejected";
                    stage = "connect " + report.replaceFirst(".*\\n", "");
                    throw rejected;
                }
                check(!mode.equals("badpin") && !mode.equals("unsupported") && !mode.equals("badturn")
                        && address.port == base && address.address.equals("127.0.0.1"));
                check(route.canStartPlayback());
                long readyMs = SystemClock.elapsedRealtime() - started;
                long revokeStart, revokeEnd;
                String id = FlashLinkWanRoute.beginPlayback(route);
                try (FlashLinkPairedConnection.LiveChannel live = args.containsKey("live")
                        ? new FlashLinkPairedConnection.LiveChannel(FlashLinkPairedConnection.authenticatedTls(
                                getTargetContext(), host.getEncoded()), address.address, base, id) : null) {
                    FlashLinkQuicTunnel.close(stale);
                    String path = turn != null && !mixed.equals("direct") ? "personal_turn"
                            : ice ? "ice_direct" : "direct_udp";
                    check(path.equals(FlashLinkWanRoute.quicPlaybackPath(id)) && FlashLinkQuicTunnel.create() == 0);
                    FlashLinkWanRoute.rejectLiveChannel("stale");
                    FlashLinkWanRoute.liveSample("stale", base, false, 99, 99);
                    FlashLinkWanRoute.liveSample(id, base + 1, false, 99, 99);
                    FlashLinkWanRoute.firstFrame("stale", SystemClock.elapsedRealtime());
                    if (ice) check(FlashLinkQuicTunnel.quicHandshakeMillis(stale) == -1);
                    check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.WAIT);
                    check(FlashLinkWanRoute.maySwitchLive(id) == mixed.equals("direct"));
                    if (mixed.equals("direct")) {
                        stage = "adaptive-direct";
                        timing += new AdaptiveProbe().exercise(id, false);
                        check(FlashLinkWanRoute.ownsPlayback(id) && FlashLinkWanRoute.maySwitchLive(id));
                    }
                    check(FlashLinkWanRoute.quicPlaybackPath("stale") == null);
                    check(FlashLinkWanRoute.playbackRecovery("stale") == FlashLinkWanRoute.Recovery.STOP);
                    stage = "packetSize";
                    checkDefaultStream("stale");
                    check(FlashLinkQuicTunnel.videoPacketSize(stale) == 0);
                    StreamConfiguration stream = FlashLinkGame.streamConfigurationForPlayback(id).build();
                    int size = stream.getMaxPacketSize();
                    check(stream.getRemote() == StreamConfiguration.STREAM_CFG_REMOTE
                            && size == FlashLinkWanRoute.quicPlaybackPacketSize(id) && (size == 1024 || size == 1136));
                    boolean frames = args.containsKey("packetSize");
                    if (frames) check(size == Integer.parseInt(args.getString("packetSize")));
                    int packets = frames ? (FRAME_BYTES - 1) / (size - 48) + 1 : 1;
                    int videoSize = frames ? size + 16 : 1100;
                    stage = "sidecar";
                    int capability = FlashLinkPrivacyLease.audioCapability(getTargetContext(), address.address,
                            base, host.getEncoded());
                    check(capability >= 1);
                    if (mixed.equals("ice_no_response")) timing += briefOutage(id, base);
                    String samples = timing + " packet_size=" + size + traffic(base, videoSize, packets);
                    if (live != null) samples += heartbeats(live);
                    stage = "counters";
                    String stats = route.quicStats();
                    check(stats.equals("state=ready video_rx=" + 100 * packets
                            + " audio_rx=100 control_tx=100 control_rx=100 video_bytes=" + 100 * packets * videoSize
                            + " path=" + path + " transport=quic-v2"));
                    FlashLinkWanRoute.playbackEvent(id, "probe_echo");
                    String diagnostic = FlashLinkWanDiagnostics.latest(getTargetContext(), pin);
                    check(!diagnostic.contains("first_frame_ms="));
                    if (live == null) check(!diagnostic.contains(" quic_live "));
                    else samples += liveReport(diagnostic, live.isPersistent());
                    Matcher recovered = Pattern.compile("(?m) recovery_tunnel_ms=([0-9]+)$").matcher(diagnostic);
                    boolean recovering = mixed.equals("direct_lost") || mixed.equals("direct_degraded");
                    check(recovered.find() == recovering);
                    if (recovering) {
                        check(Long.parseLong(recovered.group(1)) > 0);
                        samples += " recovery_tunnel_ms=" + recovered.group(1)
                                + " recovery_to_attempt_ms=" + metric(diagnostic, "recovery_to_attempt_ms");
                    }
                    if (turn != null) check(diagnostic.contains("relay_required") == path.equals("personal_turn")
                            && !diagnostic.contains(turn.username) && !diagnostic.contains(turn.password)
                            && !diagnostic.contains(turn.host));
                    if (!mixed.isEmpty()) {
                        stage = "mixed-diagnostic";
                        check(!turn.relayOnly && saved.equals(FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin)));
                        check(FlashLinkWanRoute.playbackRecovery(id) == (mixed.equals("direct")
                                ? FlashLinkWanRoute.Recovery.PERSONAL : FlashLinkWanRoute.Recovery.KEEP_PERSONAL));
                        if (!fallback.equals("none")) check(diagnostic.contains("path_fallback=" + fallback));
                        if (mixed.equals("direct") || mixed.equals("ice_no_response")) {
                            String key = mixed.equals("direct") ? "ice_mapping=" : "previous_ice_mapping=";
                            check(diagnostic.contains(key + args.getString("mapping")));
                            samples += " " + key + args.getString("mapping");
                        }
                    }
                    check(diagnostic.contains("path=" + path + " transport=quic-v2 fallback=" + fallback)
                            && diagnostic.contains("quic_video_packet_size=" + size)
                            && !diagnostic.contains("bridge_ready") && !diagnostic.contains("ice-pwd")
                            && diagnostic.contains(stats) && !diagnostic.contains("127.0.0.1"));
                    if (ice) {
                        samples += " gather_ms=" + metric(diagnostic, "gather_ms")
                                + " ice_nomination_ms=" + metric(diagnostic, "ice_nomination_ms")
                                + " quic_handshake_ms=" + metric(diagnostic, "quic_handshake_ms");
                    }
                    if (auto) {
                        stage = "metrics";
                        check(diagnostic.contains("transport_preference=auto"));
                        if (!mixed.equals("ice_no_response")) check(diagnostic.contains("quic_auto_requested"));
                        // Playback setup records an earlier sample. Keep the
                        // most recent one after exercising all three channels.
                        int latest = diagnostic.lastIndexOf(" quic_metrics ");
                        check(latest >= 0);
                        Matcher metrics = Pattern.compile("(?m) quic_metrics (family=ipv[46] mtu=([0-9]+) datagram=([0-9]+) "
                                + "rtt_us=[0-9]+ lost=[0-9]+ control_drop=0 audio_drop=0"
                                + "(?: control_peak=[0-9]+ audio_peak=[0-9]+ video_peak=[0-9]+"
                                + " control_wait_us=[0-9]+ audio_wait_us=[0-9]+ video_wait_us=[0-9]+ video_drop=0)?)$")
                                .matcher(diagnostic);
                        check(metrics.find(latest) && Integer.parseInt(metrics.group(2)) >= 1200
                                && Integer.parseInt(metrics.group(3)) >= videoSize + 1);
                        samples += " " + metrics.group(1);
                    }
                    // A rejected live channel must veto an otherwise healthy
                    // optional direct room, even before the host withdraws it.
                    if (mixed.equals("direct")) {
                        stage = "live-rejection";
                        FlashLinkWanRoute.rejectLiveChannel(id);
                        check(!FlashLinkWanRoute.maySwitchLive(id));
                        check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.STOP);
                        check(FlashLinkWanRoute.playbackRecovery(id) == FlashLinkWanRoute.Recovery.STOP);
                        samples += " live_rejected=1";
                    }
                    stage = "revoke";
                    Bundle ready = new Bundle();
                    ready.putString("echo", stats + " sidecar=" + capability + " ready_ms=" + readyMs
                            + afterAnswer(diagnostic, true) + samples);
                    revokeStart = SystemClock.elapsedRealtime();
                    sendStatus(1, ready);
                    long end = revokeStart + 25000;
                    // Always check the native revocation independently of the
                    // Java-side rejection injected in the direct scenario.
                    while (SystemClock.elapsedRealtime() < end
                            && (FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.WAIT
                            || !route.quicStats().startsWith("state=revoked"))) SystemClock.sleep(100);
                    stage = "revoke " + route.quicStats();
                    check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.STOP
                            && route.quicStats().startsWith("state=revoked")
                            && FlashLinkWanRoute.playbackRecovery(id) == FlashLinkWanRoute.Recovery.STOP);
                    check(!route.canStartPlayback() && FlashLinkWanRoute.quicPlaybackPacketSize(id) == 0);
                    revokeEnd = SystemClock.elapsedRealtime();
                    if (live != null) {
                        stage = "revoked-heartbeat";
                        try {
                            live.send("FLASHLINK_STREAM/3");
                            throw new AssertionError("revoked heartbeat succeeded");
                        } catch (IOException expected) { }
                    }
                } finally {
                    FlashLinkWanRoute.endPlayback(id);
                }
                stage = "shutdown";
                long end = SystemClock.elapsedRealtime() + 5000;
                while (!route.quicStats().equals("state=closed") && SystemClock.elapsedRealtime() < end)
                    SystemClock.sleep(50);
                check(!FlashLinkWanRoute.ownsPlayback(id) && route.quicStats().equals("state=closed"));
                checkDefaultStream(id);
                try (DatagramSocket released = new DatagramSocket(new InetSocketAddress("127.0.0.1", base + 9))) {
                    check(released.isBound());
                }
                return "revoked revoke_ms=" + (revokeEnd - revokeStart)
                        + " cleanup_ms=" + (SystemClock.elapsedRealtime() - revokeEnd);
            }
        } finally {
            if (replacement[0] != null) replacement[0].close();
            if (auto || compatible) {
                check(settings.edit().remove(modeKey).remove(addressKey).commit() && !override.exists());
            } else if (ice) check(override.delete());
            else check(settings.edit().remove(addressKey).commit());
        }
    }

    // Hold an existing reliable stream open across a two-second bidirectional
    // network outage. Subsequent TCP and media probes must use the same room.
    private String briefOutage(String id, int base) throws Exception {
        stage = "outage-prepare";
        try (Socket echo = new Socket()) {
            echo.connect(new InetSocketAddress("127.0.0.1", base + 21), 3000);
            echo.setSoTimeout(5000);
            echo.getOutputStream().write(1);
            check(echo.getInputStream().read() == 1);
            stage = "outage-arm";
            try (Socket arm = new Socket()) {
                arm.connect(new InetSocketAddress("10.0.2.2", Integer.parseInt(args.getString("secretPort"))), 3000);
                arm.setSoTimeout(3000);
                check(arm.getInputStream().read() == '1');
                arm.getOutputStream().write('1');
            }
            stage = "outage-resume";
            long start = SystemClock.elapsedRealtime();
            echo.getOutputStream().write(2);
            while (SystemClock.elapsedRealtime() - start < 1800) {
                check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.WAIT);
                check(echo.getInputStream().available() == 0);
                SystemClock.sleep(50);
            }
            check(echo.getInputStream().read() == 2);
            check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.WAIT);
            return " outage_echo_ms=" + (SystemClock.elapsedRealtime() - start);
        }
    }

    // Use the same setting, bitrate and handoff controllers as FlashLinkGame.
    // Decoder windows and encoder acknowledgements are simulated. Eligibility,
    // actual transport, room ownership and any subsequent handoff are real.
    private static final class AdaptiveProbe implements FlashLinkLiveSetting.Listener {
        private final FlashLinkLiveSetting live = new FlashLinkLiveSetting(FlashLinkLiveSetting.Kind.BITRATE, this);
        private final FlashLinkAdaptiveBitrate adaptive = new FlashLinkAdaptiveBitrate(live);
        private final FlashLinkReconnect.RelayHealth health = new FlashLinkReconnect.RelayHealth();
        private int sequence, target, changes;
        private long now;

        @Override public void send(int id, int value) {
            sequence = id;
            target = value;
            if (value != 0) changes++;
        }

        @Override public void result(FlashLinkLiveSetting.Result result, int value) {
            if (adaptive.onResult(now, result, value)) health.automaticResult(now);
        }

        String exercise(String room, boolean sustained) {
            adaptive.configure(true, 40_000);
            live.probe();
            live.response(sequence, 0, 40_000);
            for (int i = 1; i <= 9; i++) {
                now = FlashLinkReconnect.RelayHealth.MIN_PLAYBACK_MS + i * 1000L;
                boolean poor = sustained || i <= 2;
                int lost = poor ? 12 : 0;
                FlashLinkStreamMetrics.VideoWindow window = new FlashLinkStreamMetrics.VideoWindow(
                        1000, 60 - lost, 59 - lost, lost, 120, adaptive.confirmed() * 1000L / 16);
                adaptive.updateRtt(now, 30L << 32);
                boolean switchRoom = health.onWindow(now, window, 60, poor, false,
                        FlashLinkWanRoute.maySwitchLive(room), live, adaptive);
                // The second SET settles 50 ms into window 8. Only window 9
                // is completely after its reply and can justify a switch.
                check(switchRoom == (sustained && i == 9));
                check(live.waiting() == (i == 2 || (sustained && i == 7)));
                if (live.waiting()) {
                    check(target == adaptive.pending() && target < adaptive.confirmed());
                    now += 50;
                    live.response(sequence, 0, target);
                    check(adaptive.pending() == 0 && adaptive.confirmed() == target);
                }
            }
            check(changes == (sustained ? 2 : 1) && adaptive.ceiling() == 40_000);
            return " adaptive_windows=9 adaptive_sets=" + changes + " adaptive_kbps=" + adaptive.confirmed()
                    + " adaptive_action=" + (sustained ? "relay" : "stay");
        }
    }

    // Start the recovery clock at loss injection or the handoff decision.
    private String transfer(FlashLinkWanRoute route, String reason, int base, FlashLinkReconnect recovery)
            throws Exception {
        stage = "first-room";
        String id = FlashLinkWanRoute.beginPlayback(route);
        long interrupted;
        long detected = -1;
        String adaptation = "";
        try {
            check("ice_direct".equals(FlashLinkWanRoute.quicPlaybackPath(id)));
            check(FlashLinkWanRoute.maySwitchLive(id));
            traffic(base, 1100, 1);
            check(route.quicStats().startsWith("state=ready video_rx=100 audio_rx=100"));
            if (reason.equals("direct_lost")) {
                stage = "direct-loss";
                interrupted = SystemClock.elapsedRealtime();
                Bundle cut = new Bundle();
                cut.putString("cut", "direct");
                sendStatus(1, cut);
                while (FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.WAIT
                        && SystemClock.elapsedRealtime() - interrupted < 12000)
                    SystemClock.sleep(50);
                check(FlashLinkWanRoute.playbackStatus(id) == FlashLinkReconnect.TunnelStatus.LOST);
                detected = SystemClock.elapsedRealtime();
            } else {
                stage = "adaptive-handoff";
                adaptation = new AdaptiveProbe().exercise(id, true);
                interrupted = SystemClock.elapsedRealtime();
            }
            check("direct_lost".equals(FlashLinkWanRoute.playbackRecovery(id).reason));
            check(FlashLinkWanRoute.finishForRecovery(id) == FlashLinkWanRoute.Recovery.PERSONAL);
            check(!FlashLinkWanRoute.ownsPlayback(id));
        } finally {
            FlashLinkWanRoute.endPlayback(id);
        }
        long now = SystemClock.elapsedRealtime();
        check(FlashLinkWanRoute.playbackRecovery(id).reason == null);
        recovery.interrupted(now, now + 65_000);
        recovery.requestRelay(reason);
        check(reason.equals(recovery.relayReason()));
        return adaptation + " handoff_ms=" + (now - interrupted)
                + (detected < 0 ? "" : " loss_detection_ms=" + (detected - interrupted));
    }

    private String heartbeats(FlashLinkPairedConnection.LiveChannel live) throws Exception {
        boolean persistent = "persistent".equals(args.getString("live"));
        stage = "first-heartbeat";
        long start = SystemClock.elapsedRealtimeNanos();
        check("READY OK".equals(live.send("FLASHLINK_STREAM/3")));
        long first = SystemClock.elapsedRealtimeNanos() - start;
        check(live.isPersistent() == persistent);
        long[] nanos = new long[20];
        for (int i = 0; i < nanos.length; i++) {
            stage = "heartbeat-" + i;
            // Exercise one normal heartbeat interval, then accelerate the
            // rest. Sleep time is always excluded from the round-trip sample.
            SystemClock.sleep(i == 0 ? 1800 : 100);
            start = SystemClock.elapsedRealtimeNanos();
            check("READY OK".equals(live.send("FLASHLINK_STREAM/3")));
            nanos[i] = SystemClock.elapsedRealtimeNanos() - start;
            check(live.isPersistent() == persistent);
        }
        return " live_first_us=" + first / 1000 + percentiles("live", nanos);
    }

    private String liveReport(String diagnostic, boolean persistent) {
        stage = "live-report";
        String mode = persistent ? "persistent" : "one_shot";
        Matcher record = Pattern.compile("(?m) quic_live mode=" + mode + " samples=21 last_setup_us=([0-9]+)"
                + " control_rtt_us=([0-9]+) control_p95_us=([0-9]+) (family=.+)$").matcher(diagnostic);
        check(record.find() && diagnostic.indexOf(" quic_live ") == diagnostic.lastIndexOf(" quic_live "));
        String path = FlashLinkQuicExperiment.safeMetrics(record.group(4));
        Matcher rtt = Pattern.compile(" rtt_us=([0-9]+) ").matcher(path);
        check(rtt.find() && Long.parseLong(record.group(1)) > 0 && Long.parseLong(record.group(3)) > 0);
        return " heartbeat_mode=" + mode + " heartbeat_setup_us=" + record.group(1)
                + " heartbeat_rtt_us=" + record.group(2) + " heartbeat_p95_us=" + record.group(3)
                + " heartbeat_path_rtt_us=" + rtt.group(1);
    }

    private void checkCompatibilityRejected(X509Certificate host, LimelightCryptoProvider identity,
                                             FlashLinkSignalProfile profile, String reason) throws Exception {
        stage = "compatibility";
        try (FlashLinkWanRoute route =
                     new FlashLinkWanRoute(getTargetContext(), host, identity, new FlashLinkReconnect())) {
            route.openPreferred(null, null, profile, ignored -> {}, () -> { throw new AssertionError(); });
            throw new AssertionError("unexpected compatibility path");
        } catch (FlashLinkWanRoute.Rejected rejected) {
            String report = FlashLinkWanDiagnostics.latest(getTargetContext(), FlashLinkConsent.fingerprint(host));
            check(report.contains(reason) && !report.contains("offer_collected")
                    && !report.contains("bridge_ready") && !report.contains("quic_ready"));
        }
    }

    private String bridge(FlashLinkWanRoute route, FlashLinkQuicExperiment test, FlashLinkSignalProfile profile,
                          DatagramSocket sink, X509Certificate host, String pin,
                          LimelightCryptoProvider identity, int base, boolean legacy, FlashLinkTurn turn) throws Exception {
        // Either the signed ICE checklist or a fixed-address QUIC flight
        // sees no reply. The new bridge room must reach the same paired host.
        boolean silent = "ice_silent".equals(args.getString("mode"));
        long start = SystemClock.elapsedRealtime();
        long[] flight = {0}, switched = {0};
        FlashLinkWanRoute[] second = {null};
        try {
            FlashLinkWanRoute.Opened opened = route.openPreferred(test, turn, profile, detail -> {
                if (detail.equals("正在建立 QUIC 直连…")) flight[0] = SystemClock.elapsedRealtime();
            }, () -> {
                check(!legacy && second[0] == null && flight[0] > 0);
                switched[0] = SystemClock.elapsedRealtime();
                stage = "fallback";
                if (silent) {
                    check(sink == null && turn == null && test.automaticDirectIce(null));
                } else {
                    sink.setSoTimeout(1000);
                    DatagramPacket packet = new DatagramPacket(new byte[2048], 2048);
                    sink.receive(packet);
                    check(packet.getLength() >= 1200);
                }
                return second[0] = new FlashLinkWanRoute(getTargetContext(), host, identity, new FlashLinkReconnect(),
                        route.requestedAt);
            });
            check((legacy ? route : second[0]) == opened.route && !opened.route.usingQuic() && opened.address.port == base);
            long ready = SystemClock.elapsedRealtime();
            String diagnostic = FlashLinkWanDiagnostics.latest(getTargetContext(), pin);
            if (args.containsKey("compatMode"))
                check(legacy && sink == null && flight[0] == 0 && diagnostic.contains("transport_preference=compatibility")
                        && !diagnostic.contains("quic_auto_requested") && !diagnostic.contains("quic_ready"));
            if (silent) {
                check(!legacy && diagnostic.contains("transport_preference=auto")
                        && diagnostic.contains("previous_ice_mapping=") && diagnostic.contains("transport_fallback=ice_no_response")
                        && !diagnostic.contains("quic_ready") && !diagnostic.contains("quic_metrics"));
            } else if (args.containsKey("autoRoute")) {
                String reason = FlashLinkQuicExperiment.supportsIce() ? "quic_description_host_unavailable" : "quic_ice_unavailable";
                check(legacy && sink == null && flight[0] == 0 && diagnostic.contains("transport_preference=auto")
                        && diagnostic.contains("quic_auto_requested")
                        && diagnostic.contains("transport=bridge-v1 fallback=" + reason)
                        && !diagnostic.contains("quic_ready") && !diagnostic.contains("quic_metrics"));
            }
            if (turn != null) {
                check(legacy && flight[0] == 0 && diagnostic.contains("relay_required") == turn.relayOnly
                        && !diagnostic.contains(turn.username) && !diagnostic.contains(turn.password));
            } else if (legacy && sink != null) {
                check(flight[0] == 0 && diagnostic.contains("transport=bridge-v1 fallback=quic_description_host_unavailable"));
                sink.setSoTimeout(100);
                try {
                    sink.receive(new DatagramPacket(new byte[2048], 2048));
                    throw new AssertionError("unexpected legacy QUIC packet");
                } catch (java.net.SocketTimeoutException expected) { }
            } else if (!legacy) {
                check(diagnostic.contains("transport=bridge-v1 fallback=" + (silent ? "ice_no_response" : "quic_no_response")));
                android.net.Network network = getTargetContext().getSystemService(android.net.ConnectivityManager.class)
                        .getActiveNetwork();
                String key = test.key(pin, network == null ? 0 : network.getNetworkHandle());
                check(FlashLinkQuicExperiment.cooldown.active(key, SystemClock.elapsedRealtime()));
                if (silent) {
                    FlashLinkWanSettings.saveQuic(getTargetContext(), pin, FlashLinkQuicExperiment.DISCOVER);
                    check(!FlashLinkQuicExperiment.cooldown.active(key, SystemClock.elapsedRealtime()));
                }
            }
            check(FlashLinkPrivacyLease.audioCapability(getTargetContext(), "127.0.0.1", base, host.getEncoded()) >= 1);
            check(diagnostic.contains((turn != null && turn.relayOnly ? "path=personal_turn" : "path=ice_direct")
                    + " transport=bridge-v1"));
            return "bridge flight_ms=" + (switched[0] - flight[0]) + " ready_ms=" + (ready - start)
                    + afterAnswer(diagnostic, false) + traffic(base, 1100, 1);
        } finally {
            if (second[0] != null) second[0].close();
        }
    }

    // Separate the host's periodic polling delay from transport setup.
    private static long elapsed(String report, String event) {
        Matcher entry = Pattern.compile("(?m)^\\+([0-9]+)ms " + event + "\\b").matcher(report);
        check(entry.find());
        return Long.parseLong(entry.group(1));
    }

    private static long metric(String report, String key) {
        Matcher value = Pattern.compile("(?m) " + key + "=([0-9]+)$").matcher(report);
        check(value.find());
        return Long.parseLong(value.group(1));
    }

    private static String afterAnswer(String report, boolean quic) {
        long verified = elapsed(report, quic ? "quic_description_verified" : "answer_verified");
        long ready = elapsed(report, quic ? "quic_ready" : "bridge_ready");
        long tunnel = metric(report, "tunnel_ready_ms");
        check(metric(report, "request_to_tunnel_ms") >= tunnel && metric(report, "answer_reads") > 0);
        if (report.contains("previous_attempt_ms=")) check(metric(report, "previous_attempt_ms") <= tunnel);
        return " after_answer_ms=" + (ready - verified) + " tunnel_ready_ms=" + tunnel
                + " locate_ms=" + metric(report, "locate_ms") + " offer_ms=" + metric(report, "offer_ms")
                + " answer_ms=" + metric(report, "answer_ms") + " answer_reads=" + metric(report, "answer_reads")
                + (quic ? " capabilities_ms=" + metric(report, "capabilities_ms")
                        : " gather_ms=" + metric(report, "gather_ms"))
                + (report.contains("previous_attempt_ms=")
                        ? " previous_attempt_ms=" + metric(report, "previous_attempt_ms") : "");
    }

    // Stop-and-wait probes on the emulator clock. In packet comparison mode
    // each video sample times all the sequential round trips for one frame.
    private String traffic(int base, int videoSize, int packets) throws Exception {
        stage = "tcp-5";
        tcp(base - 5, 1);
        stage = "tcp21";
        String rtsp = percentiles("tcp", tcp(base + 21, 100));
        stage = "udp9";
        long[] video = udp(base + 9, videoSize, packets);
        stage = "udp10";
        String control = percentiles("control", udp(base + 10, 80, 1));
        stage = "udp11";
        udp(base + 11, 80, 1);
        return rtsp + control + (packets == 1 ? "" : " packets_per_frame=" + packets + percentiles("frame", video));
    }

    private static String percentiles(String name, long[] nanos) {
        Arrays.sort(nanos);
        return " " + name + "_p50_us=" + nanos[nanos.length / 2 - 1] / 1000
                + " " + name + "_p95_us=" + nanos[nanos.length * 95 / 100 - 1] / 1000;
    }

    private static long[] tcp(int port, int count) throws Exception {
        long[] nanos = new long[count];
        try (Socket socket = new Socket()) {
            socket.connect(new InetSocketAddress("127.0.0.1", port), 3000);
            socket.setSoTimeout(5000);
            socket.setTcpNoDelay(true);
            byte[] sent = ("rtsp-test-" + port).getBytes(StandardCharsets.US_ASCII);
            byte[] reply = new byte[sent.length];
            DataInputStream input = new DataInputStream(socket.getInputStream());
            java.io.OutputStream output = socket.getOutputStream();
            for (int sequence = 0; sequence < count; sequence++) {
                sent[0] = (byte) sequence;
                long start = SystemClock.elapsedRealtimeNanos();
                output.write(sent);
                input.readFully(reply);
                nanos[sequence] = SystemClock.elapsedRealtimeNanos() - start;
                check(Arrays.equals(reply, sent));
            }
        }
        return nanos;
    }

    private static long[] udp(int port, int size, int packets) throws Exception {
        long[] nanos = new long[100];
        try (DatagramSocket socket = new DatagramSocket()) {
            socket.connect(InetAddress.getByName("127.0.0.1"), port);
            socket.setSoTimeout(5000);
            byte[] sent = new byte[size];
            Arrays.fill(sent, (byte) port);
            DatagramPacket packet = new DatagramPacket(sent, size);
            DatagramPacket reply = new DatagramPacket(new byte[size + 1], size + 1);
            for (int sequence = 0; sequence < 100; sequence++) {
                sent[0] = (byte) sequence;
                long start = SystemClock.elapsedRealtimeNanos();
                for (int i = 0; i < packets; i++) {
                    // Same synthetic frame, no parity. Model the encrypted video layout:
                    // P + 16 bytes on UDP, with 32 encryption + 16 RTP + 16 video header.
                    if (packets > 1) {
                        sent[1] = (byte) i;
                        int used = Math.min(size - 64, FRAME_BYTES - i * (size - 64));
                        Arrays.fill(sent, 64, 64 + used, (byte) sequence);
                        Arrays.fill(sent, 64 + used, size, (byte) 0);
                    }
                    reply.setLength(size + 1);
                    socket.send(packet);
                    socket.receive(reply);
                    check(reply.getLength() == size && Arrays.equals(Arrays.copyOf(reply.getData(), size), sent));
                }
                nanos[sequence] = SystemClock.elapsedRealtimeNanos() - start;
            }
        }
        return nanos;
    }

    // The host and emulator are distinct network namespaces. Forward encrypted QUIC packets only.
    private static final class Forwarder {
        final DatagramSocket local, remote;
        volatile SocketAddress client;

        Forwarder(DatagramSocket local, DatagramSocket remote) {
            this.local = local;
            this.remote = remote;
        }

        void start() {
            new Thread(() -> copy(local, remote), "quic-out").start();
            new Thread(() -> copy(remote, local), "quic-in").start();
        }

        void copy(DatagramSocket from, DatagramSocket to) {
            byte[] bytes = new byte[65535];
            try {
                while (!from.isClosed()) {
                    DatagramPacket packet = new DatagramPacket(bytes, bytes.length);
                    from.receive(packet);
                    if (from == local) {
                        if (client == null) client = packet.getSocketAddress();
                        if (!client.equals(packet.getSocketAddress())) continue;
                        packet.setSocketAddress(remote.getRemoteSocketAddress());
                    } else {
                        packet.setSocketAddress(client);
                    }
                    to.send(packet);
                }
            } catch (IOException stopped) {
                // Revocation closes the host UDP port. The test requires a paired session and
                // checks the native close reason separately, so an ICMP error cannot pass the test.
            }
        }
    }
}
