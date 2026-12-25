// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import com.limelight.FlashLinkAudioControl.Reply;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

public final class FlashLinkAudioControlTest {
    private static Reply reply(String value) throws IOException {
        return FlashLinkAudioControl.readReply(new ByteArrayInputStream(value.getBytes(StandardCharsets.US_ASCII)));
    }

    private static void preflightLifecycle() throws IOException {
        String sample = "controller sync 40 0";
        FlashLinkAudioControl.Session lease = new FlashLinkAudioControl.Session(42, true);
        assert !lease.canStart(1000);
        assert lease.report(null) == null;
        lease.connected(); // No confirmation, no promotion.
        assert lease.preparing();
        String first = lease.report(sample);
        assert first.equals("FLASHLINK_STREAM/2 42 1 prepare " + sample);
        int[] calls = {0};
        Reply accepted = FlashLinkAudioControl.exchange(message -> {
            assert first.equals(message); // Lost OK retries the same session, sequence and phase.
            if (++calls[0] == 1) throw new IOException("lost reply");
            return Reply.OK;
        }, first, 2);
        lease.confirmed(accepted, 1000);
        assert lease.canStart(1001);
        assert !lease.canStart(4001);
        assert lease.report(sample).equals("FLASHLINK_STREAM/2 42 2 prepare " + sample);
        lease.confirmed(Reply.OK, 4100);
        assert lease.canStart(4100);
        lease.connected();
        assert !lease.canStart(4101);
        assert lease.report(sample).equals("FLASHLINK_STREAM/2 42 3 live " + sample);
        assert lease.report(null).equals("FLASHLINK_STREAM/1");
        assert lease.finish("end");
        assert lease.report(null) == null;
        assert !lease.finish("cancel");
        assert lease.report(sample).equals("FLASHLINK_STREAM/2 42 4 end " + sample);

        for (String end : new String[]{"end", "drop", "handoff"}) {
            lease = new FlashLinkAudioControl.Session(43, true);
            lease.confirmed(Reply.OK, 10);
            lease.confirmed(Reply.NO, 11);
            assert !lease.canStart(11);
            assert lease.finish(end);
            lease.confirmed(Reply.OK, 12); // Previous in-flight reply after cancellation.
            lease.connected();
            assert !lease.canStart(12);
            assert lease.report(sample).equals("FLASHLINK_STREAM/2 43 1 cancel " + sample);
        }
        lease = new FlashLinkAudioControl.Session(44, false);
        assert lease.report(sample).equals("FLASHLINK_STREAM/2 44 1 live " + sample);
        assert lease.finish("handoff");
        assert lease.report(sample).equals("FLASHLINK_STREAM/2 44 2 handoff " + sample);

        lease = new FlashLinkAudioControl.Session(45, true);
        lease.confirmed(Reply.OK, 10);
        assert lease.canStart(10);
        int[] conflictCalls = {0};
        Reply conflict = FlashLinkAudioControl.exchange(message -> {
            conflictCalls[0]++;
            return reply("AUDIO_ROUTE_IN_USE\n");
        }, lease.report(sample), 2);
        assert conflictCalls[0] == 1;
        assert conflict == Reply.AUDIO_ROUTE_IN_USE;
        lease.confirmed(conflict, 11);
        assert !lease.canStart(11);
        lease.connected();
        assert lease.preparing();
    }

    private static void liveDesktopReports() throws IOException {
        FlashLinkAudioControl.LiveHeartbeat live = new FlashLinkAudioControl.LiveHeartbeat();
        String report = "FLASHLINK_STREAM/2 4 7 live both sync 50 0";
        Reply blocked = live.send(message -> {
            assert message.equals("FLASHLINK_STREAM/3 4 7 live both sync 50 0");
            return "RESTRICTED OK";
        }, report);
        assert live.restricted && blocked == Reply.OK;
        assert live.send(message -> "READY OK", report) == Reply.OK && !live.restricted;
        assert live.send(message -> "RESTRICTED NO", report) == Reply.NO && live.restricted;
        Reply conflict = live.send(message -> {
            assert message.equals("FLASHLINK_STREAM/3");
            return "READY AUDIO_ROUTE_IN_USE";
        }, "FLASHLINK_STREAM/1");
        assert !live.restricted && conflict == Reply.AUDIO_ROUTE_IN_USE;
        java.util.List<String> sent = new java.util.ArrayList<>();
        FlashLinkAudioControl.WireRequest oldHost = message -> {
            sent.add(message);
            return message.startsWith("FLASHLINK_STREAM/3") ? "NO" : "OK";
        };
        assert live.send(oldHost, report) == Reply.OK;
        assert live.send(oldHost, "FLASHLINK_STREAM/1") == Reply.OK;
        assert sent.equals(java.util.Arrays.asList("FLASHLINK_STREAM/3 4 7 live both sync 50 0",
                report, "FLASHLINK_STREAM/1"));
    }

    private static void persistentHeartbeats() throws IOException {
        class Wire extends FlashLinkAudioControl.LiveWire {
            String negotiated = ALPN, response = "READY OK";
            int opens, sends, rejections, acknowledgements, setups;
            void acknowledged(boolean persistent, long setupUs, long rttUs) {
                assert owner && open && isPersistent() == persistent;
                assert rttUs >= 0 && setupUs >= -1;
                acknowledgements++;
                if (setupUs >= 0) setups++;
            }
            void rejected() { rejections++; }
            boolean owner = true, open;
            boolean active() { return owner; }
            String open(boolean offer) throws IOException {
                assert !open;
                opens++;
                open = true;
                if (negotiated == null) throw new javax.net.ssl.SSLHandshakeException("untrusted");
                return offer ? negotiated : "";
            }
            String report(String message) throws IOException {
                assert open;
                sends++;
                if (response == null) throw new IOException("lost response");
                return response;
            }
            void disconnect() { open = false; }
            void rejects(String message) {
                try {
                    send(message);
                    throw new AssertionError("accepted invalid heartbeat");
                } catch (IOException expected) { assert !open; }
            }
        }
        String beat = "FLASHLINK_STREAM/3";
        Wire wire = new Wire();
        try (wire) {
            FlashLinkAudioControl.LiveHeartbeat live = new FlashLinkAudioControl.LiveHeartbeat();
            assert live.send(wire, "FLASHLINK_STREAM/1") == Reply.OK;
            wire.response = "RESTRICTED AUDIO_ROUTE_IN_USE";
            assert live.send(wire, "FLASHLINK_STREAM/2 4 7 live controller mute 50 0") == Reply.AUDIO_ROUTE_IN_USE;
            assert live.restricted && wire.isPersistent() && wire.opens == 1 && wire.sends == 2;
            assert wire.acknowledgements == 2 && wire.setups == 1;
            wire.response = null;
            wire.rejects(beat);
            assert wire.sends == 3 && wire.opens == 1 && !wire.isClosed() && wire.rejections == 0;
            wire.response = "READY OK";
            assert wire.send(beat).equals("READY OK") && wire.opens == 2;
            wire.response = null;
            wire.rejects(beat);
            assert wire.sends == 5 && wire.opens == 2;
            wire.negotiated = "";
            wire.rejects(beat);
            assert wire.sends == 5 && wire.isClosed();
        }
        wire.rejects(beat);
        assert wire.opens == 3 && wire.rejections == 1;
        assert wire.acknowledgements == 3 && wire.setups == 2;

        Wire refused = new Wire();
        refused.response = "NO";
        refused.rejects(beat);
        assert refused.isClosed() && refused.sends == 1 && refused.rejections == 1;
        assert refused.acknowledgements == 0;

        for (String invalid : new String[]{"FLASHLINK_PRIVACY/1 query", "FLASHLINK_STREAM/2 4 8 live both sync 35 1",
                "FLASHLINK_STREAM/3 4 9 end both sync 35 1", beat + "\n" + beat}) {
            Wire channel = new Wire();
            channel.rejects(invalid);
            assert channel.sends == 0;
        }
        Wire revoked = new Wire();
        revoked.send(beat);
        revoked.owner = false;
        revoked.rejects(beat);
        assert revoked.sends == 1 && revoked.opens == 1;
        for (String protocol : new String[]{Wire.ALPN, ""}) {
            Wire replaced = new Wire() {
                @Override String report(String message) throws IOException {
                    String line = super.report(message);
                    owner = false;
                    return line;
                }
            };
            replaced.negotiated = protocol;
            FlashLinkAudioControl.LiveHeartbeat live = new FlashLinkAudioControl.LiveHeartbeat();
            live.restricted = true;
            try {
                live.send(replaced, "FLASHLINK_STREAM/1");
                throw new AssertionError("accepted READY from a replaced room");
            } catch (IOException expected) {
                assert live.restricted && !replaced.open && !replaced.isClosed();
            }
            replaced.rejects(beat);
            assert replaced.sends == 1 && replaced.opens == 1;
            assert replaced.acknowledgements == 0;
        }
        for (String protocol : new String[]{"unexpected", null}) {
            Wire channel = new Wire();
            channel.negotiated = protocol;
            channel.rejects(beat);
            assert channel.isClosed();
            channel.negotiated = "";
            channel.rejects(beat);
            assert channel.opens == 1 && channel.sends == 0 && channel.rejections == 1;
        }
        Wire old = new Wire();
        old.negotiated = "";
        old.response = "NO";
        FlashLinkAudioControl.LiveHeartbeat legacy = new FlashLinkAudioControl.LiveHeartbeat();
        assert legacy.send(old, "FLASHLINK_STREAM/1") == Reply.NO;
        assert old.opens == 1 && old.sends == 1 && !old.open;
        assert old.acknowledgements == 1 && old.setups == 1;
        old.response = "OK";
        assert legacy.send(old, "FLASHLINK_STREAM/1") == Reply.OK;
        assert old.opens == 2 && old.sends == 2 && !old.open;
        assert old.acknowledgements == 2 && old.setups == 2;
        old.response = "bad-reply";
        try {
            legacy.send(old, "FLASHLINK_STREAM/1");
            throw new AssertionError("accepted malformed legacy reply");
        } catch (IOException expected) {
            assert old.acknowledgements == 2 && old.setups == 2 && !old.open;
        }
    }

    public static void main(String[] args) throws IOException {
        preflightLifecycle();
        liveDesktopReports();
        persistentHeartbeats();
        FlashLinkAudioControl.Session lease = new FlashLinkAudioControl.Session(0, false);
        assert !lease.canQueryPrivacy(0);
        lease.liveReply(Reply.OK, 10);
        assert lease.canQueryPrivacy(11) && lease.canQueryPrivacy(3509);
        assert !lease.canQueryPrivacy(3510); // Polling cannot extend the heartbeat.
        lease.liveReply(Reply.NO, 3600);
        assert !lease.canQueryPrivacy(3600);
        lease.liveReply(Reply.AUDIO_ROUTE_IN_USE, 3700);
        assert lease.canQueryPrivacy(3701);
        assert lease.finish("drop");
        lease.liveReply(Reply.OK, 3800);
        assert !lease.canQueryPrivacy(3801);
        assert reply("OK\n") == Reply.OK;
        assert reply("NO\n") == Reply.NO;
        for (String truncated : new String[]{"", "O", "NO", "XX\n", "AUDIO_ROUTE_IN_USE", "AUDIO_ROUTE_IN_USE_\n"}) {
            try {
                reply(truncated);
                throw new AssertionError(truncated);
            } catch (IOException expected) { }
        }
        int[] attempts = {0};
        assert FlashLinkAudioControl.capability(message -> {
            assert message.equals("FLASHLINK_AUDIO_CAPS/2");
            if (++attempts[0] == 1) throw new IOException("temporary loss");
            return Reply.OK;
        }) == 2;
        assert attempts[0] == 2;
        assert FlashLinkAudioControl.capability(message -> message.endsWith("/1") ? Reply.OK : Reply.NO) == 1;
        assert FlashLinkAudioControl.capability(message -> Reply.NO) == 0;
        attempts[0] = 0;
        try {
            FlashLinkAudioControl.capability(message -> {
                attempts[0]++;
                throw new IOException("unreachable");
            });
            throw new AssertionError("transport failure treated as legacy support");
        } catch (IOException expected) { assert attempts[0] == 2; }
    }
}
