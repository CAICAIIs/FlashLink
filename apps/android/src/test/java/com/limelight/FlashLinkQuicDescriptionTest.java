// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import com.limelight.FlashLinkQuicDescription.Wire;
import java.net.Inet6Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.HexFormat;

public final class FlashLinkQuicDescriptionTest {
    private static final String HASH = "b90a67ff34fdd85cbf2fd0530d1cb12c1b95765d7fb805ea5003118aee68067e";
    private static final String ANSWER = "FlashLink-QUIC/1 answer quic-v2 direct " + HASH;
    private static final String CAP = "paired-transport-v2";
    private static final String ICE = "paired-quic-ice-v1";
    private static final String TURN = "paired-quic-ice-turn-v1";

    private static void rejects(Runnable action) {
        try {
            action.run();
            throw new AssertionError("unexpected acceptance or fallback");
        } catch (IllegalArgumentException expected) { }
    }

    private static void quicOnlyHost() {
        HashMap<String, Object> fields = new HashMap<>();
        assert !FlashLinkQuicDescription.hostQuicOnly(fields::get);
        fields.put("pairedQuicOnlyV1", false);
        assert !FlashLinkQuicDescription.hostQuicOnly(fields::get);
        fields.put("pairedQuicOnlyV1", true);
        rejects(() -> FlashLinkQuicDescription.hostQuicOnly(fields::get));
        String[] required = {"pairedQuicIceV1", "pairedQuicIceTurnV1", "clientTurnSupported", "relaySupported"};
        for (String key : required) fields.put(key, true);
        assert FlashLinkQuicDescription.hostQuicOnly(fields::get);
        for (String key : required) {
            fields.remove(key);
            rejects(() -> FlashLinkQuicDescription.hostQuicOnly(fields::get));
            for (Object bad : new Object[]{false, "true", 1, new Object()}) {
                fields.put(key, bad);
                rejects(() -> FlashLinkQuicDescription.hostQuicOnly(fields::get));
            }
            fields.put(key, true);
        }
        fields.put("pairedQuicOnlyV1", "true");
        rejects(() -> FlashLinkQuicDescription.hostQuicOnly(fields::get));
        fields.remove("pairedQuicOnlyV1");
        assert !FlashLinkQuicDescription.hostQuicOnly(fields::get);
        fields.put("relaySupported", "false");
        rejects(() -> FlashLinkQuicDescription.hostQuicOnly(fields::get));
    }

    public static void main(String[] args) throws Exception {
        quicOnlyHost();
        InetSocketAddress known = new InetSocketAddress(InetAddress.getByName("192.0.2.22"), 443);
        FlashLinkTurn forced = new FlashLinkTurn("turn.example", 3478, "user", "password", true);
        assert FlashLinkQuicDescription.eligible(true, true, null, known);
        assert !FlashLinkQuicDescription.eligible(false, true, null, known);
        assert !FlashLinkQuicDescription.eligible(true, false, null, known);
        assert !FlashLinkQuicDescription.eligible(true, true, null, null);
        assert !FlashLinkQuicDescription.eligible(true, true, forced, known);

        assert FlashLinkQuicDescription.supports(2, new String[]{"unknown", CAP}, Wire.DIRECT);
        assert !FlashLinkQuicDescription.supports(2, new String[]{"paired-v2", "paired-transport-v1"}, Wire.DIRECT);
        for (Wire wire : Wire.values()) {
            String[] all = {CAP, ICE, TURN};
            assert FlashLinkQuicDescription.supports(2, all, wire);
            for (String cap : all)
                assert FlashLinkQuicDescription.supports(2, new String[]{cap}, wire) == cap.equals(wire.capability);
            rejects(() -> FlashLinkQuicDescription.supports("2", all, wire));
            rejects(() -> FlashLinkQuicDescription.supports(1, all, wire));
            for (Object[] bad : new Object[][]{{CAP, CAP}, {ICE, ICE}, {TURN, TURN}, {ICE, "bad value"}, {CAP, true}, new Object[65]})
                rejects(() -> FlashLinkQuicDescription.supports(2, bad, wire));
        }
        assert FlashLinkQuicDescription.hostSupports(true, 1032);
        assert !FlashLinkQuicDescription.hostSupports(false, 65514);
        assert !FlashLinkQuicDescription.hostSupports(null, 47989);
        rejects(() -> FlashLinkQuicDescription.hostSupports("true", 47989));
        rejects(() -> FlashLinkQuicDescription.hostSupports(true, "47989"));
        rejects(() -> FlashLinkQuicDescription.hostSupports(true, 1031));
        rejects(() -> FlashLinkQuicDescription.hostSupports(null, 65515));
        assert !FlashLinkQuicDescription.optionalFlag(null);
        assert FlashLinkQuicDescription.optionalFlag(true);
        assert !FlashLinkQuicDescription.optionalFlag(false);
        for (Object bad : new Object[]{"true", "false", 0, 1, new Object()})
            rejects(() -> FlashLinkQuicDescription.optionalFlag(bad));
        for (Boolean client : new Boolean[]{null, true, false}) {
            for (Boolean relay : new Boolean[]{null, true, false})
                assert FlashLinkQuicDescription.hostRelay(client, relay)
                        == (Boolean.TRUE.equals(client) && Boolean.TRUE.equals(relay));
        }
        for (Object bad : new Object[]{"true", "false", 1, ""}) {
            rejects(() -> FlashLinkQuicDescription.hostRelay(bad, true));
            rejects(() -> FlashLinkQuicDescription.hostRelay(false, bad));
        }

        assert HASH.equals(HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256")
                .digest(FlashLinkQuicDescription.OFFER.getBytes(StandardCharsets.UTF_8))));
        String endpoint = FlashLinkQuicDescription.endpoint(known);
        assert endpoint.equals("192.0.2.22:443");
        String answer = ANSWER + " " + endpoint + " 47989";
        FlashLinkQuicDescription.checkAnswer(answer, HASH, endpoint, 47989);
        for (String invalid : new String[]{answer + " ", answer + "\n", answer + " relay", answer.replace("443", "444"),
                answer.replace("direct", "relay"), answer.replace("quic-v2", "bridge-v1"), answer.replace("47989", "47990"),
                answer.replace(HASH, "0".repeat(64)), answer.replace(endpoint, "server.example:443"), "v=0\r\n"})
            rejects(() -> FlashLinkQuicDescription.checkAnswer(invalid, HASH, endpoint, 47989));

        String header = "FlashLink-QUIC/1 answer quic-v2 ice-udp " + HASH + " 47989\r\n";
        String reply = header + "a=ice-ufrag:abcd\r\n"; // JNI separately validates the complete body.
        FlashLinkQuicDescription.checkIceAnswer(reply, HASH, 47989, Wire.ICE);
        String turnReply = reply.replace("ice-udp", "ice-turn-udp");
        FlashLinkQuicDescription.checkIceAnswer(turnReply, HASH, 47989, Wire.TURN);
        rejects(() -> FlashLinkQuicDescription.checkIceAnswer(turnReply, HASH, 47989, Wire.ICE));
        rejects(() -> FlashLinkQuicDescription.checkIceAnswer(reply, HASH, 47989, Wire.TURN));
        rejects(() -> FlashLinkQuicDescription.checkIceAnswer(turnReply, HASH, 47990, Wire.TURN));
        for (String bad : new String[]{header, answer, reply.replace(HASH, "a".repeat(64)),
                reply.replace("47989", "47990"), reply.replace("ice-udp", "direct"),
                reply.replace("answer", "offer"), reply.replace("\r\n", "\n")})
            rejects(() -> FlashLinkQuicDescription.checkIceAnswer(bad, HASH, 47989, Wire.ICE));
        rejects(() -> FlashLinkQuicDescription.checkAnswer(reply, HASH, endpoint, 47989));

        for (String ip : new String[]{"::1", "2001:db8::", "2001:db8::f:0:0:1", "2001:db8:0:1:2:3:4:5"}) {
            InetSocketAddress address = new InetSocketAddress(InetAddress.getByName(ip), 65535);
            assert FlashLinkQuicDescription.endpoint(address).equals("[" + ip + "]:65535");
        }
        for (String ip : new String[]{"0.0.0.0", "224.0.0.1", "255.255.255.255", "::", "ff02::1"}) {
            InetSocketAddress invalid = new InetSocketAddress(InetAddress.getByName(ip), 443);
            rejects(() -> FlashLinkQuicDescription.endpoint(invalid));
        }
        Inet6Address scoped = Inet6Address.getByAddress(null, InetAddress.getByName("fe80::1").getAddress(), 4);
        byte[] mapped = HexFormat.of().parseHex("00000000000000000000ffffc0000216");
        Inet6Address v4mapped = Inet6Address.getByAddress(null, mapped, 0);
        rejects(() -> FlashLinkQuicDescription.endpoint(new InetSocketAddress(v4mapped, 443)));
        rejects(() -> FlashLinkQuicDescription.endpoint(new InetSocketAddress(scoped, 443)));
        rejects(() -> FlashLinkQuicDescription.endpoint(new InetSocketAddress(known.getAddress(), 0)));
        rejects(() -> FlashLinkQuicDescription.endpoint(InetSocketAddress.createUnresolved("host.test", 443)));
    }
}
