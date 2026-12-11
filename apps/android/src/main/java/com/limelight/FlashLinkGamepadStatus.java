// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;

/**
 * Parses the host's virtual gamepad driver readiness reply over the paired TLS control channel.
 *
 * Older hosts that do not understand {@code FLASHLINK_GAMEPAD/1 query} reply {@code NO}, which
 * resolves to {@link State#LEGACY} so the client avoids showing misleading driver errors.
 */
final class FlashLinkGamepadStatus {
    enum State { UNKNOWN, READY, UNAVAILABLE, LEGACY }

    static final class Reply {
        final State state;
        final String reason;

        Reply(State state, String reason) {
            this.state = state;
            this.reason = reason == null ? "" : reason;
        }
    }

    private static final String PREFIX = "GAMEPAD/1 ";

    private FlashLinkGamepadStatus() {}

    static Reply readReply(InputStream input) throws IOException {
        byte[] data = new byte[512];
        for (int length = 0; length < data.length; length++) {
            int b = input.read();
            if (b == -1) throw new EOFException("Incomplete gamepad reply");
            if (b != '\n') {
                data[length] = (byte) b;
                continue;
            }
            return parseLine(new String(data, 0, length, StandardCharsets.UTF_8));
        }
        throw new IOException("Oversized gamepad reply");
    }

    static Reply parseLine(String line) {
        if (line == null) return new Reply(State.UNKNOWN, "");
        String trimmed = line.trim();
        if ("NO".equals(trimmed)) {
            return new Reply(State.LEGACY, "");
        }
        if (!trimmed.startsWith(PREFIX)) {
            return new Reply(State.LEGACY, "");
        }
        String rest = trimmed.substring(PREFIX.length()).trim();
        if ("READY".equals(rest)) {
            return new Reply(State.READY, "");
        }
        if (rest.equals("UNAVAILABLE")) {
            return new Reply(State.UNAVAILABLE, "电脑端虚拟手柄驱动未就绪。");
        }
        if (rest.startsWith("UNAVAILABLE ")) {
            String detail = rest.substring("UNAVAILABLE ".length()).trim();
            return new Reply(State.UNAVAILABLE, detail.isEmpty() ? "电脑端虚拟手柄驱动未就绪。" : detail);
        }
        return new Reply(State.UNKNOWN, "");
    }
}
