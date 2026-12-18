// SPDX-License-Identifier: GPL-3.0-only
package com.limelight.binding.video;

/**
 * Two decoded buffers for balanced pacing. A frame carries the output size from
 * dequeue time, even if the decoder changes format before the next vsync.
 * Only the queue state is locked. Both callers release codec buffers outside it.
 */
final class OutputFrameQueue {
    // MediaCodec output indices are nonnegative. Keep the low 32 bits for width and height.
    static final long EMPTY = -1L;
    private long first = EMPTY;
    private long second = EMPTY;

    static int index(long frame) {
        return (int) (frame >>> 32);
    }

    static int size(long frame) {
        return (int) frame;
    }

    /** Returns the index to release without rendering, or -1 if no frame was evicted. */
    synchronized int offer(int index, int size) {
        long frame = ((long) index << 32) | (size & 0xffffffffL);
        if (first == EMPTY) {
            first = frame;
            return -1;
        }

        int evicted = -1;
        if (second != EMPTY) {
            evicted = index(first);
            first = second;
        }
        second = frame;
        return evicted;
    }

    synchronized long poll() {
        long frame = first;
        first = second;
        second = EMPTY;
        return frame;
    }

    // During codec recovery all previously issued buffer indices become invalid.
    synchronized void clear() {
        first = second = EMPTY;
    }
}
