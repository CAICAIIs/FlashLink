// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Instrumentation;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Base64;
import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import java.io.ByteArrayInputStream;
import java.io.DataInputStream;
import java.io.File;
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

/** Disposable emulator only. Exchange synthetic loopback probes through the real debug APK. */
public final class FlashLinkQuicTunnelTest extends Instrumentation {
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

    private String exercise(LimelightCryptoProvider identity) throws Exception {
        stage = "configuration";
        int port = Integer.parseInt(args.getString("quic"));
        int base = Integer.parseInt(args.getString("base"));
        X509Certificate host = certificate("host");
        String pin = FlashLinkConsent.fingerprint(host);
        FlashLinkSignalProfile profile = new FlashLinkSignalProfile(
                "https://127.0.0.1:" + args.getString("port"), "stun:10.0.2.2:" + args.getString("stun"), "",
                FlashLinkConsent.fingerprint(certificate("server")),
                "-----BEGIN CERTIFICATE-----\n" + args.getString("server") + "\n-----END CERTIFICATE-----");
        File files = getTargetContext().getFilesDir();
        String mode = args.getString("mode");
        String saved = "127.0.0.1:" + port;
        android.content.SharedPreferences settings = getTargetContext()
                .getSharedPreferences("flashlink-wan-routes", 0);
        check(settings.edit().putString("quic-" + pin, saved).commit());
        try {
            FlashLinkTurn forced = new FlashLinkTurn("turn.invalid", 3478, "u", "p", true);
            check(FlashLinkQuicExperiment.choose(files, BuildConfig.DEBUG, pin, forced, saved) == null);
            FlashLinkQuicExperiment test = FlashLinkQuicExperiment.choose(files, BuildConfig.DEBUG, pin, null,
                    FlashLinkWanSettings.quicEndpoint(getTargetContext(), pin));
            check(test != null && test.automatic);
            try (DatagramSocket local = new DatagramSocket(test.endpoint);
                 DatagramSocket remote = new DatagramSocket();
                 FlashLinkWanRoute route = new FlashLinkWanRoute(getTargetContext(), host, identity,
                         new FlashLinkReconnect())) {
                // 10.0.2.2 is the emulator alias of the host's 127.0.0.1.
                remote.connect(InetAddress.getByName("10.0.2.2"), port);
                if (mode.equals("direct")) new Forwarder(local, remote).start();
                stage = "reservation";
                long stale = FlashLinkQuicTunnel.create();
                check(stale > 0 && FlashLinkQuicTunnel.create() == 0);
                FlashLinkQuicTunnel.close(stale);
                stage = "connect";
                ComputerDetails.AddressTuple address;
                long started = SystemClock.elapsedRealtime();
                try {
                    if (mode.equals("blackhole") || mode.equals("legacy"))
                        return bridge(route, test, profile, local, host, pin, identity, base, mode.equals("legacy"));
                    address = route.openPreferred(test, null, profile, ignored -> {}, () -> {
                        throw new AssertionError("unexpected bridge retry");
                    }).address;
                } catch (Exception rejected) {
                    if (mode.equals("badpin") && FlashLinkWanProbe.identityFailure(rejected)) return "rejected";
                    stage = "connect " + FlashLinkWanDiagnostics.latest(getTargetContext(), pin).replaceFirst(".*\\n", "");
                    throw rejected;
                }
                check(!mode.equals("badpin") && address.port == base && address.address.equals("127.0.0.1"));
                check(route.canStartPlayback());
                long readyMs = SystemClock.elapsedRealtime() - started;
                long revokeStart, revokeEnd;
                String id = FlashLinkWanRoute.beginPlayback(route);
                try {
                    FlashLinkQuicTunnel.close(stale);
                    check(FlashLinkWanRoute.quicPlayback(id) && FlashLinkQuicTunnel.create() == 0);
                    stage = "sidecar";
                    int capability = FlashLinkPrivacyLease.audioCapability(getTargetContext(), address.address,
                            base, host.getEncoded());
                    check(capability >= 1);
                    for (int offset : new int[]{-5, 21}) {
                        stage = "tcp" + offset;
                        tcp(base + offset);
                    }
                    for (int offset : new int[]{9, 10, 11}) {
                        stage = "udp" + offset;
                        udp(base + offset, offset == 9 ? 1100 : 80);
                    }
                    stage = "counters";
                    String stats = route.quicStats();
                    check(stats.equals("state=ready video_rx=100 audio_rx=100 control_tx=100 control_rx=100 video_bytes=110000"));
                    FlashLinkWanRoute.playbackEvent(id, "probe_echo");
                    String diagnostic = FlashLinkWanDiagnostics.latest(getTargetContext(), pin);
                    check(diagnostic.contains("path=direct_udp transport=quic-v2 fallback=none")
                            && diagnostic.contains(stats) && !diagnostic.contains("127.0.0.1"));
                    stage = "revoke";
                    Bundle ready = new Bundle();
                    ready.putString("echo", stats + " sidecar=" + capability + " ready_ms=" + readyMs);
                    revokeStart = SystemClock.elapsedRealtime();
                    sendStatus(1, ready);
                    long end = revokeStart + 25000;
                    while (!route.quicTerminal() && SystemClock.elapsedRealtime() < end) SystemClock.sleep(100);
                    stage = "revoke " + route.quicStats();
                    check(route.quicStats().startsWith("state=revoked") && FlashLinkWanRoute.playbackRejected(id));
                    check(!route.canStartPlayback());
                    revokeEnd = SystemClock.elapsedRealtime();
                } finally {
                    FlashLinkWanRoute.endPlayback(id);
                }
                stage = "shutdown";
                long end = SystemClock.elapsedRealtime() + 5000;
                while (!route.quicStats().equals("state=closed") && SystemClock.elapsedRealtime() < end)
                    SystemClock.sleep(50);
                check(!FlashLinkWanRoute.ownsPlayback(id) && route.quicStats().equals("state=closed"));
                try (DatagramSocket released = new DatagramSocket(new InetSocketAddress("127.0.0.1", base + 9))) {
                    check(released.isBound());
                }
                return "revoked revoke_ms=" + (revokeEnd - revokeStart)
                        + " cleanup_ms=" + (SystemClock.elapsedRealtime() - revokeEnd);
            }
        } finally {
            check(settings.edit().remove("quic-" + pin).commit());
        }
    }

    private String bridge(FlashLinkWanRoute route, FlashLinkQuicExperiment test, FlashLinkSignalProfile profile,
                          DatagramSocket sink, X509Certificate host, String pin,
                          LimelightCryptoProvider identity, int base, boolean legacy) throws Exception {
        // Swallow the entire QUIC flight. The two real ICE bridges must still
        // exchange separately signed SDP and reach the original paired host.
        long start = SystemClock.elapsedRealtime();
        long[] flight = {0}, switched = {0};
        FlashLinkWanRoute[] second = {null};
        try {
            FlashLinkWanRoute.Opened opened = route.openPreferred(test, null, profile, detail -> {
                if (detail.equals("正在建立 QUIC 直连…")) flight[0] = SystemClock.elapsedRealtime();
            }, () -> {
                check(!legacy && second[0] == null && flight[0] > 0);
                switched[0] = SystemClock.elapsedRealtime();
                stage = "fallback";
                sink.setSoTimeout(1000);
                DatagramPacket packet = new DatagramPacket(new byte[2048], 2048);
                sink.receive(packet);
                check(packet.getLength() >= 1200);
                return second[0] = new FlashLinkWanRoute(getTargetContext(), host, identity, new FlashLinkReconnect());
            });
            check((legacy ? route : second[0]) == opened.route && !opened.route.usingQuic() && opened.address.port == base);
            long ready = SystemClock.elapsedRealtime();
            String diagnostic = FlashLinkWanDiagnostics.latest(getTargetContext(), pin);
            if (legacy) {
                check(flight[0] == 0 && diagnostic.contains("transport=bridge-v1 fallback=quic_description_host_unavailable"));
                sink.setSoTimeout(100);
                try {
                    sink.receive(new DatagramPacket(new byte[2048], 2048));
                    throw new AssertionError("unexpected legacy QUIC packet");
                } catch (java.net.SocketTimeoutException expected) { }
            } else {
                check(diagnostic.contains("transport=bridge-v1 fallback=quic_no_response"));
                android.net.Network network = getTargetContext().getSystemService(android.net.ConnectivityManager.class)
                        .getActiveNetwork();
                check(FlashLinkQuicExperiment.cooldown.active(test.key(pin, network == null ? 0 : network.getNetworkHandle()),
                        SystemClock.elapsedRealtime()));
            }
            check(FlashLinkPrivacyLease.audioCapability(getTargetContext(), "127.0.0.1", base, host.getEncoded()) >= 1);
            tcp(base + 21);
            udp(base + 10, 80);
            return "bridge flight_ms=" + (switched[0] - flight[0]) + " ready_ms=" + (ready - start);
        } finally {
            if (second[0] != null) second[0].close();
        }
    }

    private static void tcp(int port) throws Exception {
        try (Socket socket = new Socket()) {
            socket.connect(new InetSocketAddress("127.0.0.1", port), 3000);
            socket.setSoTimeout(5000);
            byte[] sent = ("rtsp-test-" + port).getBytes(StandardCharsets.US_ASCII);
            socket.getOutputStream().write(sent);
            byte[] reply = new byte[sent.length];
            new DataInputStream(socket.getInputStream()).readFully(reply);
            check(Arrays.equals(reply, sent));
        }
    }

    private static void udp(int port, int size) throws Exception {
        try (DatagramSocket socket = new DatagramSocket()) {
            socket.connect(InetAddress.getByName("127.0.0.1"), port);
            socket.setSoTimeout(5000);
            byte[] sent = new byte[size];
            Arrays.fill(sent, (byte) port);
            DatagramPacket reply = new DatagramPacket(new byte[size + 1], size + 1);
            for (int sequence = 0; sequence < 100; sequence++) {
                sent[0] = (byte) sequence;
                socket.send(new DatagramPacket(sent, size));
                reply.setLength(size + 1);
                socket.receive(reply);
                check(reply.getLength() == size && Arrays.equals(Arrays.copyOf(reply.getData(), size), sent));
            }
        }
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
