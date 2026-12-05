// SPDX-License-Identifier: GPL-3.0-only
package org.flashlink.wanprobe;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.NetworkCapabilities;
import android.os.SystemClock;
import org.json.JSONObject;
import java.io.*;
import java.net.URI;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.security.cert.*;
import javax.net.ssl.*;
import java.util.concurrent.TimeUnit;
import java.util.function.Consumer;

final class ProbeSession {
    static final class Failure extends IOException {
        Failure(String message) { super(message); }
    }

    private final Context app;
    private final Consumer<String> report;
    private String token;
    private URI roomUrl;
    private SSLSocketFactory tls;

    ProbeSession(Context app, Consumer<String> report) {
        this.app = app;
        this.report = report;
    }

    void run(String json) throws Exception {
        JSONObject invite = new JSONObject(json);
        URI server = new URI(invite.getString("server"));
        String room = invite.getString("room");
        token = invite.getString("token");
        String pin = invite.getString("pin");
        if (!"https".equals(server.getScheme()) || server.getHost() == null || server.getUserInfo() != null
                || server.getQuery() != null || server.getFragment() != null
                || !(server.getPath().isEmpty() || server.getPath().equals("/"))
                || !room.matches("[a-f0-9]{32}") || !token.matches("[a-f0-9]{64}") || !pin.matches("[A-Fa-f0-9]{64}"))
            throw new Failure("邀请地址或凭据格式有误");
        String stun = invite.getString("stun");
        if (stun.length() > 300 || !stun.startsWith("stun:")) throw new Failure("STUN 地址格式有误");
        int mbps = invite.getInt("mbps"), seconds = invite.getInt("seconds");
        if (mbps < 1 || mbps > 100 || seconds < 1 || seconds > 120) throw new Failure("测试参数超出范围");
        roomUrl = server.resolve("/v1/rooms/" + room + "/");
        tls = pinCertificate(pin);
        ConnectivityManager cm = app.getSystemService(ConnectivityManager.class);
        NetworkCapabilities caps = cm.getNetworkCapabilities(cm.getActiveNetwork());
        report.accept("network=" + (caps == null ? "unknown" :
                caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) ? "vpn" :
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) ? "cellular" :
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ? "wifi" : "other"));
        long deadline = SystemClock.elapsedRealtime() + 90000;
        byte[] offer;
        while ((offer = exchange("offer", null)) == null) pauseUntil(deadline);
        Path dir = Files.createTempDirectory(app.getCacheDir().toPath(), "wan-");
        Path remote = dir.resolve("remote.sdp"), local = dir.resolve("local.sdp");
        Process child = null;
        Thread reader = null;
        try {
            // No native process can see the file until it has been completely written.
            Files.write(remote, offer);
            String executable = new File(app.getApplicationInfo().nativeLibraryDir, "libwan_probe.so").getPath();
            child = new ProcessBuilder(executable, "--role", "client", "--signal-dir", dir.toString(),
                    "--stun", stun, "--mbps", Integer.toString(mbps), "--seconds", Integer.toString(seconds))
                    .redirectErrorStream(true).start();
            final Process running = child;
            reader = new Thread(() -> {
                try (BufferedReader stream = new BufferedReader(new InputStreamReader(running.getInputStream(), StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = stream.readLine()) != null) report.accept(line);
                } catch (IOException ignored) { }
            }, "probe-output");
            reader.start();
            deadline = SystemClock.elapsedRealtime() + 60000;
            while (!Files.isRegularFile(local)) {
                if (!child.isAlive()) throw new Failure("探针在生成应答前退出");
                pauseUntil(deadline);
            }
            try (InputStream answer = Files.newInputStream(local)) {
                exchange("answer", readBounded(answer, 32768));
            }
            if (!child.waitFor(seconds + 100L, TimeUnit.SECONDS)) throw new Failure("等待探针完成超时");
            if (child.exitValue() != 0) throw new Failure("探针退出码 " + child.exitValue());
        } finally {
            if (child != null) child.destroyForcibly();
            if (reader != null) reader.join(3000);
            File[] files = dir.toFile().listFiles();
            if (files != null) for (File file : files) file.delete();
            dir.toFile().delete();
        }
    }

    private static void pauseUntil(long deadline) throws Exception {
        if (SystemClock.elapsedRealtime() >= deadline) throw new Failure("等待直连协商超时");
        Thread.sleep(300);
    }

    private byte[] exchange(String name, byte[] body) throws Exception {
        URL url = roomUrl.resolve(name).toURL();
        HttpsURLConnection conn = (HttpsURLConnection) url.openConnection();
        try {
            conn.setInstanceFollowRedirects(false);
            conn.setSSLSocketFactory(tls);
            conn.setConnectTimeout(5000);
            conn.setReadTimeout(5000);
            conn.setUseCaches(false);
            conn.setRequestProperty("Authorization", "Bearer " + token);
            if (body != null) {
                conn.setRequestMethod("PUT");
                conn.setDoOutput(true);
                conn.setFixedLengthStreamingMode(body.length);
                conn.setRequestProperty("Content-Type", "application/sdp");
                try (OutputStream out = conn.getOutputStream()) { out.write(body); }
            }
            int code = conn.getResponseCode();
            if (code == 204) return null;
            if (body == null && code == 200) {
                try (InputStream in = conn.getInputStream()) { return readBounded(in, 32768); }
            }
            throw new Failure("协商服务 HTTP " + code);
        } finally { conn.disconnect(); }
    }

    private static SSLSocketFactory pinCertificate(String pin) throws Exception {
        final byte[] expected = new byte[32];
        for (int i = 0; i < 32; ++i) expected[i] = (byte) Integer.parseInt(pin.substring(2*i, 2*i+2), 16);
        X509TrustManager trust = new X509TrustManager() {
            public X509Certificate[] getAcceptedIssuers() { return new X509Certificate[0]; }
            public void checkClientTrusted(X509Certificate[] c, String a) throws CertificateException { throw new CertificateException(); }
            public void checkServerTrusted(X509Certificate[] chain, String auth) throws CertificateException {
                if (chain == null || chain.length == 0) throw new CertificateException("Missing certificate");
                chain[0].checkValidity();
                try {
                    byte[] actual = MessageDigest.getInstance("SHA-256").digest(chain[0].getEncoded());
                    if (!MessageDigest.isEqual(expected, actual)) throw new CertificateException("Certificate pin mismatch");
                } catch (NoSuchAlgorithmException e) { throw new CertificateException(e); }
            }
        };
        SSLContext ctx = SSLContext.getInstance("TLS");
        ctx.init(null, new TrustManager[]{trust}, null);
        // HttpsURLConnection's standard host/SAN verifier stays active.
        return ctx.getSocketFactory();
    }

    static byte[] readBounded(InputStream in, int limit) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[2048];
        int n;
        while ((n = in.read(buf)) != -1) {
            if (out.size() + n > limit) throw new Failure("输入文件过大");
            out.write(buf, 0, n);
        }
        return out.toByteArray();
    }
}
