// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.os.SystemClock;
import android.util.Base64;

import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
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
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/** One paired connection attempt. Only signed ICE descriptions go to the coordinator. */
final class FlashLinkWanRoute implements AutoCloseable {
    static final class Failure extends IOException {
        Failure(String message, Throwable cause) { super(message, cause); }
    }

    private enum Wait {
        OFFER(35000, "收集手机的连接地址"), ANSWER(60000, "从协调服务取回电脑应答"),
        CHANNEL(125000, "与电脑建立加密串流通道");
        final int timeout;
        final String description;
        Wait(int timeout, String description) { this.timeout = timeout; this.description = description; }
        long deadline() { return SystemClock.elapsedRealtime() + timeout; }
    }
    private static final int MAX_SDP = 32 * 1024;
    private final Context app;
    private final X509Certificate hostCert;
    private final LimelightCryptoProvider identity;
    private final String host, client;
    private final String session = UUID.randomUUID().toString().replace("-", "");
    private final File directory;
    final FlashLinkWanDiagnostics diagnostic;
    private URL endpoint;
    private SSLSocketFactory tls;
    private Process child;
    private Thread bridgeOutput;
    private volatile boolean closed;
    private String selectedRoute = "P2P 直连";
    private int relayStartKbps;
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
        if (ownsPlayback(id)) playing.diagnostic.mark(event);
    }

    static synchronized void endPlayback(String id) {
        if (ownsPlayback(id)) {
            playing.close();
            playing = null;
        }
    }

    FlashLinkWanRoute(Context context, X509Certificate hostCert) throws Exception {
        app = context.getApplicationContext();
        cleanupAbandoned(app);
        this.hostCert = hostCert;
        identity = PlatformBinding.getCryptoProvider(app);
        host = FlashLinkConsent.fingerprint(hostCert);
        client = FlashLinkConsent.fingerprint(identity.getClientCertificate());
        directory = new File(app.getCacheDir(), "wan-" + session);
        diagnostic = new FlashLinkWanDiagnostics(app, host, session);
    }

    ComputerDetails.AddressTuple open() throws Exception {
        JSONObject config;
        try (InputStream in = app.getAssets().open("wan-service.json")) {
            config = new JSONObject(read(in, 16384));
        }
        endpoint = new URL(new URL(config.getString("url")), "/v2/exchange");
        if (!"https".equals(endpoint.getProtocol())) throw new IOException("HTTPS required");
        tls = pinnedService(config.getString("certSha256"));
        String stun = config.getString("stun");
        Object alternate = config.opt("stunAlternate");
        String alternateStun = "";
        if (alternate != null && alternate != JSONObject.NULL) {
            if (!(alternate instanceof String)) throw new Failure("备用 STUN 地址配置无效。", null);
            try {
                alternateStun = FlashLinkWanProbe.checkedAlternate(stun, (String) alternate);
            } catch (IllegalArgumentException invalid) {
                throw new Failure("备用 STUN 地址配置无效。", invalid);
            }
        }
        if (!alternateStun.isEmpty()) diagnostic.mark("stun_alternate_configured");
        JSONObject location = exchange("locate", "");
        int base = location.getInt("base");
        if (base < 1032 || base > 65514) throw new IOException("Invalid host port");
        diagnostic.mark("host_online");
        boolean custom = FlashLinkTurnStore.configured(app, host);
        FlashLinkTurn turn = chooseTurn(location, custom);
        boolean advertiseRelay = location.optBoolean("relaySupported", false) && (!custom || turn != null);
        // A previous player can still be releasing its loopback ports and TURN allocation.
        Future<?> previous = pendingShutdown;
        if (previous != null) previous.get();
        startBridge(stun, alternateStun, base, turn);
        String offer = FlashLinkWanProbe.offer(waitFile("local.sdp", Wait.OFFER, MAX_SDP), advertiseRelay, custom);
        diagnostic.mark("offer_collected");
        exchange("offer", offer);
        diagnostic.mark("offer_accepted");
        long deadline = Wait.ANSWER.deadline();
        JSONObject answer;
        while ((answer = exchange("read", "")) == null) {
            diagnostic.mark("answer_pending");
            pause(Wait.ANSWER, deadline, 1150);
        }
        diagnostic.mark("answer_received");
        byte[] description;
        try {
            description = verifiedAnswer(answer);
        } catch (Exception e) {
            diagnostic.mark("answer_verification_failed");
            throw new Failure("已收到电脑应答，但配对身份、签名或有效时间验证失败。", e);
        }
        diagnostic.mark("answer_verified");
        synchronized (this) {
            checkOpen();
            File pending = new File(directory, "answer.tmp");
            try (OutputStream out = new FileOutputStream(pending)) { out.write(description); }
            if (!pending.renameTo(new File(directory, "remote.sdp"))) throw new IOException("ICE handoff failed");
        }
        diagnostic.mark("answer_handed_to_bridge");
        if (!("127.0.0.1:" + base).equals(waitFile("ready", Wait.CHANNEL, 128).trim())) {
            throw new IOException("Unexpected bridge endpoint");
        }
        File route = new File(directory, "route");
        if (route.isFile()) {
            try (InputStream in = new FileInputStream(route)) {
                String selected = read(in, 32).trim();
                selectedRoute = FlashLinkWanProbe.routeLabel(selected);
                relayStartKbps = FlashLinkWanProbe.relayStartKbps(selected, custom, location.opt("turnStartKbps"));
            }
        }
        diagnostic.mark("bridge_ready");
        return new ComputerDetails.AddressTuple("127.0.0.1", base);
    }

    String selectedRoute() { return selectedRoute; }
    int relayStartKbps() { return relayStartKbps; }

    private FlashLinkTurn chooseTurn(JSONObject location, boolean custom) {
        if (!location.optBoolean("relaySupported", false)) {
            diagnostic.mark("relay_unsupported");
            return null;
        }
        if (custom) {
            if (!location.optBoolean("clientTurnSupported", false)) {
                diagnostic.mark("relay_custom_unsupported");
                return null;
            }
            try {
                FlashLinkTurn turn = FlashLinkTurnStore.load(app, host);
                if (turn == null) return null;
                diagnostic.mark("relay_custom_configured");
                return turn;
            } catch (Exception invalid) {
                diagnostic.mark("relay_custom_unreadable");
                return null;
            }
        }
        JSONObject service = location.optJSONObject("turn");
        if (service != null) {
            try {
                FlashLinkTurn turn = FlashLinkTurnStore.decode(service);
                diagnostic.mark("relay_service_configured");
                return turn;
            } catch (Exception invalid) {
                diagnostic.mark("relay_service_invalid");
            }
        }
        diagnostic.mark("relay_no_local_credentials");
        return null;
    }

    private synchronized void startBridge(String stun, String alternateStun, int base, FlashLinkTurn turn) throws Exception {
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
                while ((line = in.readLine()) != null) diagnostic.nativeEvent(line);
            } catch (IOException ignored) { }
        }, "FlashLink WAN bridge");
        bridgeOutput.start();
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
        long remaining = deadline - SystemClock.elapsedRealtime();
        if (remaining <= 0) {
            diagnostic.mark(stage.name() + "_timeout");
            throw new Failure(stage.description + "超时。可复制连接诊断。", null);
        }
        Thread.sleep(Math.min(millis, remaining));
    }

    private void checkOpen() throws IOException {
        if (closed) throw new IOException("Session closed");
    }

    private JSONObject exchange(String op, String data) throws Exception {
        checkOpen();
        long time = System.currentTimeMillis() / 1000;
        Signature signature = Signature.getInstance("SHA256withRSA");
        signature.initSign(identity.getClientPrivateKey());
        signature.update(signedBytes(op, time, data));
        JSONObject request = new JSONObject().put("op", op).put("host", host).put("client", client)
                .put("session", session).put("time", time).put("data", data)
                .put("cert", Base64.encodeToString(identity.getClientCertificate().getEncoded(), Base64.NO_WRAP))
                .put("sig", Base64.encodeToString(signature.sign(), Base64.NO_WRAP));
        HttpsURLConnection connection = (HttpsURLConnection) endpoint.openConnection();
        try {
            connection.setSSLSocketFactory(tls);
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(4500);
            connection.setReadTimeout(5500);
            connection.setUseCaches(false);
            connection.setRequestMethod("POST");
            connection.setDoOutput(true);
            connection.setRequestProperty("Content-Type", "application/json");
            byte[] bytes = request.toString().getBytes(StandardCharsets.UTF_8);
            connection.setFixedLengthStreamingMode(bytes.length);
            try (OutputStream out = connection.getOutputStream()) { out.write(bytes); }
            int status = connection.getResponseCode();
            checkOpen();
            if (status == 204 && (op.equals("offer") || op.equals("read"))) return null;
            if (status == 200 && (op.equals("read") || op.equals("locate"))) {
                try (InputStream in = connection.getInputStream()) {
                    return new JSONObject(read(in, 96 * 1024));
                } catch (org.json.JSONException malformed) {
                    diagnostic.mark(op + "_invalid_json");
                    throw new Failure("协调服务返回了无法解析的连接信息。", malformed);
                }
            }
            diagnostic.mark(op + "_http_" + status);
            if (status == 404) {
                throw new Failure("电脑离线或已解除授权。请确认电脑正在运行 FlashLink，并在已授权设备中检查这台手机或平板。", null);
            }
            if (status == 401) {
                throw new Failure("连接请求验证失败。请检查两端的系统时间，并确认配对仍有效。", null);
            }
            throw new IOException("Coordinator returned " + status);
        } catch (Failure e) {
            throw e;
        } catch (IOException e) {
            diagnostic.mark(op + "_io_failure");
            throw new Failure("协调服务暂时不可用。请检查互联网连接后重试。", e);
        } finally { connection.disconnect(); }
    }

    private byte[] verifiedAnswer(JSONObject answer) throws Exception {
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
        return bytes;
    }

    private byte[] signedBytes(String op, long time, String data) throws Exception {
        String hash = FlashLinkConsent.hex(MessageDigest.getInstance("SHA-256").digest(data.getBytes(StandardCharsets.UTF_8)));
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
        Process process = child;
        pendingShutdown = shutdown.submit(() -> stopBridge(process, directory));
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
