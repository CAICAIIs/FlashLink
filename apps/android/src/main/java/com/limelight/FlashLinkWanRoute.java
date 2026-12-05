// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.os.SystemClock;
import android.util.Base64;

import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.Signature;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import java.util.UUID;
import javax.net.ssl.HttpsURLConnection;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocketFactory;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/** One paired connection attempt. Only signed ICE descriptions go to the coordinator. */
final class FlashLinkWanRoute implements AutoCloseable {
    private static final int MAX_SDP = 32 * 1024;
    private final Context app;
    private final X509Certificate hostCert;
    private final LimelightCryptoProvider identity;
    private final String host, client;
    private final String session = UUID.randomUUID().toString().replace("-", "");
    private final File directory;
    private URL endpoint;
    private SSLSocketFactory tls;
    private Process child;
    private volatile boolean closed;
    // SessionCore admits one foreground player. Its bridge must outlive a stopped
    // connection Activity that Android may reclaim while the Game remains visible.
    private static FlashLinkWanRoute playing;

    static synchronized String beginPlayback(FlashLinkWanRoute route) {
        if (playing != null) throw new IllegalStateException("Another WAN player is active");
        playing = route;
        return route.session;
    }

    static synchronized boolean ownsPlayback(String id) {
        return playing != null && playing.session.equals(id);
    }

    static synchronized void endPlayback(String id) {
        if (ownsPlayback(id)) {
            playing.close();
            playing = null;
        }
    }

    FlashLinkWanRoute(Context context, X509Certificate hostCert) throws Exception {
        app = context.getApplicationContext();
        this.hostCert = hostCert;
        identity = PlatformBinding.getCryptoProvider(app);
        host = FlashLinkConsent.fingerprint(hostCert);
        client = FlashLinkConsent.fingerprint(identity.getClientCertificate());
        directory = new File(app.getCacheDir(), "wan-" + session);
    }

    ComputerDetails.AddressTuple open() throws Exception {
        JSONObject config;
        try (InputStream in = app.getAssets().open("wan-service.json")) {
            config = new JSONObject(read(in, 16384));
        }
        endpoint = new URL(new URL(config.getString("url")), "/v2/exchange");
        if (!"https".equals(endpoint.getProtocol())) throw new IOException("HTTPS required");
        tls = pinnedService(config.getString("certSha256"));
        int base = exchange("locate", "").getInt("base");
        if (base <= 8 || base > 65535 - 21) throw new IOException("Invalid host port");
        startBridge(config.getString("stun"), base);
        long deadline = SystemClock.elapsedRealtime() + 45000;
        String offer = waitFile("local.sdp", deadline, MAX_SDP);
        exchange("offer", offer);
        JSONObject answer;
        while ((answer = exchange("read", "")) == null) {
            pause(deadline, 1150);
        }
        byte[] description = verifiedAnswer(answer);
        synchronized (this) {
            checkOpen();
            File pending = new File(directory, "answer.tmp");
            try (OutputStream out = new FileOutputStream(pending)) { out.write(description); }
            if (!pending.renameTo(new File(directory, "remote.sdp"))) throw new IOException("ICE handoff failed");
        }
        if (!("127.0.0.1:" + base).equals(waitFile("ready", deadline, 128).trim())) {
            throw new IOException("Unexpected bridge endpoint");
        }
        return new ComputerDetails.AddressTuple("127.0.0.1", base);
    }

    private synchronized void startBridge(String stun, int base) throws IOException {
        checkOpen();
        if (!directory.mkdir()) throw new IOException("Cannot create private session directory");
        File executable = new File(app.getApplicationInfo().nativeLibraryDir, "libwan_bridge.so");
        child = new ProcessBuilder(executable.toString(), "--role", "client", "--base", String.valueOf(base),
                "--signal-dir", directory.toString(), "--stun", stun).redirectErrorStream(true).start();
        final Process process = child;
        new Thread(() -> {
            // Drain output throughout play, without retaining network addresses or ICE credentials.
            try (InputStream in = process.getInputStream()) {
                byte[] discard = new byte[2048];
                while (in.read(discard) != -1) { }
            } catch (IOException ignored) { }
        }, "FlashLink WAN bridge").start();
    }

    private String waitFile(String name, long deadline, int limit) throws Exception {
        File file = new File(directory, name);
        while (!file.isFile()) pause(deadline, 100);
        checkOpen();
        try (InputStream in = new FileInputStream(file)) { return read(in, limit); }
    }

    private void pause(long deadline, long millis) throws Exception {
        checkOpen();
        try {
            child.exitValue();
            throw new IOException("Bridge stopped");
        } catch (IllegalThreadStateException running) { }
        if (SystemClock.elapsedRealtime() >= deadline) throw new IOException("Direct connection timed out");
        Thread.sleep(millis);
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
                }
            }
            throw new IOException("Coordinator returned " + status);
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
        closed = true;
        if (child != null) child.destroy();
        File[] files = directory.listFiles();
        if (files != null) for (File file : files) file.delete();
        directory.delete();
    }
}
