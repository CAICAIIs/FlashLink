// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

/** Loaded lazily after selection. Never export a client private key. */
final class FlashLinkQuicTunnel {
    static { System.loadLibrary("flashlink_client"); }

    private FlashLinkQuicTunnel() {}

    static native boolean iceAvailable();
    static native long create();
    static native String connect(long handle, String offer, String answer, String expectedSession,
                                 String hostFingerprint, String endpoint, int localBase,
                                 byte[] clientCertDer, FlashLinkQuicSigner signer, boolean automatic);
    static native String iceOffer(long handle, String stun);
    static native String iceOfferObserved(long handle, String stun, String alternate, boolean allowSilentCheck);
    static native String iceMapping(long handle);
    static native String turnOffer(long handle, String url, String username, String password);
    static native String connectIceForSession(long handle, String offer, String answer, String expectedSession,
                                              String hostFingerprint, int localBase, byte[] clientCertDer,
                                              FlashLinkQuicSigner signer, boolean backup);
    static native int iceNominationMillis(long handle);
    static native int quicHandshakeMillis(long handle);
    static native int videoPacketSize(long handle);
    static native String stats(long handle);
    static native String metrics(long handle);
    static native void close(long handle);
}
