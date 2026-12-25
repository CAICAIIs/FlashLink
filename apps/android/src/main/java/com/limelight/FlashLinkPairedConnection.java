// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;
import android.os.Build;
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
        try (SSLSocket stream = connect(tls, host, base, binding, false)) {
            return exchange(stream, message, reply, readTimeoutMs);
        }
    }

    private static SSLSocket connect(SSLContext tls, String host, int base,
                                     FlashLinkDiscovery.RouteBinding binding, boolean offerLive) throws IOException {
        Socket raw = new Socket();
        try {
            if (binding != null) binding.bind(raw);
            raw.connect(new InetSocketAddress(host, base - 8), CONNECT_TIMEOUT_MS);
            raw.setSoTimeout(CONNECT_TIMEOUT_MS);
            SSLSocket stream = (SSLSocket) tls.getSocketFactory().createSocket(raw, host, base - 8, true);
            if (offerLive && Build.VERSION.SDK_INT >= 29) {
                SSLParameters params = stream.getSSLParameters();
                params.setApplicationProtocols(new String[]{FlashLinkAudioControl.LiveWire.ALPN});
                stream.setSSLParameters(params);
            }
            stream.startHandshake();
            return stream;
        } catch (IOException | RuntimeException error) {
            try { raw.close(); } catch (IOException cleanup) { error.addSuppressed(cleanup); }
            throw error;
        }
    }

    private static <T> T exchange(SSLSocket stream, String message, Reader<T> reply, int readTimeoutMs)
            throws IOException {
        if (Thread.currentThread().isInterrupted()) throw new IOException("Stream closed");
        stream.getOutputStream().write((message + "\n").getBytes(StandardCharsets.US_ASCII));
        stream.getOutputStream().flush();
        stream.setSoTimeout(readTimeoutMs);
        return reply.read(stream.getInputStream());
    }

    static final class LiveChannel extends FlashLinkAudioControl.LiveWire {
        private final SSLContext tls;
        private final String host, room;
        private final int base;
        private SSLSocket stream;

        LiveChannel(SSLContext tls, String host, int base, String room) {
            this.tls = tls;
            this.host = host;
            this.base = base;
            this.room = room;
        }

        @Override boolean active() {
            return Build.VERSION.SDK_INT >= 29 && "127.0.0.1".equals(host)
                    && FlashLinkWanRoute.ownsQuicChannel(room, base);
        }

        @Override void rejected() {
            FlashLinkWanRoute.rejectLiveChannel(room);
        }

        @Override String open(boolean offer) throws IOException {
            stream = connect(tls, host, base, null, offer);
            return Build.VERSION.SDK_INT >= 29 ? stream.getApplicationProtocol() : null;
        }

        @Override String report(String message) throws IOException {
            return exchange(stream, message, FlashLinkAudioControl::readLine, CONNECT_TIMEOUT_MS);
        }

        @Override void acknowledged(boolean persistent, long setupUs, long rttUs) {
            FlashLinkWanRoute.liveSample(room, base, persistent, setupUs, rttUs);
        }

        @Override void disconnect() {
            if (stream != null) {
                try { stream.close(); } catch (IOException ignored) { }
                stream = null;
            }
        }
    }
}
