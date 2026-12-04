// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.Set;

public final class FlashLinkCoverReplyTest {
    private static FlashLinkCoverReply parse(String wire, String havePoster, String haveMotion) throws IOException {
        return FlashLinkCoverReply.read(new ByteArrayInputStream(wire.getBytes(StandardCharsets.US_ASCII)),
                havePoster, haveMotion);
    }

    private static String sha(String content) throws Exception {
        return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(content.getBytes(StandardCharsets.US_ASCII)));
    }

    public static void main(String[] args) throws Exception {
        String p = sha("poster"), m = sha("motion");
        FlashLinkCoverReply both = parse("COVER/1 OK " + p + " 6 " + m + " 6\npostermotion", "-", "-");
        assert both.poster.equals(p) && both.motion.equals(m);
        FlashLinkCoverReply unchanged = parse("COVER/1 OK " + p + " 0 " + m + " 0\n", p, m);
        assert unchanged.posterBytes == null && unchanged.motionBytes == null;
        assert parse("COVER/1 OK " + p + " 0 - 0\n", p, m).motion.equals("-");
        for (String invalid : new String[]{ "COVER/1 OK " + p + " 0 - 0\n",
                "COVER/1 OK " + p + " 6 - 0\nshort", "COVER/1 OK " + p + " 6 - 0\nforged",
                "COVER/1 OK " + p + " 524289 - 0\n", "COVER/1 OK " + p + " 6 " + m + " 2097153\nposter",
                "COVER/1 OK " + p + " 6 - 1\nposterx", "COVER/1 OK ../x 1 - 0\nx", "x".repeat(181)}) {
            try { parse(invalid, "-", "-"); throw new AssertionError("Invalid transfer accepted"); }
            catch (IOException expected) { }
        }
        File root = Files.createTempDirectory("flashlink-covers").toFile();
        FlashLinkCoverCache cache = new FlashLinkCoverCache(root, bytes -> true);
        String id = sha("paired host");
        try {
            cache.apply(id, both);
            assert cache.read(id).file(p).length() == 6;
            assert cache.read(id).playable;
            assert cache.apply(id, unchanged).motion.equals(m);
            assert cache.apply(id, parse("COVER/1 PENDING\n", p, m)).poster.equals(p);
            for (String clear : new String[]{"COVER/1 EMPTY", "COVER/1 DENIED", "NO"}) {
                cache.apply(id, both);
                assert cache.apply(id, parse(clear + "\n", p, m)).poster.equals("-");
                assert !new File(root, id).exists();
            }
            cache.apply(id, both);
            cache.retainPaired(Set.of());
            assert !new File(root, id).exists();
            FlashLinkCoverCache limited = new FlashLinkCoverCache(root, bytes -> bytes[0] == 'p');
            FlashLinkCoverCache.Cover fallback = limited.apply(id, both);
            assert fallback.poster.equals(p) && fallback.file(p).isFile();
            assert fallback.motion.equals(m) && fallback.file(m).isFile() && !fallback.playable;
            assert !limited.apply(id, unchanged).playable;
            assert !cache.read(id).playable; // Still suppressed when the app restarts.
        } finally {
            cache.retainPaired(Set.of());
            Files.delete(root.toPath());
        }
    }
}
