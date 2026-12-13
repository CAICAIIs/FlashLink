// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.math.BigInteger;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.util.Base64;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

public final class FlashLinkSignalProfileTest {
    private static void reject(String url, String stun, String alternate, String pin, String pem) {
        try {
            new FlashLinkSignalProfile(url, stun, alternate, pin, pem);
            throw new AssertionError("accepted invalid profile");
        } catch (IllegalArgumentException | GeneralSecurityException expected) { }
    }

    public static void main(String[] args) throws Exception {
        Matcher fixture = Pattern.compile("\"cert\"\\s*:\\s*\"([^\"]+)\"").matcher(
                Files.readString(Path.of("crates/wan-signaling/tests/offer.json")));
        assert fixture.find();
        String pem = "-----BEGIN CERTIFICATE-----\n" + fixture.group(1) + "\n-----END CERTIFICATE-----";
        byte[] digest = MessageDigest.getInstance("SHA-256").digest(Base64.getDecoder().decode(fixture.group(1)));
        String pin = String.format("%064x", new BigInteger(1, digest));
        String url = "https://signal.example:8443", stun = "stun:stun.example:3478";
        FlashLinkSignalProfile first = new FlashLinkSignalProfile(url, stun, "", pin, pem);
        assert first.origin.resolve("/v2/exchange").toString().equals(url + "/v2/exchange");
        assert first.pin.equals(pin) && first.stun.equals(stun) && first.alternate.isEmpty();
        FlashLinkSignalProfile ipv6 = new FlashLinkSignalProfile("https://[2001:db8::1]/",
                stun, "stun:[2001:db8::2]", pin, pem);
        assert ipv6.alternate.equals("stun:[2001:db8::2]");
        FlashLinkReconnect retry = new FlashLinkReconnect();
        retry.playbackScope = FlashLinkReconnect.scope("host", "uuid", "client", "uid", first, null, "");
        assert retry.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid",
                new FlashLinkSignalProfile(url, stun, "", pin, pem), null, ""));
        assert !retry.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", ipv6, null, ""));
        assert !retry.samePlayback(FlashLinkReconnect.scope("host", "uuid", "client", "uid", null, null, ""));
        for (String origin : new String[]{"http://signal.example", url + "?x", url + "/path", url + "#x",
                "https://user@signal.example", "https://example:0", "https://example:65536", "https://example:"})
            reject(origin, stun, "", pin, pem);
        reject(url, "turn:relay.example", "", pin, pem);
        reject(url, stun, "stun:STUN.EXAMPLE", pin, pem);
        reject(url, stun, "", "0".repeat(64), pem);
        reject(url, stun, "", pin, pem + "\n" + pem);
    }
}
