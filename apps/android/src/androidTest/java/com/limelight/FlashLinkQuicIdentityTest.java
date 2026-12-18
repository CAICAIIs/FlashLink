// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.Instrumentation;
import android.os.Bundle;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import com.limelight.binding.PlatformBinding;
import com.limelight.nvstream.http.LimelightCryptoProvider;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.PrivateKey;
import java.security.SecureRandom;
import java.security.Signature;
import java.security.cert.Certificate;
import java.security.spec.MGF1ParameterSpec;
import java.security.spec.PSSParameterSpec;
import java.util.Arrays;

/** Runs inside a disposable debug app. Never returns the key, certificate or signature. */
public final class FlashLinkQuicIdentityTest extends Instrumentation {
    @Override public void onCreate(Bundle args) {
        super.onCreate(args);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        String stage = "pairing-provider";
        try {
            LimelightCryptoProvider identity = PlatformBinding.getCryptoProvider(getTargetContext());
            Certificate paired = identity.getClientCertificate();
            LimelightCryptoProvider reopened = PlatformBinding.getCryptoProvider(getTargetContext());
            if (!paired.equals(reopened.getClientCertificate())) throw new AssertionError("Identity changed");
            check(reopened.getClientPrivateKey(), paired);

            stage = "keystore-pss";
            checkKeyStore(KeyProperties.SIGNATURE_PADDING_RSA_PSS, paired);
            stage = "keystore-pkcs1-only";
            checkKeyStore(KeyProperties.SIGNATURE_PADDING_RSA_PKCS1, paired);
            result.putString("quic_identity", "passed");
            finish(-1, result);
        } catch (Throwable failure) {
            result.putString("failure", stage + " " + failure.getClass().getName());
            finish(0, result);
        }
    }

    private static void checkKeyStore(String padding, Certificate paired) throws Exception {
        String alias = "flashlink-quic-test";
        KeyStore store = KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if (store.containsAlias(alias)) throw new AssertionError("Key already exists");
        KeyPairGenerator generator = KeyPairGenerator.getInstance("RSA", "AndroidKeyStore");
        generator.initialize(new KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                .setKeySize(2048).setDigests(KeyProperties.DIGEST_SHA256)
                .setSignaturePaddings(padding).build());
        KeyPair pair = generator.generateKeyPair();
        try {
            Certificate own = store.getCertificate(alias);
            if (KeyProperties.SIGNATURE_PADDING_RSA_PSS.equals(padding)) {
                check(pair.getPrivate(), own);
                // A valid key is still not the paired identity.
                reject(pair.getPrivate(), paired);
            } else {
                // Even a matching certificate must not enable PKCS#1 v1.5 fallback.
                reject(pair.getPrivate(), own);
            }
        } finally {
            store.deleteEntry(alias);
        }
    }

    private static void reject(PrivateKey key, Certificate certificate) throws GeneralSecurityException {
        FlashLinkQuicSigner signer = new FlashLinkQuicSigner(key, certificate.getPublicKey());
        try {
            signer.sign(message(32));
            throw new AssertionError("Unexpected signature");
        } catch (GeneralSecurityException expected) { }
    }

    private static byte[] message(int hashSize) {
        byte[] context = "TLS 1.3, client CertificateVerify\0".getBytes(StandardCharsets.US_ASCII);
        byte[] input = new byte[64 + context.length + hashSize];
        new SecureRandom().nextBytes(input);
        Arrays.fill(input, 0, 64, (byte) ' ');
        System.arraycopy(context, 0, input, 64, context.length);
        return input;
    }

    private static void check(PrivateKey key, Certificate certificate) throws GeneralSecurityException {
        FlashLinkQuicSigner signer = new FlashLinkQuicSigner(key, certificate.getPublicKey());
        for (int hashSize : new int[]{32, 48}) {
            byte[] input = message(hashSize);
            byte[] signature = signer.sign(input);
            Signature verifier = Signature.getInstance("SHA256withRSA/PSS");
            verifier.initVerify(certificate.getPublicKey());
            verifier.setParameter(new PSSParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA256, 32, 1));
            verifier.update(input);
            if (!verifier.verify(signature)) throw new AssertionError("Wrong RSA-PSS parameters");
        }
    }
}
