// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import javax.net.ssl.SSLHandshakeException;

final class FlashLinkAudioControl {
    enum Reply { OK, NO, AUDIO_ROUTE_IN_USE }

    /** State of one lease. Its owner serializes lifecycle events and report snapshots. */
    static final class Session {
        final long id;
        private long sequence;
        private String phase;
        private long muteConfirmedAt = -1;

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
        byte[] line = new byte[32];
        for (int length = 0; length < line.length; length++) {
            int next = input.read();
            if (next == -1) break;
            if (next == '\n') {
                switch (new String(line, 0, length, StandardCharsets.US_ASCII)) {
                    case "OK": return Reply.OK;
                    case "NO": return Reply.NO;
                    case "AUDIO_ROUTE_IN_USE": return Reply.AUDIO_ROUTE_IN_USE;
                    default: throw new IOException("Unknown audio control reply");
                }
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
