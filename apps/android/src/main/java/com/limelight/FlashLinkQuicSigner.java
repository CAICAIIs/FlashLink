// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.InvalidKeyException;
import java.security.NoSuchAlgorithmException;
import java.security.PrivateKey;
import java.security.PublicKey;
import java.security.Signature;
import java.security.SignatureException;
import java.security.spec.MGF1ParameterSpec;
import java.security.spec.PSSParameterSpec;

/** Platform half of the paired QUIC client signer. No private key encoding is required. */
final class FlashLinkQuicSigner {
    private static final byte[] CONTEXT =
            "TLS 1.3, client CertificateVerify\0".getBytes(StandardCharsets.US_ASCII);
    private static final PSSParameterSpec PSS = new PSSParameterSpec(
            "SHA-256", "MGF1", MGF1ParameterSpec.SHA256, 32, 1);
    private final PrivateKey key;
    private final PublicKey paired;

    FlashLinkQuicSigner(PrivateKey key, PublicKey paired) throws InvalidKeyException {
        if (key == null || paired == null || !"RSA".equals(key.getAlgorithm())
                || !"RSA".equals(paired.getAlgorithm())) {
            throw new InvalidKeyException("Expected paired RSA identity");
        }
        this.key = key;
        this.paired = paired;
    }

    // RFC 8446 §4.4.3. Never expose a generic signing oracle to the transport.
    // The handshake transcript may use SHA-384 even with rsa_pss_rsae_sha256.
    byte[] sign(byte[] message) throws GeneralSecurityException {
        int prefix = 64 + CONTEXT.length;
        if (message == null || (message.length != prefix + 32 && message.length != prefix + 48)) {
            throw new SignatureException("Invalid CertificateVerify length");
        }
        byte[] input = message.clone();
        for (int i = 0; i < prefix; i++) {
            if (input[i] != (i < 64 ? 0x20 : CONTEXT[i - 64])) {
                throw new SignatureException("Expected TLS 1.3 client CertificateVerify");
            }
        }
        Signature signer = pss();
        signer.initSign(key);
        signer.update(input);
        byte[] signature = signer.sign();

        Signature verifier = pss();
        verifier.initVerify(paired);
        verifier.setParameter(PSS);
        verifier.update(input);
        if (!verifier.verify(signature)) throw new InvalidKeyException("Signature differs from paired identity");
        return signature;
    }

    private static Signature pss() throws GeneralSecurityException {
        try {
            // AndroidKeyStore exposes a fixed SHA-256/MGF1-SHA256/32-byte-salt scheme.
            return Signature.getInstance("SHA256withRSA/PSS");
        } catch (NoSuchAlgorithmException unsupportedName) {
            // JCA providers using the generic PSS name require the same parameters explicitly.
            Signature signature = Signature.getInstance("RSASSA-PSS");
            signature.setParameter(PSS);
            return signature;
        }
    }
}
