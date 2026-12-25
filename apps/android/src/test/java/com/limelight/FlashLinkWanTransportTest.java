// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HexFormat;

public final class FlashLinkWanTransportTest {
    private static final String BASE = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
    private static final String NAME = "a=x-flashlink-transport:";
    private static final String OFFER = NAME + "1 offer bridge-v1";
    private static final String HASH = "b64a24d331d06c22b0b0490c1b26751ad88cc958becf0fd6e84f6dc6eabeec02";
    private static final String ANSWER = NAME + "1 answer bridge-v1 selected=bridge-v1 offer-sha256=" + HASH;

    private static String session(String attribute) {
        return BASE.replace("m=", attribute + "\r\nm=");
    }

    private static void rejects(Runnable operation) {
        try {
            operation.run();
            throw new AssertionError("unexpected legacy fallback or selection");
        } catch (IllegalArgumentException expected) { }
    }

    public static void main(String[] args) throws Exception {
        assert FlashLinkWanTransport.answerPauseMillis(1) == 150;
        assert FlashLinkWanTransport.answerPauseMillis(2) == 350;
        assert FlashLinkWanTransport.answerPauseMillis(3) == 650;
        assert FlashLinkWanTransport.answerPauseMillis(4) == 1150;
        assert FlashLinkWanTransport.answerPauseMillis(50) == 1150;
        // Same offer and byte-exact answer vector as the Rust transport tests.
        String offer = FlashLinkWanTransport.offer(BASE, false);
        assert offer.equals(session(OFFER));
        assert HASH.equals(HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256")
                .digest(offer.getBytes(StandardCharsets.UTF_8))));
        assert FlashLinkWanTransport.offer(BASE, true).equals(offer +
                "a=x-flashlink-relay:1\r\na=x-flashlink-client-turn:1\r\n");
        rejects(() -> FlashLinkWanTransport.offer(offer, false));
        rejects(() -> FlashLinkWanTransport.offer(BASE + "a=FlashLink-QUIC/1 offer quic-v2 direct\r\n", false));
        rejects(() -> FlashLinkWanTransport.selection(HASH, session("a=opaque:FlAsHlInK-qUiC/1 answer")));
        rejects(() -> FlashLinkWanTransport.offer(BASE + "x".repeat(32768 - BASE.length()), false));

        FlashLinkWanTransport.Selection choice = FlashLinkWanTransport.selection(HASH, session(ANSWER));
        assert choice.readyEvent("ipv6").equals("bridge_ready path=ice_direct transport=bridge-v1 fallback=none");
        assert choice.readyEvent("relay").equals("bridge_ready path=personal_turn transport=bridge-v1 fallback=none");
        rejects(() -> choice.readyEvent("relay\n192.0.2.1"));
        assert FlashLinkWanTransport.selection(HASH, BASE).readyEvent("ipv4")
                .equals("bridge_ready path=ice_direct transport=bridge-v1 fallback=legacy_peer");
        assert FlashLinkWanTransport.selection(HASH, session(ANSWER.replace("answer ", "answer future,"))) == choice;
        assert FlashLinkWanTransport.selection(HASH, session(ANSWER.replace("answer ", "answer quic-v2,")))
                .readyEvent("ipv4").equals("bridge_ready path=ice_direct transport=bridge-v1 fallback=quic_unavailable");
        for (String bad : new String[]{OFFER, NAME, " " + ANSWER, ANSWER.toUpperCase(),
                ANSWER + "\r\n" + ANSWER, ANSWER + " extra", ANSWER.replace(":1 ", ":2 "),
                ANSWER.replace("answer ", "answer bridge-v1,"), ANSWER.replace(HASH, "0".repeat(64)),
                ANSWER.replace("answer bridge-v1", "answer quic-v2"),
                ANSWER.replace("selected=bridge-v1", "selected=quic-v2")}) {
            rejects(() -> FlashLinkWanTransport.selection(HASH, session(bad)));
        }
        rejects(() -> FlashLinkWanTransport.selection(HASH, BASE + ANSWER));
        rejects(() -> FlashLinkWanTransport.selection(HASH, "v=0\r\n"));
        rejects(() -> FlashLinkWanTransport.selection(HASH, BASE + "m=video 9\r\n"));
    }
}
