// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.BufferedInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.net.SocketTimeoutException;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.concurrent.TimeUnit;

/** Bounded, conditional response from the paired Windows cover service. */
final class FlashLinkCoverReply {
    final boolean pending;
    final String poster, motion;
    final byte[] posterBytes, motionBytes;

    private FlashLinkCoverReply(boolean pending, String poster, byte[] posterBytes,
                                String motion, byte[] motionBytes) {
        this.pending = pending;
        this.poster = poster;
        this.posterBytes = posterBytes;
        this.motion = motion;
        this.motionBytes = motionBytes;
    }

    static boolean digest(String value) {
        return value != null && value.matches("[a-f0-9]{64}");
    }

    static FlashLinkCoverReply read(InputStream source, String havePoster, String haveMotion) throws IOException {
        InputStream in = new BufferedInputStream(source);
        long start = System.nanoTime();
        StringBuilder header = new StringBuilder();
        int b;
        while ((b = in.read()) != '\n') {
            checkDeadline(start);
            if (b < 32 || b > 126 || header.length() >= 180) throw new IOException("Invalid cover header");
            header.append((char) b);
        }
        String line = header.toString();
        switch (line) {
            case "COVER/1 PENDING":
                return new FlashLinkCoverReply(true, "-", null, "-", null);
            case "COVER/1 EMPTY":
            case "COVER/1 DENIED":
            case "NO": // Previous hosts reject unknown commands.
                return empty();
            default:
                String[] fields = line.split(" ", -1);
                if (fields.length != 6 || !fields[0].equals("COVER/1") || !fields[1].equals("OK")
                        || !digest(fields[2]) || !(fields[4].equals("-") || digest(fields[4]))) {
                    throw new IOException("Invalid cover response");
                }
                byte[] poster = asset(in, fields[2], fields[3], havePoster, 512 * 1024, start);
                byte[] motion = asset(in, fields[4], fields[5], haveMotion, 2 * 1024 * 1024, start);
                return new FlashLinkCoverReply(false, fields[2], poster, fields[4], motion);
        }
    }

    static FlashLinkCoverReply empty() {
        return new FlashLinkCoverReply(false, "-", null, "-", null);
    }

    private static byte[] asset(InputStream in, String digest, String size, String have,
                                int limit, long start) throws IOException {
        if (!size.matches("[0-9]{1,7}")) throw new IOException("Invalid cover size");
        int length = Integer.parseInt(size);
        if (length == 0 && (digest.equals("-") || digest.equals(have))) return null;
        if (length == 0 || length > limit || digest.equals("-")) throw new IOException("Missing or oversized cover");
        byte[] bytes = new byte[length];
        int count;
        for (int pos = 0; pos < length; pos += count) {
            checkDeadline(start);
            count = in.read(bytes, pos, length - pos);
            if (count < 0) throw new EOFException();
        }
        byte[] sha;
        try {
            sha = MessageDigest.getInstance("SHA-256").digest(bytes);
        } catch (NoSuchAlgorithmException e) {
            throw new AssertionError(e);
        }
        for (int i = 0; i < sha.length; i++) {
            if ((sha[i] & 0xff) != Integer.parseInt(digest.substring(i * 2, i * 2 + 2), 16))
                throw new IOException("Cover checksum mismatch");
        }
        return bytes;
    }

    private static void checkDeadline(long start) throws SocketTimeoutException {
        if (System.nanoTime() - start >= TimeUnit.SECONDS.toNanos(8)) throw new SocketTimeoutException();
    }
}
