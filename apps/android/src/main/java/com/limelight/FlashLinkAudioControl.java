// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import javax.net.ssl.SSLHandshakeException;
import javax.net.ssl.SSLPeerUnverifiedException;

final class FlashLinkAudioControl {
    enum Reply { OK, NO, AUDIO_ROUTE_IN_USE }

    interface WireRequest {
        String send(String message) throws IOException;
        default boolean retryLegacyNow() { return true; }
    }

    /** One live worker and one paired QUIC room. Never replay an uncertain write. */
    abstract static class LiveWire implements WireRequest, AutoCloseable {
        static final String ALPN = "flashlink-live/1";
        private static final String SAMPLE = " [0-9]{1,19} [0-9]{1,19} live (controller|host|both) (sync|mute) [0-9]{1,3} [01]";
        private enum State { NEW, PERSISTENT, LEGACY, CLOSED }
        private State state = State.NEW;
        private boolean connected;

        abstract boolean active();
        abstract String open(boolean offer) throws IOException;
        abstract String report(String message) throws IOException;
        abstract void acknowledged(boolean persistent, long setupUs, long rttUs);
        abstract void disconnect();
        abstract void rejected();

        boolean isPersistent() { return connected && state == State.PERSISTENT; }
        boolean isClosed() { return state == State.CLOSED; }
        @Override public boolean retryLegacyNow() { return false; }

        @Override public String send(String message) throws IOException {
            boolean keep = false;
            try {
                if (isClosed() || !active()) throw new IOException("Inactive QUIC room");
                long setupUs = -1;
                if (!connected) {
                    long start = System.nanoTime();
                    String protocol = open(state != State.LEGACY);
                    setupUs = (System.nanoTime() - start) / 1000;
                    if (ALPN.equals(protocol) && state != State.LEGACY) state = State.PERSISTENT;
                    else if ((protocol == null || protocol.isEmpty()) && state != State.PERSISTENT) state = State.LEGACY;
                    else throw new SSLHandshakeException("Unexpected heartbeat protocol");
                    connected = true;
                    if (!active()) throw new IOException("QUIC room ended during handshake");
                }
                boolean modern = message.equals("FLASHLINK_STREAM/3") || message.matches("FLASHLINK_STREAM/3" + SAMPLE);
                boolean legacy = state == State.LEGACY && (message.equals("FLASHLINK_STREAM/1")
                        || message.matches("FLASHLINK_STREAM/2" + SAMPLE));
                if (!modern && !legacy) throw new IOException("Expected live heartbeat");
                long start = System.nanoTime();
                String line = report(message);
                long rttUs = (System.nanoTime() - start) / 1000;
                // The room may have been replaced while waiting for a one-shot or persistent reply.
                if (!active()) throw new IOException("QUIC room ended during heartbeat");
                boolean desktopReply = modern && line.matches("(READY|RESTRICTED) (OK|NO|AUDIO_ROUTE_IN_USE)");
                if (state == State.LEGACY) {
                    // Older peers may decline v3 or reply to the v1/v2 report.
                    // Preserve their one-shot response handling, including errors.
                    if (desktopReply || line.equals("NO") || (legacy && line.matches("OK|AUDIO_ROUTE_IN_USE")))
                        acknowledged(false, setupUs, rttUs);
                    return line;
                }
                if (!desktopReply) {
                    state = State.CLOSED;
                    rejected();
                    throw new IOException("Invalid live heartbeat response");
                }
                acknowledged(true, setupUs, rttUs);
                keep = true;
                return line;
            } catch (SSLHandshakeException | SSLPeerUnverifiedException rejected) {
                state = State.CLOSED;
                rejected();
                throw rejected;
            } finally {
                if (!keep) {
                    connected = false;
                    disconnect();
                }
            }
        }

        @Override public void close() {
            state = State.CLOSED;
            connected = false;
            disconnect();
        }
    }

    /** A bare NO from an old host means it rejected v3 before applying the report. */
    static final class LiveHeartbeat {
        private boolean legacy;
        boolean restricted;

        Reply send(WireRequest request, String message) throws IOException {
            if (!legacy) {
                int fields = message.indexOf(' ');
                String extended = fields < 0 ? "FLASHLINK_STREAM/3" : "FLASHLINK_STREAM/3" + message.substring(fields);
                String line = request.send(extended);
                if (!line.equals("NO")) {
                    int split = line.indexOf(' ');
                    if (split < 0) throw new IOException("Incomplete desktop status");
                    String desktop = line.substring(0, split);
                    if (!desktop.equals("RESTRICTED") && !desktop.equals("READY")) {
                        throw new IOException("Unknown desktop status");
                    }
                    Reply audio = parseReply(line.substring(split + 1));
                    restricted = desktop.equals("RESTRICTED");
                    return audio;
                }
                legacy = true;
                // A one-shot sidecar negotiated without ALPN will use the
                // legacy payload on the next beat, with a fresh sequence.
                if (!request.retryLegacyNow()) return Reply.NO;
            }
            return parseReply(request.send(message));
        }
    }

    /** State of one lease. Its owner serializes lifecycle events and report snapshots. */
    static final class Session {
        final long id;
        private long sequence;
        private String phase;
        private long muteConfirmedAt = -1;
        private long liveConfirmedAt = -1;

        Session(long id, boolean prepare) {
            this.id = id;
            phase = prepare ? "prepare" : "live";
        }

        boolean preparing() { return phase.equals("prepare"); }
        boolean terminal() { return !preparing() && !phase.equals("live"); }
        String phase() { return phase; }

        void confirmed(Reply reply, long now) {
            if (preparing()) muteConfirmedAt = reply == Reply.OK ? now : -1;
        }

        boolean canStart(long now) {
            return preparing() && muteConfirmedAt >= 0 && now - muteConfirmedAt <= 3000;
        }

        void liveReply(Reply reply, long now) {
            // A route conflict rejects audio only. The host still recorded the live heartbeat.
            liveConfirmedAt = reply == Reply.NO ? -1 : now;
        }

        boolean canQueryPrivacy(long now) {
            // Older hosts count a status read as a lease renewal. A query must never
            // sustain the lease on its own if the independent heartbeat worker stops.
            return phase.equals("live") && liveConfirmedAt >= 0 && now - liveConfirmedAt < 3500;
        }

        void connected() {
            if (preparing() && muteConfirmedAt >= 0) phase = "live";
        }

        boolean finish(String requested) {
            if (terminal()) return false;
            phase = preparing() ? "cancel" : requested;
            return true;
        }

        String report(String sample) {
            // A live privacy heartbeat remains useful when the first audio sample is unavailable.
            if (sample == null) return phase.equals("live") ? "FLASHLINK_STREAM/1" : null;
            return "FLASHLINK_STREAM/2 " + id + " " + (++sequence) + " " + phase + " " + sample;
        }
    }

    interface Request {
        Reply send(String message) throws IOException;
    }

    static Reply readReply(InputStream input) throws IOException {
        return parseReply(readLine(input));
    }

    private static Reply parseReply(String value) throws IOException {
        switch (value) {
            case "OK": return Reply.OK;
            case "NO": return Reply.NO;
            case "AUDIO_ROUTE_IN_USE": return Reply.AUDIO_ROUTE_IN_USE;
            default: throw new IOException("Unknown audio control reply");
        }
    }

    static String readLine(InputStream input) throws IOException {
        byte[] line = new byte[32];
        for (int length = 0; length < line.length; length++) {
            int next = input.read();
            if (next == -1) break;
            if (next == '\n') {
                return new String(line, 0, length, StandardCharsets.US_ASCII);
            }
            line[length] = (byte) next;
        }
        throw new IOException("Incomplete or invalid audio control reply");
    }

    static Reply exchange(Request request, String message, int attempts) throws IOException {
        for (int i = 1; ; i++) {
            try {
                return request.send(message);
            } catch (SSLHandshakeException error) {
                throw error;
            } catch (IOException error) {
                if (i >= attempts) throw error;
            }
        }
    }

    static int capability(Request request) throws IOException {
        if (exchange(request, "FLASHLINK_AUDIO_CAPS/2", 2) == Reply.OK) return 2;
        return exchange(request, "FLASHLINK_AUDIO_CAPS/1", 2) == Reply.OK ? 1 : 0;
    }
}
