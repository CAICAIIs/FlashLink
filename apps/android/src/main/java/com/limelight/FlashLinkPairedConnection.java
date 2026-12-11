// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.Principal;
import java.security.PrivateKey;
import java.security.MessageDigest;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import javax.net.ssl.*;

final class FlashLinkPairedConnection {
    private static final int CONNECT_TIMEOUT_MS = 1800;

    static SSLContext authenticatedTls(Context app, byte[] serverCert) throws Exception {
        LimelightCryptoProvider identity = PlatformBinding.getCryptoProvider(app);
        X509KeyManager key = new X509KeyManager() {
            public String chooseClientAlias(String[] types, Principal[] issuers, Socket socket) { return "paired"; }
            public String chooseServerAlias(String type, Principal[] issuers, Socket socket) { return null; }
            public String[] getClientAliases(String type, Principal[] issuers) { return new String[]{"paired"}; }
            public String[] getServerAliases(String type, Principal[] issuers) { return null; }
            public PrivateKey getPrivateKey(String name) { return identity.getClientPrivateKey(); }
            public X509Certificate[] getCertificateChain(String name) { return new X509Certificate[]{identity.getClientCertificate()}; }
        };
        X509TrustManager pinned = new X509TrustManager() {
            public X509Certificate[] getAcceptedIssuers() { return new X509Certificate[0]; }
            public void checkClientTrusted(X509Certificate[] chain, String type) throws CertificateException {
                throw new CertificateException("Expected host");
            }
            public void checkServerTrusted(X509Certificate[] chain, String type) throws CertificateException {
                if (chain.length == 0 || !MessageDigest.isEqual(serverCert, chain[0].getEncoded()))
                    throw new CertificateException("Host identity changed");
            }
        };
        SSLContext tls = SSLContext.getInstance("TLS");
        tls.init(new KeyManager[]{key}, new TrustManager[]{pinned}, null);
        return tls;
    }

    interface Reader<T> { T read(InputStream input) throws IOException; }

    static <T> T exchange(SSLContext tls, String host, int base, String message, Reader<T> reply) throws IOException {
        return exchange(tls, host, base, message, reply, CONNECT_TIMEOUT_MS, null);
    }

    static <T> T exchange(SSLContext tls, String host, int base, String message,
                          Reader<T> reply, FlashLinkDiscovery.RouteBinding binding) throws IOException {
        return exchange(tls, host, base, message, reply, CONNECT_TIMEOUT_MS, binding);
    }

    static <T> T exchange(SSLContext tls, String host, int base, String message,
                          Reader<T> reply, int readTimeoutMs) throws IOException {
        return exchange(tls, host, base, message, reply, readTimeoutMs, null);
    }

    static <T> T exchange(SSLContext tls, String host, int base, String message,
                          Reader<T> reply, int readTimeoutMs,
                          FlashLinkDiscovery.RouteBinding binding) throws IOException {
        try (Socket raw = new Socket()) {
            if (binding != null) binding.bind(raw);
            raw.connect(new InetSocketAddress(host, base - 8), CONNECT_TIMEOUT_MS);
            raw.setSoTimeout(CONNECT_TIMEOUT_MS);
            try (SSLSocket stream = (SSLSocket) tls.getSocketFactory().createSocket(raw, host, base - 8, true)) {
                stream.startHandshake();
                if (Thread.currentThread().isInterrupted()) throw new IOException("Stream closed");
                stream.getOutputStream().write((message + "\n").getBytes(StandardCharsets.US_ASCII));
                stream.getOutputStream().flush();
                stream.setSoTimeout(readTimeoutMs);
                return reply.read(stream.getInputStream());
            }
        }
    }
}
