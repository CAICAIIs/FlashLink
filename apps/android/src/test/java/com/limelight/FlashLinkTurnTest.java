// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkTurnTest {
    public static void main(String[] args) {
        FlashLinkTurn v4 = FlashLinkTurn.fromInput("turn:relay.example?transport=udp", "user", "p:a ss", false);
        assert v4.address().equals("relay.example:3478");
        assert v4.password.equals("p:a ss");
        assert !v4.relayOnly;
        FlashLinkTurn v6 = FlashLinkTurn.fromInput("[2001:db8::1]:12345", "user", "pw", true);
        assert v6.relayOnly;
        assert v6.host.equals("2001:db8::1") && v6.address().equals("[2001:db8::1]:12345");
        assert new FlashLinkTurn("2001:db8::1", 3478, "user", "pw", true).relayOnly;
        for (String invalid : new String[]{"turns:relay", "udp://relay", "turn:relay:0", "relay:65536",
                "user@relay", "turn:relay?transport=tcp", "relay/path", "relay:", ""}) {
            try {
                FlashLinkTurn.fromInput(invalid, "user", "pw", false);
                throw new AssertionError(invalid);
            } catch (IllegalArgumentException expected) { }
        }
        for (String secret : new String[]{"", "x\ny", "a".repeat(257)}) {
            try {
                FlashLinkTurn.fromInput("turn.example", "user", secret, true);
                throw new AssertionError();
            } catch (IllegalArgumentException expected) { }
        }
    }
}
