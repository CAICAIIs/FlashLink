// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.os.SystemClock;
import android.util.Base64;
import android.util.JsonReader;
import android.util.JsonToken;

import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.InetSocketAddress;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.function.Consumer;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/** One paired connection attempt. The coordinator handles signaling only. */
final class FlashLinkWanRoute implements AutoCloseable {
    static final class Failure extends IOException {
        Failure(String message, Throwable cause) { super(message, cause); }
    }

    // A rejected identity, session or selection must not enter network recovery.
    static final class Rejected extends Exception {
        Rejected(String message, Throwable cause) { super(message, cause); }
    }

    private enum Wait {
        OFFER(35000, "收集手机的连接地址"), ANSWER(60000, "从协调服务取回电脑应答"),
        CHANNEL(125000, "与电脑建立加密串流通道");
        final int timeout;
        final String description;
        Wait(int timeout, String description) { this.timeout = timeout; this.description = description; }
        long deadline() { return SystemClock.elapsedRealtime() + timeout; }
    }
    private static final int MAX_SDP = FlashLinkWanTransport.MAX_SDP;
    private final Context app;
    private final X509Certificate hostCert;
    private final LimelightCryptoProvider identity;
    private final FlashLinkReconnect recovery;
    private final String host, client;
    private final String session = UUID.randomUUID().toString().replace("-", "");
    private final File directory;
    final FlashLinkWanDiagnostics diagnostic;
    private URL endpoint;
    private SSLSocketFactory tls;
    private boolean quicDescription;
    private volatile long quicHandle;
    private volatile boolean quicReady;
    private Process child;
    private Thread bridgeOutput;
    private volatile HttpsURLConnection activeHttp;
    private volatile boolean closed;
    private String selectedRoute = "P2P 直连";
    // SessionCore admits one foreground player. Its bridge must outlive a stopped
    // connection Activity that Android may reclaim while the Game remains visible.
    private static FlashLinkWanRoute playing;
    private static final ExecutorService shutdown = Executors.newSingleThreadExecutor(task -> {
        Thread worker = new Thread(task, "FlashLink WAN shutdown");
        worker.setDaemon(true);
        return worker;
    });
    private static volatile Future<?> pendingShutdown;
    private static boolean checkedCache;

    static synchronized void cleanupAbandoned(Context context) {
        if (checkedCache) return;
        checkedCache = true;
        // Snapshot before the first session in this process can create its directory.
        File[] old = context.getCacheDir().listFiles(file -> file.isDirectory()
                && file.getName().matches("wan-[0-9a-f]{32}"));
        if (old != null && old.length > 0) shutdown.execute(() -> {
            for (File directory : old) clearDirectory(directory);
        });
    }

    static synchronized String beginPlayback(FlashLinkWanRoute route) {
        if (playing != null) throw new IllegalStateException("Another WAN player is active");
        playing = route;
        return route.session;
    }

    static synchronized boolean ownsPlayback(String id) {
        return playing != null && playing.session.equals(id);
    }

    static synchronized void playbackEvent(String id, String event) {
        if (!ownsPlayback(id)) return;
        playing.diagnostic.mark(event);
        if (playing.quicReady) playing.diagnostic.mark("quic_stats " + playing.quicStats());
    }

    static synchronized boolean quicPlayback(String id) {
        return ownsPlayback(id) && playing.quicReady;
    }

    static synchronized boolean playbackRejected(String id) {
        return ownsPlayback(id) && playing.quicTerminal();
    }

    static synchronized void endPlayback(String id) {
        if (ownsPlayback(id)) {
            playing.close();
            playing = null;
        }
    }

    FlashLinkWanRoute(Context context, X509Certificate hostCert, LimelightCryptoProvider identity,
                      FlashLinkReconnect recovery) throws Exception {
        app = context.getApplicationContext();
        cleanupAbandoned(app);
        this.hostCert = hostCert;
        this.identity = identity;
        this.recovery = recovery;
        host = FlashLinkConsent.fingerprint(hostCert);
        client = FlashLinkConsent.fingerprint(identity.getClientCertificate());
        directory = new File(app.getCacheDir(), "wan-" + session);
        diagnostic = new FlashLinkWanDiagnostics(app, host, session);
    }

    private synchronized void configure(FlashLinkSignalProfile config, boolean quicDescription) throws Exception {
        if (endpoint != null) throw new Rejected("本次连接请求已发送。", null);
        if (config == null) {
            throw new Rejected("信令配置无效。请在高级连接设置中重新导入，或选择官方信令。", null);
        }
        endpoint = config.origin.resolve("/v2/exchange").toURL();
        tls = pinnedService(config.pin);
        this.quicDescription = quicDescription;
    }

    // The native tunnel will independently verify both envelopes and the local nonce.
    static final class QuicTranscript {
        final String offer, answer, session;
        final int base;

        QuicTranscript(JSONObject offer, JSONObject answer, String session, int base) {
            this.offer = offer.toString();
            this.answer = answer.toString();
            this.session = session;
            this.base = base;
        }
    }

    // Experiment only. No player, media socket or TURN allocation is created here.
    // Null means unsupported before sending an offer. Any other attempt needs a fresh route.
    QuicTranscript negotiateQuic(boolean enabled, boolean signerReady, FlashLinkTurn savedTurn,
                                 FlashLinkSignalProfile config, InetSocketAddress known) throws Exception {
        if (!FlashLinkQuicDescription.eligible(enabled, signerReady, savedTurn, known)) return null;
        configure(config, true);
        try {
            String trusted = FlashLinkQuicDescription.endpoint(known);
            JSONObject service = request("capabilities", null);
            if (service == null || !supportsQuicDescriptions(service)) {
                diagnostic.mark("quic_description_service_unavailable");
                return null;
            }
            JSONObject location = exchange("locate", "");
            if (!FlashLinkQuicDescription.hostSupports(location.opt("pairedTransportV2"), location.opt("base"))) {
                diagnostic.mark("quic_description_host_unavailable");
                // A single-slot host withdraws the flag during playback. A
                // reconnect can beat its next signed registration. Only a
                // valid locate response is eligible, never a rejected offer.
                if (recovery.retryRegistration(SystemClock.elapsedRealtime(), closed))
                    throw new Failure("等待电脑重新注册 QUIC 直连端点。", null);
                return null;
            }
            recovery.located();
            JSONObject offer = signedRequest("offer", FlashLinkQuicDescription.OFFER);
            request("offer", offer);
            long deadline = Wait.ANSWER.deadline();
            JSONObject answer;
            while ((answer = exchange("read", "")) == null) waitForResponse(Wait.ANSWER, deadline, 1150);
            Object time = answer.opt("time");
            if (answer.length() != 8 || !(time instanceof Integer || time instanceof Long)
                    || answer.getString("cert").length() > 8192 || answer.getString("sig").length() > 1400)
                throw new CertificateException("Invalid WAN envelope");
            FlashLinkQuicDescription.checkAnswer(verifiedAnswer(answer), dataHash(FlashLinkQuicDescription.OFFER),
                    trusted, location.getInt("base"));
            checkOpen();
            diagnostic.mark("quic_description_verified");
            return new QuicTranscript(offer, answer, session, location.getInt("base"));
        } catch (java.security.GeneralSecurityException | IllegalArgumentException | org.json.JSONException invalid) {
            throw new Rejected("无法验证本次 QUIC 连接的签名、授权或端点。", invalid);
        }
    }

    // Worker only. This override is a forced comparison, never an automatic protocol retry.
    ComputerDetails.AddressTuple openQuic(FlashLinkTurn turn, FlashLinkSignalProfile config,
                                          InetSocketAddress known, Consumer<String> onProgress) throws Exception {
        if (!BuildConfig.DEBUG || !FlashLinkWanProbe.allowsRoute("direct", turn) || known == null)
            throw new Rejected("未启用 QUIC 直连测试。", null);
        try {
            String trusted = FlashLinkQuicDescription.endpoint(known);
            X509Certificate cert = identity.getClientCertificate();
            FlashLinkQuicSigner signer = new FlashLinkQuicSigner(identity.getClientPrivateKey(), cert.getPublicKey());
            Future<?> previous = pendingShutdown;
            if (previous != null) previous.get();
            synchronized (this) {
                checkOpen();
                quicHandle = FlashLinkQuicTunnel.create();
                if (quicHandle <= 0) throw new Rejected("已有 QUIC 测试连接正在运行。", null);
            }
            onProgress.accept("正在验证已配对电脑的 QUIC 连接信息…");
            QuicTranscript pair = negotiateQuic(true, true, turn, config, known);
            if (pair == null) throw new Rejected("当前信令服务或电脑不支持 QUIC 直连测试。", null);
            onProgress.accept("正在建立 QUIC 直连…");
            String error = FlashLinkQuicTunnel.connect(quicHandle, pair.offer, pair.answer, pair.session, host,
                    trusted, pair.base, cert.getEncoded(), signer);
            checkOpen();
            String status = error == null ? quicStats() : FlashLinkQuicExperiment.safeStats("state=" + error);
            if (error != null || !status.startsWith("state=ready")) {
                diagnostic.mark("quic_connect_failed " + status);
                if (!FlashLinkQuicExperiment.terminal(status))
                    throw new Failure("无法建立 QUIC 直连，请检查两端 UDP 网络。", null);
                throw new Rejected("QUIC 连接已拒绝。请核对配对身份、端点和电脑端授权。", null);
            }
            synchronized (this) {
                checkOpen();
                quicReady = true;
                selectedRoute = "QUIC 直连";
                diagnostic.mark("quic_ready path=direct_udp transport=quic-v2 fallback=none");
                return new ComputerDetails.AddressTuple("127.0.0.1", pair.base);
            }
        } catch (LinkageError missing) {
            throw new Rejected("此调试版本未包含 QUIC 传输组件。", missing);
        } finally {
            if (!quicReady) close();
        }
    }

    String quicStats() {
        return FlashLinkQuicExperiment.safeStats(FlashLinkQuicTunnel.stats(quicHandle));
    }

    boolean quicTerminal() {
        return quicReady && FlashLinkQuicExperiment.terminal(quicStats());
    }

    boolean canStartPlayback() {
        return !closed && (!quicReady || quicStats().startsWith("state=ready"));
    }

    private static boolean supportsQuicDescriptions(JSONObject service) throws org.json.JSONException {
        JSONArray list = service.getJSONArray("capabilities");
        Object[] names = new Object[list.length()];
        for (int i = 0; i < names.length; i++) names[i] = list.get(i);
        return FlashLinkQuicDescription.supports(service.opt("protocol"), names);
    }

    // Android JSONObject accepts duplicate keys and trailing input by default.
    // A malformed feature response must never be mistaken for an older peer.
    private static void requireUniqueFields(String body) throws Rejected {
        try (JsonReader reader = new JsonReader(new StringReader(body))) {
            HashSet<String> fields = new HashSet<>();
            reader.beginObject();
            while (reader.hasNext()) {
                if (!fields.add(reader.nextName())) throw new IOException("Duplicate signaling field");
                reader.skipValue();
            }
            reader.endObject();
            if (reader.peek() != JsonToken.END_DOCUMENT) throw new IOException("Trailing signaling data");
        } catch (IOException | IllegalStateException invalid) {
            throw new Rejected("协调服务返回了无效的连接信息。", invalid);
        }
    }

    ComputerDetails.AddressTuple open(FlashLinkTurn savedTurn, FlashLinkSignalProfile config,
                                      Consumer<String> onProgress) throws Exception {
        configure(config, false);
        FlashLinkConnectionProgress progress = new FlashLinkConnectionProgress(savedTurn != null && savedTurn.relayOnly);
        Consumer<String> emitProgress = detail -> {
            if (!closed) onProgress.accept(detail);
        };
        if (!config.alternate.isEmpty()) diagnostic.mark("stun_alternate_configured");
        progress.onMilestone("locating");
        emitProgress.accept(progress.detailText());
        JSONObject location = exchange("locate", "");
        int base = location.getInt("base");
        if (base < 1032 || base > 65514) throw new IOException("Invalid host port");
        recovery.located();
        diagnostic.mark("host_online");
        FlashLinkTurn turn = personalTurn(location, savedTurn);
        progress.onMilestone("host_online");
        emitProgress.accept(progress.detailText());
        // A previous player can still be releasing its loopback ports and TURN allocation.
        Future<?> previous = pendingShutdown;
        if (previous != null) previous.get();
        startBridge(config.stun, config.alternate, base, turn, progress, emitProgress);
        String offer = FlashLinkWanTransport.offer(waitFile("local.sdp", Wait.OFFER, MAX_SDP), turn != null);
        diagnostic.mark("offer_collected");
        exchange("offer", offer);
        diagnostic.mark("offer_accepted");
        progress.onMilestone("offer_accepted");
        emitProgress.accept(progress.detailText());
        long deadline = Wait.ANSWER.deadline();
        JSONObject answer;
        while ((answer = exchange("read", "")) == null) {
            diagnostic.mark("answer_pending");
            pause(Wait.ANSWER, deadline, 1150);
        }
        diagnostic.mark("answer_received");
        String description;
        try {
            description = verifiedAnswer(answer);
        } catch (Exception e) {
            diagnostic.mark("answer_verification_failed");
            throw new Rejected("已收到电脑应答，但配对身份、签名或有效时间验证失败。", e);
        }
        diagnostic.mark("answer_verified");
        if (FlashLinkWanProbe.hasRelayCandidate(description)) {
            diagnostic.mark("unexpected_host_relay");
            throw new Rejected("电脑提供了旧版中转线路。请更新 Windows 端后重试。", null);
        }
        FlashLinkWanTransport.Selection selection;
        try {
            selection = FlashLinkWanTransport.selection(dataHash(offer), description);
        } catch (IllegalArgumentException invalid) {
            diagnostic.mark("answer_transport_rejected");
            throw new Rejected("电脑应答中的传输方式无效或与本次请求不匹配。", invalid);
        }
        synchronized (this) {
            checkOpen();
            File pending = new File(directory, "answer.tmp");
            try (OutputStream out = new FileOutputStream(pending)) { out.write(description.getBytes(StandardCharsets.UTF_8)); }
            if (!pending.renameTo(new File(directory, "remote.sdp"))) throw new IOException("ICE handoff failed");
        }
        diagnostic.mark("answer_handed_to_bridge");
        progress.onMilestone("answer_handed_to_bridge");
        emitProgress.accept(progress.detailText());
        if (!("127.0.0.1:" + base).equals(waitFile("ready", Wait.CHANNEL, 128).trim())) {
            throw new IOException("Unexpected bridge endpoint");
        }
        String selected;
        // The bridge publishes its selected route atomically before the ready marker.
        try (InputStream in = new FileInputStream(new File(directory, "route"))) {
            selected = read(in, 32).trim();
        }
        if (!FlashLinkWanProbe.allowsRoute(selected, turn)) {
            diagnostic.mark("unexpected_route");
            throw new Rejected("实际连接路径与此电脑的中继设置不符。请检查自建中继并重试。", null);
        }
        selectedRoute = FlashLinkWanProbe.routeLabel(selected);
        progress.onRouteSelected(selected);
        emitProgress.accept(progress.detailText());
        diagnostic.mark(selection.readyEvent(selected));
        return new ComputerDetails.AddressTuple("127.0.0.1", base);
    }

    String selectedRoute() { return selectedRoute; }

    private FlashLinkTurn personalTurn(JSONObject location, FlashLinkTurn saved) throws Failure {
        if (saved == null) return null;
        if (!location.optBoolean("clientTurnSupported", false) || !location.optBoolean("relaySupported", false)) {
            diagnostic.mark("relay_custom_unsupported");
            if (saved.relayOnly) {
                throw new Failure("已设为始终使用自建中继。请更新电脑端和协调服务以支持此连接方式。", null);
            }
            return null;
        }
        diagnostic.mark("relay_custom_configured");
        if (saved.relayOnly) diagnostic.mark("relay_required");
        return saved;
    }

    private synchronized void startBridge(String stun, String alternateStun, int base, FlashLinkTurn turn,
                                          FlashLinkConnectionProgress progress, Consumer<String> emitProgress)
            throws Exception {
        checkOpen();
        if (!directory.mkdir()) throw new IOException("Cannot create private session directory");
        if (turn != null) {
            // The bridge consumes the file from this app-private session before gathering candidates.
            try (OutputStream out = new FileOutputStream(new File(directory, "turn.json"))) {
                out.write(FlashLinkTurnStore.json(turn).toString().getBytes(StandardCharsets.UTF_8));
            }
        }
        File executable = new File(app.getApplicationInfo().nativeLibraryDir, "libwan_bridge.so");
        List<String> command = new ArrayList<>(Arrays.asList(executable.toString(), "--role", "client",
                "--base", String.valueOf(base), "--signal-dir", directory.toString(), "--stun", stun));
        if (!alternateStun.isEmpty()) {
            command.add("--stun-alternate");
            command.add(alternateStun);
        }
        child = new ProcessBuilder(command).redirectErrorStream(true).start();
        final Process process = child;
        bridgeOutput = new Thread(() -> {
            try (BufferedReader in = new BufferedReader(new InputStreamReader(
                    process.getInputStream(), StandardCharsets.UTF_8))) {
                String line;
                while ((line = in.readLine()) != null) {
                    diagnostic.nativeEvent(line);
                    observeBridgeProgress(line, progress, emitProgress);
                }
            } catch (IOException ignored) { }
        }, "FlashLink WAN bridge");
        bridgeOutput.start();
    }

    private void observeBridgeProgress(String line, FlashLinkConnectionProgress progress,
                                       Consumer<String> emitProgress) {
        if (line.length() > 512 || !line.startsWith("{")) return;
        try {
            JSONObject item = new JSONObject(line);
            String event = item.optString("event");
            synchronized (progress) {
                FlashLinkConnectionProgress.Stage before = progress.stage();
                if ("wan_trace".equals(event)) {
                    progress.onMilestone(item.optString("stage"));
                } else if ("connected".equals(event)) {
                    progress.onNativeConnected(item.optString("local_candidate"), item.optString("remote_candidate"));
                }
                if (progress.stage() != before) emitProgress.accept(progress.detailText());
            }
        } catch (org.json.JSONException ignored) { }
    }

    private String waitFile(String name, Wait stage, int limit) throws Exception {
        File file = new File(directory, name);
        long deadline = stage.deadline();
        while (!file.isFile()) pause(stage, deadline, 100);
        checkOpen();
        try (InputStream in = new FileInputStream(file)) { return read(in, limit); }
    }

    private void pause(Wait stage, long deadline, long millis) throws Exception {
        checkOpen();
        try {
            int code = child.exitValue();
            // The child has exited; allow its reader to consume the final ICE events.
            bridgeOutput.join(500);
            diagnostic.mark(stage.name() + "_bridge_exit=" + code);
            if (stage == Wait.CHANNEL || stage == Wait.OFFER) {
                String reason = diagnostic.failureMessage();
                if (reason != null) throw new Failure(reason, null);
            }
            throw new Failure(stage.description + "时，手机的连接引擎已退出。可复制连接诊断。", null);
        } catch (IllegalThreadStateException running) { }
        waitForResponse(stage, deadline, millis);
    }

    private void waitForResponse(Wait stage, long deadline, long millis) throws Exception {
        long remaining = deadline - SystemClock.elapsedRealtime();
        if (remaining <= 0) {
            diagnostic.mark(stage.name() + "_timeout");
            if (stage == Wait.OFFER || stage == Wait.CHANNEL) {
                String reason = diagnostic.failureMessage();
                if (reason != null) throw new Failure(reason, null);
            }
            throw new Failure(stage.description + "超时。可复制连接诊断。", null);
        }
        long sleepEnd = SystemClock.elapsedRealtime() + Math.min(millis, remaining);
        while (true) {
            checkOpen();
            long left = sleepEnd - SystemClock.elapsedRealtime();
            if (left <= 0) break;
            Thread.sleep(Math.min(150, left));
        }
    }

    private void checkOpen() throws IOException {
        if (closed) throw new IOException("Session closed");
        if (recovery.deadline > 0 && SystemClock.elapsedRealtime() >= recovery.deadline) {
            throw new IOException("Recovery expired");
        }
    }

    private JSONObject exchange(String op, String data) throws Exception {
        return request(op, signedRequest(op, data));
    }

    private JSONObject signedRequest(String op, String data) throws Exception {
        checkOpen();
        long time = System.currentTimeMillis() / 1000;
        Signature signature = Signature.getInstance("SHA256withRSA");
        signature.initSign(identity.getClientPrivateKey());
        signature.update(signedBytes(op, time, data));
        return new JSONObject().put("op", op).put("host", host).put("client", client)
                .put("session", session).put("time", time).put("data", data)
                .put("cert", Base64.encodeToString(identity.getClientCertificate().getEncoded(), Base64.NO_WRAP))
                .put("sig", Base64.encodeToString(signature.sign(), Base64.NO_WRAP));
    }

    private JSONObject request(String op, JSONObject request) throws Exception {
        boolean capabilities = "capabilities".equals(op);
        URL url = capabilities ? new URL(endpoint, "/v2/capabilities") : endpoint;
        HttpsURLConnection connection = (HttpsURLConnection) url.openConnection();
        activeHttp = connection;
        try {
            checkOpen();
            connection.setSSLSocketFactory(tls);
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(4500);
            connection.setReadTimeout(5500);
            connection.setUseCaches(false);
            if (capabilities) {
                connection.setRequestMethod("GET");
            } else {
                connection.setRequestMethod("POST");
                connection.setDoOutput(true);
                connection.setRequestProperty("Content-Type", "application/json");
                byte[] bytes = request.toString().getBytes(StandardCharsets.UTF_8);
                connection.setFixedLengthStreamingMode(bytes.length);
                checkOpen();
                try (OutputStream out = connection.getOutputStream()) { out.write(bytes); }
            }
            int status = connection.getResponseCode();
            checkOpen();
            if (capabilities && status == 404) return null;
            if (status == 204 && (op.equals("offer") || op.equals("read"))) return null;
            if (status == 200 && (capabilities || op.equals("read") || op.equals("locate"))) {
                try (InputStream in = connection.getInputStream()) {
                    String body = read(in, capabilities ? 8192 : 96 * 1024);
                    if (quicDescription) requireUniqueFields(body);
                    return new JSONObject(body);
                } catch (org.json.JSONException malformed) {
                    diagnostic.mark(op + "_invalid_json");
                    throw new Rejected("协调服务返回了无法解析的连接信息。", malformed);
                }
            }
            diagnostic.mark(op + "_http_" + status);
            // A restarted coordinator cannot distinguish an unregistered host from an
            // unauthorized client. Each retry uses a newly signed locate, never an old answer.
            if (recovery.retryLocate(op, status, SystemClock.elapsedRealtime(), closed)) {
                throw new Failure("正在等待已配对电脑重新上线。", null);
            }
            if (status == 404) {
                throw new Rejected("当前信令服务器找不到这台已配对电脑。请确认电脑在线、两端选择了同一信令服务，并检查手机授权。", null);
            }
            if (status == 400 || status == 409) {
                throw new Rejected("信令服务器拒绝了本次协商，请检查两端的连接设置。", null);
            }
            if (status == 401 || status == 403) {
                throw new Rejected("连接请求验证失败。请检查两端的系统时间，并确认配对仍有效。", null);
            }
            throw new IOException("Coordinator returned " + status);
        } catch (Failure retry) {
            throw retry;
        } catch (IOException e) {
            if (FlashLinkWanProbe.identityFailure(e)) {
                diagnostic.mark("coordinator_identity_rejected");
                throw new Rejected("无法核实信令服务器身份，请检查信令设置。", e);
            }
            diagnostic.mark(op + "_io_failure");
            throw new Failure("无法连接信令服务器。请检查网络连接和信令设置后重试。", e);
        } finally {
            if (activeHttp == connection) activeHttp = null;
            connection.disconnect();
        }
    }

    private String verifiedAnswer(JSONObject answer) throws Exception {
        long now = System.currentTimeMillis() / 1000;
        long time = answer.getLong("time");
        String data = answer.getString("data");
        byte[] bytes = data.getBytes(StandardCharsets.UTF_8);
        if (!"answer".equals(answer.getString("op")) || !host.equals(answer.getString("host"))
                || !client.equals(answer.getString("client")) || !session.equals(answer.getString("session"))
                || time < now - 90 || time > now + 90 || bytes.length == 0 || bytes.length > MAX_SDP
                || !MessageDigest.isEqual(hostCert.getEncoded(), Base64.decode(answer.getString("cert"), Base64.DEFAULT))) {
            throw new CertificateException("Unexpected host answer");
        }
        Signature verifier = Signature.getInstance("SHA256withRSA");
        verifier.initVerify(hostCert);
        verifier.update(signedBytes("answer", time, data));
        if (!verifier.verify(Base64.decode(answer.getString("sig"), Base64.DEFAULT))) {
            throw new CertificateException("Invalid host signature");
        }
        return data;
    }

    private static String dataHash(String data) throws Exception {
        return FlashLinkConsent.hex(MessageDigest.getInstance("SHA-256").digest(data.getBytes(StandardCharsets.UTF_8)));
    }

    private byte[] signedBytes(String op, long time, String data) throws Exception {
        String hash = dataHash(data);
        return ("FlashLink-WAN/2\n" + op + "\n" + host + "\n" + client + "\n" + session + "\n" + time + "\n" + hash)
                .getBytes(StandardCharsets.UTF_8);
    }

    private static String read(InputStream in, int limit) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buffer = new byte[2048];
        int n;
        while ((n = in.read(buffer)) != -1) {
            if (out.size() + n > limit) throw new IOException("Response too large");
            out.write(buffer, 0, n);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    private static SSLSocketFactory pinnedService(String pin) throws Exception {
        X509TrustManager trust = new X509TrustManager() {
            public X509Certificate[] getAcceptedIssuers() { return new X509Certificate[0]; }
            public void checkClientTrusted(X509Certificate[] c, String auth) throws CertificateException {
                throw new CertificateException("Expected server certificate");
            }
            public void checkServerTrusted(X509Certificate[] chain, String auth) throws CertificateException {
                if (chain == null || chain.length == 0) throw new CertificateException("Missing server certificate");
                chain[0].checkValidity();
                try {
                    if (pin.equals(FlashLinkConsent.fingerprint(chain[0]))) return;
                } catch (Exception e) { throw new CertificateException(e); }
                throw new CertificateException("Coordinator identity changed");
            }
        };
        SSLContext context = SSLContext.getInstance("TLS");
        context.init(null, new TrustManager[]{trust}, null);
        return context.getSocketFactory();
    }

    @Override public synchronized void close() {
        if (closed) return;
        closed = true;
        HttpsURLConnection http = activeHttp;
        activeHttp = null;
        if (http != null) http.disconnect();
        Process process = child;
        pendingShutdown = shutdown.submit(() -> {
            if (quicHandle > 0) {
                try {
                    if (quicReady) diagnostic.mark("quic_final " + quicStats());
                } finally {
                    FlashLinkQuicTunnel.close(quicHandle);
                }
            } else {
                stopBridge(process, directory);
            }
        });
    }

    private static void stopBridge(Process process, File directory) {
        if (process != null) {
            try {
                // Both ICE negotiation and the running bridge observe this marker.
                new File(directory, "stop").createNewFile();
                if (!exitedWithin(process, 2000)) {
                    process.destroy();
                    if (!exitedWithin(process, 500)) {
                        if (android.os.Build.VERSION.SDK_INT >= 26) process.destroyForcibly();
                        else process.destroy();
                        exitedWithin(process, 500);
                    }
                }
            } catch (IOException e) {
                process.destroy();
            } catch (InterruptedException e) {
                process.destroy();
                Thread.currentThread().interrupt();
            }
        }
        clearDirectory(directory);
    }

    private static void clearDirectory(File directory) {
        File[] files = directory.listFiles();
        if (files != null) for (File file : files) file.delete();
        directory.delete();
    }

    private static boolean exitedWithin(Process process, long timeoutMs) throws InterruptedException {
        long deadline = SystemClock.elapsedRealtime() + timeoutMs;
        do {
            try { process.exitValue(); return true; }
            catch (IllegalThreadStateException running) { Thread.sleep(30); }
        } while (SystemClock.elapsedRealtime() < deadline);
        return false;
    }
}
