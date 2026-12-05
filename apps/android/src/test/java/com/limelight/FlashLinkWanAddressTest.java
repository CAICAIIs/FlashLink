// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

public final class FlashLinkWanAddressTest {
    public static void main(String[] args) {
        check("203.0.113.5", "203.0.113.5", 49500);
        check("home.example.org:49600", "home.example.org", 49600);
        check("2001:db8::7", "2001:db8::7", 49500);
        check("[2001:db8::7]:50000", "2001:db8::7", 50000);
        for (String bad : new String[]{"localhost", "[::1]", "127.0.0.1", "123456789", "pc.example:123",
                "pc.example:65515", "pc.example:", "300.0.0.1", "pc.example/?port=1", "pc.example#x",
                "https://pc.example", "a@pc.example", "2001:db8]:49999", "[fe80::1%3]"}) {
            try {
                FlashLinkWanAddress.parse(bad, 49500);
                throw new AssertionError(bad);
            } catch (IllegalArgumentException expected) { }
        }
    }

    private static void check(String input, String host, int port) {
        FlashLinkWanAddress address = FlashLinkWanAddress.parse(input, 49500);
        assert host.equals(address.host);
        assert port == address.port;
    }
}
