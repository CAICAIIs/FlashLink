// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.Arrays;
import java.util.Comparator;
import java.util.Set;
import java.util.function.Predicate;

/** Each authenticated host owns one atomically published pair of immutable images. */
final class FlashLinkCoverCache {
    private final File root;
    private final Predicate<byte[]> decodable;

    FlashLinkCoverCache(File root, Predicate<byte[]> decodable) {
        this.root = root;
        this.decodable = decodable;
    }

    static final class Cover {
        final String poster, motion;
        final File directory;
        final boolean playable;

        Cover(File directory, String poster, String motion, boolean playable) {
            this.directory = directory;
            this.poster = poster;
            this.motion = motion;
            this.playable = playable;
        }

        File file(String digest) { return new File(directory, digest); }
    }

    Cover read(String id) {
        File dir = new File(root, id);
        try (DataInputStream in = new DataInputStream(new FileInputStream(new File(dir, "current")))) {
            String poster = in.readUTF();
            String motion = in.readUTF();
            // EOF also supports manifests created before decoder support was recorded.
            boolean rejected = in.read() == 1;
            if (present(dir, poster)) {
                boolean hasMotion = present(dir, motion);
                return new Cover(dir, poster, hasMotion ? motion : "-", hasMotion && !rejected);
            }
        } catch (IOException ignored) {
            // Cache storage can be reclaimed while the app is closed.
        }
        return new Cover(dir, "-", "-", false);
    }

    private static boolean present(File dir, String digest) {
        if (!FlashLinkCoverReply.digest(digest)) return false;
        File file = new File(dir, digest);
        return file.isFile() && file.length() > 0;
    }

    Cover apply(String id, FlashLinkCoverReply reply) throws IOException {
        Cover old = read(id);
        if (reply.pending) return old;
        if (reply.poster.equals("-")) {
            remove(old.directory);
            return read(id);
        }
        if (old.poster.equals(reply.poster) && old.motion.equals(reply.motion)) return old;
        if (reply.posterBytes != null && !decodable.test(reply.posterBytes)) throw new IOException("Invalid cover image");
        // Keep verified bytes even when this Android decoder can't display the animation.
        // Its digest still suppresses repeat downloads, and the valid poster stays visible.
        boolean playable = reply.motionBytes == null ? old.playable : decodable.test(reply.motionBytes);
        File dir = old.directory;
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("Cannot create cover cache");
        File index = File.createTempFile("index-", ".tmp", dir);
        try {
            store(dir, reply.poster, reply.posterBytes);
            store(dir, reply.motion, reply.motionBytes);
            try (DataOutputStream out = new DataOutputStream(new FileOutputStream(index))) {
                out.writeUTF(reply.poster);
                out.writeUTF(reply.motion);
                out.writeBoolean(!playable);
            }
            if (!index.renameTo(new File(dir, "current"))) throw new IOException("Cannot publish cover");
        } finally {
            index.delete();
            // Keep the previous pair on a partial write or full disk.
            clean(dir, read(id));
        }
        trim(id);
        return read(id);
    }

    private static void store(File dir, String digest, byte[] bytes) throws IOException {
        if (digest.equals("-") || present(dir, digest)) return;
        if (bytes == null) throw new IOException("Cached cover was evicted during transfer");
        File tmp = File.createTempFile("image-", ".tmp", dir);
        try {
            try (FileOutputStream out = new FileOutputStream(tmp)) { out.write(bytes); }
            if (!tmp.renameTo(new File(dir, digest))) throw new IOException("Cannot store cover");
        } finally {
            tmp.delete();
        }
    }

    private static void clean(File dir, Cover keep) {
        File[] files = dir.listFiles();
        if (files == null) return;
        for (File file : files) {
            String name = file.getName();
            if (keep == null || !(name.equals("current") || name.equals(keep.poster) || name.equals(keep.motion)))
                file.delete();
        }
    }

    private static void remove(File dir) {
        clean(dir, null);
        dir.delete();
    }

    void retainPaired(Set<String> ids) {
        File[] dirs = root.listFiles();
        if (dirs == null) return;
        for (File dir : dirs) {
            if (ids.contains(dir.getName())) clean(dir, read(dir.getName()));
            else remove(dir);
        }
    }

    private void trim(String newest) {
        File[] dirs = root.listFiles();
        if (dirs == null) return;
        Arrays.sort(dirs, Comparator.comparingLong((File d) -> new File(d, "current").lastModified()).reversed());
        // Reserve room for the just-published device even if the wall clock changed.
        File latest = new File(root, newest);
        long used = size(latest);
        for (File dir : dirs) {
            if (dir.equals(latest)) continue;
            long size = size(dir);
            if (used + size > 32L * 1024 * 1024) remove(dir);
            else used += size;
        }
    }

    private static long size(File dir) {
        long sum = 0;
        File[] files = dir.listFiles();
        if (files != null) for (File file : files) sum += file.length();
        return sum;
    }
}
