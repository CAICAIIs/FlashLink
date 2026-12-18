// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Loaded lazily only after an explicit debug override. Never export a client private key. */
final class FlashLinkQuicTunnel {
    static { System.loadLibrary("flashlink_client"); }

    private FlashLinkQuicTunnel() {}

    static native long create();
    static native String connect(long handle, String offer, String answer, String expectedSession,
                                 String hostFingerprint, String endpoint, int localBase,
                                 byte[] clientCertDer, FlashLinkQuicSigner signer);
    static native String stats(long handle);
    static native void close(long handle);
}
