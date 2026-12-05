// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.math.BigInteger;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.Locale;

/** Public settings shared by the phone and the Windows host. */
final class FlashLinkSignalProfile {
    final URI origin;
    final String pin, stun, alternate;

    FlashLinkSignalProfile(String url, String stun, String alternate, String pin, String pem)
            throws GeneralSecurityException {
        URI uri = URI.create(url);
        if (!"https".equals(uri.getScheme()) || uri.getHost() == null || uri.getUserInfo() != null
                || uri.getQuery() != null || uri.getFragment() != null || url.contains("%")
                || !(uri.getRawPath().isEmpty() || uri.getRawPath().equals("/"))
                || uri.getRawAuthority().endsWith(":") || uri.getPort() == 0 || uri.getPort() > 65535)
            throw new IllegalArgumentException("信令地址必须是 HTTPS 域名或 IP，可包含端口。");
        FlashLinkWanProbe.stunUri(stun);
        this.alternate = FlashLinkWanProbe.checkedAlternate(stun, alternate);
        String cert = pem.trim();
        if (!pin.matches("[0-9a-f]{64}") || !cert.matches("-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\\r\\n]+-----END CERTIFICATE-----"))
            throw new IllegalArgumentException("需要服务器公开证书及 SHA-256 指纹。");
        X509Certificate certificate = (X509Certificate) CertificateFactory.getInstance("X.509")
                .generateCertificate(new ByteArrayInputStream(cert.getBytes(StandardCharsets.US_ASCII)));
        byte[] digest = MessageDigest.getInstance("SHA-256").digest(certificate.getEncoded());
        if (!pin.equals(String.format(Locale.ROOT, "%064x", new BigInteger(1, digest))))
            throw new IllegalArgumentException("证书和 SHA-256 指纹不一致。");
        this.origin = uri;
        this.pin = pin;
        this.stun = stun;
    }
}
