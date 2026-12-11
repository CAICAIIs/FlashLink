// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.nio.charset.StandardCharsets;

public final class FlashLinkGamepadStatusTest {
    public static void main(String[] args) throws IOException {
        FlashLinkGamepadStatus.Reply ready = FlashLinkGamepadStatus.readReply(stream("GAMEPAD/1 READY\n"));
        assert ready.state == FlashLinkGamepadStatus.State.READY;
        assert ready.reason.isEmpty();

        FlashLinkGamepadStatus.Reply missing = FlashLinkGamepadStatus.readReply(
                stream("GAMEPAD/1 UNAVAILABLE 请先在电脑端安装虚拟手柄驱动。\n"));
        assert missing.state == FlashLinkGamepadStatus.State.UNAVAILABLE;
        assert missing.reason.contains("虚拟手柄驱动");

        FlashLinkGamepadStatus.Reply bareUnavailable = FlashLinkGamepadStatus.parseLine("GAMEPAD/1 UNAVAILABLE");
        assert bareUnavailable.state == FlashLinkGamepadStatus.State.UNAVAILABLE;
        assert !bareUnavailable.reason.isEmpty();

        FlashLinkGamepadStatus.Reply legacy = FlashLinkGamepadStatus.readReply(stream("NO\n"));
        assert legacy.state == FlashLinkGamepadStatus.State.LEGACY;

        FlashLinkGamepadStatus.Reply unknown = FlashLinkGamepadStatus.parseLine(null);
        assert unknown.state == FlashLinkGamepadStatus.State.UNKNOWN;

        boolean eofThrown = false;
        try {
            FlashLinkGamepadStatus.readReply(stream("GAMEPAD/1 READY"));
        } catch (EOFException expected) {
            eofThrown = true;
        }
        assert eofThrown;
    }

    private static ByteArrayInputStream stream(String text) {
        return new ByteArrayInputStream(text.getBytes(StandardCharsets.UTF_8));
    }
}
