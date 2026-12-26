// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

public final class FlashLinkQuicExperimentTest {
    private static final String PIN = "ab".repeat(32);

    private static byte[] scope(FlashLinkQuicExperiment experiment) throws Exception {
        return FlashLinkReconnect.scope(PIN, "uuid", "client", "uid", null, null, "", experiment);
    }

    private static void discovery(Path dir) throws Exception {
        String saved = FlashLinkQuicExperiment.DISCOVER;
        FlashLinkTurn forced = new FlashLinkTurn("turn.example", 3478, "u", "p", true);
        FlashLinkTurn optional = new FlashLinkTurn("turn.example", 3478, "u", "p", false);
        FlashLinkTurn ipv6 = new FlashLinkTurn("2001:db8::1", 3478, "u", "p", true);
        FlashLinkTurn optional6 = FlashLinkTurn.fromInput("[2001:db8::1]:3478", "u", "p", false);
        assert optional6.address().equals("[2001:db8::1]:3478");
        for (FlashLinkTurn turn : new FlashLinkTurn[]{null, forced, optional, ipv6, optional6}) {
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, null, turn, saved) == null;
            FlashLinkQuicExperiment compatibility = FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, turn, "");
            assert compatibility == null;
            assert FlashLinkQuicExperiment.preference(compatibility).equals("compatibility");
            FlashLinkQuicExperiment policy =
                    FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, turn, saved);
            boolean relay = turn != null && turn.relayOnly;
            assert policy.automatic && policy.ice && policy.endpoint == null;
            assert FlashLinkQuicExperiment.preference(policy).equals("auto");
            assert policy.wire == (relay ? FlashLinkQuicDescription.Wire.TURN : FlashLinkQuicDescription.Wire.ICE);
            assert policy.automaticDirectIce(turn) == !relay;
            assert policy.mixed(turn) == (turn == optional || turn == optional6);
            assert policy.recoverOnPersonalRelay(turn) == (turn == optional || turn == optional6);
            assert policy.mayRetrySilentIce("ice_no_response", turn, false, 100, 101) == !relay;
            assert !policy.mayRetrySilentIce("ice_no_response", turn, true, 100, 101);
            assert !policy.mayRetrySilentIce("ice_no_response", turn, false, 101, 101);
            if (turn == optional || turn == optional6) {
                FlashLinkQuicExperiment retry = policy.personalRelay(turn);
                assert retry.wire == FlashLinkQuicDescription.Wire.TURN;
                assert FlashLinkQuicExperiment.preference(retry).equals("auto");
                // Startup fallback forces TURN for this room. After the first
                // frame a later interruption must stay on the personal relay.
                assert retry.recoverOnPersonalRelay(forced);
                assert retry.recoverOnPersonalRelay(optional);
                assert !retry.mixed(forced);
                assert !retry.mayRetrySilentIce("ice_no_response", turn, false, 100, 101);
                assert !retry.automaticDirectIce(turn);
                assert !retry.maySwitch("no_response", false, 100, 101);
            } else {
                try {
                    policy.personalRelay(turn);
                    throw new AssertionError("Unexpected optional TURN");
                } catch (IllegalArgumentException expected) { }
            }
            assert !Arrays.equals(scope(policy), scope(null));
            for (boolean nativeIce : new boolean[]{false, true}) {
                for (int channels : new int[]{2, 6, 8}) {
                    String reason = policy.bridgeReason(nativeIce, channels);
                    if (channels == 8) assert "quic_audio_limit".equals(reason);
                    else if (!nativeIce) assert "quic_ice_unavailable".equals(reason);
                    else assert reason == null;
                }
            }
            for (String status : new String[]{"no_response", "identity", "binding", "revoked", "network",
                    "timeout", "protocol", "cancelled", "closed", null}) {
                assert !policy.maySwitch(status, false, 100, 101);
                assert !policy.mayRetrySilentIce(status, turn, false, 100, 101);
            }
        }
    }

    private static void metrics() {
        for (String value : new String[]{"same", "changed", "primary_only", "alternate_only"})
            assert FlashLinkQuicExperiment.safeMapping(value).equals(value);
        for (String value : new String[]{"same peer=203.0.113.1", "unstable", "changed\n", "", null})
            assert FlashLinkQuicExperiment.safeMapping(value).equals("unknown");
        String raw = "family=ipv4 mtu=1200 datagram=1162 rtt_us=3942 lost=0 control_drop=0 audio_drop=1";
        String extended = raw + " control_peak=2 audio_peak=3 video_peak=81 control_wait_us=333"
                + " audio_wait_us=321 video_wait_us=4328 video_drop=4";
        for (String valid : new String[]{raw, extended, extended.replace("ipv4", "ipv6"),
                raw.replace("ipv4", "ipv6"),
                raw.replace("3942", "18446744073709551615")})
            assert FlashLinkQuicExperiment.safeMetrics(valid).equals(valid);
        for (String bad : new String[]{null, "", raw + " peer=192.0.2.1", raw + "\n", raw.replace("ipv4", "other"),
                extended + " candidate=host", extended.replace(" video_peak=81", ""),
                extended.replace("333", "-1"), extended.replace("=321", "=" + "3".repeat(21)),
                extended.replace("video_drop", "audio_drop"), extended + "\n",
                raw.replace("3942", "1".repeat(21)), raw.replace("=1200", "=-1"), raw.replace(" lost=0", "")})
            assert FlashLinkQuicExperiment.safeMetrics(bad).isEmpty();
    }

    public static void main(String[] args) throws Exception {
        metrics();
        assert FlashLinkQuicExperiment.withoutBridgeMessage(null).contains("自动模式");
        assert FlashLinkQuicExperiment.withoutBridgeMessage("quic_audio_limit").contains("5.1");
        assert FlashLinkQuicExperiment.withoutBridgeMessage("quic_description_host_unavailable").contains("电脑端");
        assert FlashLinkQuicExperiment.withoutBridgeMessage("quic_description_service_unavailable").contains("信令");
        for (int size : new int[]{1024, 1040, 1120, 1136})
            assert FlashLinkQuicExperiment.safeVideoPacketSize(size) == size;
        for (int size : new int[]{Integer.MIN_VALUE, 0, 1008, 1025, 1135, 1152, 1392, Integer.MAX_VALUE})
            assert FlashLinkQuicExperiment.safeVideoPacketSize(size) == 1024;

        Path dir = Files.createTempDirectory("paired-wan");
        Path file = dir.resolve("wan-test-" + PIN + ".txt");
        try {
            assert FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, null) == null;
            discovery(dir);
            Files.writeString(file, "quic-v2 192.0.2.1:443\r\n");
            assert FlashLinkQuicExperiment.load(dir.toFile(), false, PIN, null) == null;
            assert FlashLinkQuicExperiment.load(dir.toFile(), true, null, null) == null;
            assert FlashLinkQuicExperiment.load(dir.toFile(), true, "cd".repeat(32), null) == null;
            FlashLinkQuicExperiment v4 = FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, null);
            assert v4.selection().equals("quic-v2 192.0.2.1:443");
            Files.writeString(file, "quic-v2 [2001:db8::2]:34567");
            FlashLinkQuicExperiment v6 = FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, null);
            assert v6.selection().equals("quic-v2 [2001:db8::2]:34567");
            Files.writeString(file, "bridge-v1\n");
            FlashLinkQuicExperiment bridge = FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, null);
            assert bridge.endpoint == null;
            assert !FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, null, "auto").automatic;
            assert !Arrays.equals(scope(v4), scope(v6));
            assert !Arrays.equals(scope(v4), scope(bridge));
            assert !Arrays.equals(scope(bridge), scope(null));
            assert Arrays.equals(scope(null), FlashLinkReconnect.scope(PIN, "uuid", "client", "uid", null, null, ""));

            FlashLinkTurn forced = new FlashLinkTurn("turn.example", 3478, "u", "p", true);
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, forced, "auto")
                    .selection().equals("bridge-v1");
            String ip = "192.0.2.1:443";
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, null, null, ip) == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, "bad", null, ip) == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, forced, "bad") == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, "") == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, null, ip).endpoint == null;
            FlashLinkQuicExperiment auto = FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, ip);
            assert auto.automatic && auto.endpoint.equals(v4.endpoint);
            assert FlashLinkQuicExperiment.preference(auto).equals("fixed");
            assert FlashLinkQuicExperiment.preference(v4).equals("debug");
            Files.writeString(file, "quic-ice-v1\r\n");
            FlashLinkQuicExperiment ice = FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, null, ip);
            assert ice.ice && ice.endpoint == null && !ice.automatic && ice.selection().equals("quic-ice-v1");
            assert !ice.automaticDirectIce(null);
            assert !ice.mayRetrySilentIce("ice_no_response", null, false, 100, 101);
            assert !Arrays.equals(scope(ice),
                    scope(FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, "auto")));
            assert !ice.maySwitch("no_response", false, 100, 101);
            assert !Arrays.equals(scope(ice), scope(bridge)) && !Arrays.equals(scope(ice), scope(auto));
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, null, null, ip) == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, forced, ip) == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, "") == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, ip).automatic;
            try {
                FlashLinkTurn optional = new FlashLinkTurn("turn.example", 3478, "u", "p", false);
                FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, optional, ip);
                throw new AssertionError("personal TURN accepted with experimental ICE");
            } catch (IOException expected) { }
            Files.writeString(file, "quic-ice-turn-v1\n");
            FlashLinkQuicExperiment relay = FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, forced, ip);
            assert relay.wire == FlashLinkQuicDescription.Wire.TURN && relay.ice && relay.endpoint == null;
            assert !relay.automatic && relay.selection().equals("quic-ice-turn-v1");
            assert !Arrays.equals(scope(relay),
                    scope(FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, forced, "auto")));
            assert !relay.maySwitch("no_response", false, 100, 101);
            assert !Arrays.equals(scope(relay), scope(ice));
            assert FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, forced, ip) == null;
            assert FlashLinkQuicExperiment.choose(dir.toFile(), true, null, forced, ip) == null;
            for (FlashLinkTurn missing : new FlashLinkTurn[]{null, new FlashLinkTurn("turn.example", 3478, "u", "p", false)}) {
                try {
                    FlashLinkQuicExperiment.choose(dir.toFile(), true, PIN, missing, ip);
                    throw new AssertionError("relay test accepted without required TURN");
                } catch (IOException expected) { }
            }
            assert !Arrays.equals(scope(auto), scope(v4));
            assert auto.maySwitch("no_response", false, 100, 101);
            assert !auto.mayRetrySilentIce("ice_no_response", null, false, 100, 101);
            assert !v4.maySwitch("no_response", false, 100, 101);
            assert !auto.maySwitch("no_response", true, 100, 101);
            assert !auto.maySwitch("no_response", false, 101, 101);
            for (String status : new String[]{"identity", "binding", "revoked", "network", "timeout", "ready",
                    "protocol", "unknown", "cancelled", "local", "closed", null})
                assert !auto.maySwitch(status, false, 100, 101);
            for (String bad : new String[]{"127.0.0.1:443", "[::1]:443", "169.254.3.4:443", "[fe80::1]:443",
                    "host.test:443", "192.0.2.1:0443", "192.0.2.1:65536", "192.0.2.1:443\n"}) {
                try {
                    FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null, bad);
                    throw new AssertionError("invalid automatic endpoint accepted");
                } catch (IOException | IllegalArgumentException expected) { }
            }
            FlashLinkQuicExperiment.Cooldown cooldown = new FlashLinkQuicExperiment.Cooldown();
            String key = auto.key(PIN, 1);
            cooldown.missed(key, 10);
            assert cooldown.active(key, 120009);
            assert !cooldown.active(key, 120010);
            assert !cooldown.active(auto.key(PIN, 2), 11);
            assert !cooldown.active(auto.key("cd".repeat(32), 1), 11);
            assert !cooldown.active(FlashLinkQuicExperiment.choose(dir.toFile(), false, PIN, null,
                    "[2001:db8::2]:34567").key(PIN, 1), 11);
            for (int n = 2; n <= 9; n++) cooldown.missed(auto.key(PIN, n), 11);
            assert !cooldown.active(key, 12);
            assert cooldown.active(auto.key(PIN, 2), 12);
            cooldown.reset(PIN);
            assert !cooldown.active(auto.key(PIN, 2), 13);
            assert FlashLinkWanTransport.Selection.NEGOTIATED.readyEvent("direct", "quic_no_response")
                    .equals("bridge_ready path=ice_direct transport=bridge-v1 fallback=quic_no_response");
            assert FlashLinkWanTransport.Selection.LEGACY.readyEvent("relay", "quic_cooldown")
                    .equals("bridge_ready path=personal_turn transport=bridge-v1 fallback=quic_cooldown");
            for (String bad : new String[]{"", "bridge-v1\n\n", "quic-ice-v1 192.0.2.1:443", "quic-ice-v1\nbridge-v1",
                    "x".repeat(128), "quic-v2 192.0.2.1:443\nbridge-v1",
                    "quic-v2 192.0.2.1", "quic-v2 192.0.2.1:0", "quic-v2 192.0.2.1:65536", "quic-v2 service.test:123",
                    "quic-v2 0.0.0.0:123", "quic-v2 224.0.0.1:123", "quic-v2 [::ffff:c000:201]:123",
                    "quic-v2 [fe80::1%3]:123", "quic-v2 [::]:123", "quic-v2 [bad]:123"}) {
                Files.writeString(file, bad);
                assert FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, forced) == null;
                try {
                    FlashLinkQuicExperiment.load(dir.toFile(), true, PIN, null);
                    throw new AssertionError("invalid test override accepted");
                } catch (IOException | IllegalArgumentException expected) { }
            }
        } finally {
            Files.deleteIfExists(file);
            Files.deleteIfExists(dir);
        }
        String stats = "state=ready video_rx=123 audio_rx=45 control_tx=6 control_rx=7 video_bytes=890";
        assert FlashLinkQuicExperiment.safeStats(stats).equals(stats);
        assert FlashLinkQuicExperiment.safeStats(stats + "\nsecret").equals("state=unknown");
        String ice = stats + " path=ice_direct transport=quic-v2";
        assert FlashLinkQuicExperiment.readyPath(FlashLinkQuicExperiment.safeStats(ice), "direct_udp").equals("ice_direct");
        String turn = stats + " path=personal_turn transport=quic-v2";
        assert FlashLinkQuicExperiment.readyPath(FlashLinkQuicExperiment.safeStats(turn), "ice_direct").equals("personal_turn");
        assert FlashLinkQuicExperiment.readyPath(stats, "personal_turn").equals("personal_turn");
        assert FlashLinkQuicExperiment.safeStats(ice + " secret").equals("state=unknown");
        assert FlashLinkQuicExperiment.safeStats(stats + " path=user-input transport=quic-v2").equals("state=unknown");
        assert !FlashLinkQuicExperiment.terminal(stats);
        assert !FlashLinkQuicExperiment.terminal("state=timeout");
        assert !FlashLinkQuicExperiment.terminal("state=network");
        for (String state : new String[]{"revoked", "identity", "protocol", "binding", "cancelled", "local", "closed", "other"})
            assert FlashLinkQuicExperiment.terminal(FlashLinkQuicExperiment.safeStats("state=" + state));
    }
}
