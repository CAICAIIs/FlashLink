// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.Signature;
import java.security.spec.MGF1ParameterSpec;
import java.security.spec.PSSParameterSpec;
import java.util.Arrays;

public final class FlashLinkQuicSignerTest {
    private static void reject(FlashLinkQuicSigner signer, byte[] input) throws Exception {
        try {
            signer.sign(input);
            throw new AssertionError("Unexpected signature");
        } catch (GeneralSecurityException expected) { }
    }

    public static void main(String[] args) throws Exception {
        KeyPairGenerator generator = KeyPairGenerator.getInstance("RSA");
        generator.initialize(2048);
        KeyPair client = generator.generateKeyPair();
        FlashLinkQuicSigner signer = new FlashLinkQuicSigner(client.getPrivate(), client.getPublic());
        byte[] prefix = (" ".repeat(64) + "TLS 1.3, client CertificateVerify\0")
                .getBytes(StandardCharsets.US_ASCII);
        for (int hashSize : new int[]{32, 48}) {
            byte[] input = Arrays.copyOf(prefix, prefix.length + hashSize);
            input[input.length - 1] = 1;
            byte[] signature = signer.sign(input);
            Signature verifier = Signature.getInstance("RSASSA-PSS");
            verifier.setParameter(new PSSParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA256, 32, 1));
            verifier.initVerify(client.getPublic());
            verifier.update(input);
            if (!verifier.verify(signature)) throw new AssertionError("Wrong PSS parameters");
            input[input.length - 1] ^= 1;
            verifier.update(input);
            if (verifier.verify(signature)) throw new AssertionError("Wrong transcript");
        }
        byte[] input = Arrays.copyOf(prefix, prefix.length + 32);
        reject(new FlashLinkQuicSigner(client.getPrivate(), generator.generateKeyPair().getPublic()), input);
        reject(signer, null);
        reject(signer, "FlashLink-WAN/2".getBytes(StandardCharsets.US_ASCII));
        reject(signer, Arrays.copyOf(input, input.length - 1));
        reject(signer, Arrays.copyOf(input, input.length + 1));
        for (int i = 0; i < prefix.length; i++) {
            input[i] ^= 1;
            reject(signer, input);
            input[i] ^= 1;
        }
    }
}
