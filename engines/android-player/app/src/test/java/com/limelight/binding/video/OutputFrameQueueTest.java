// SPDX-License-Identifier: GPL-3.0-only
package com.limelight.binding.video;

public final class OutputFrameQueueTest {
    private static final int HD = (1280 << 16) | 720;
    private static final int FULL_HD = (1920 << 16) | 1080;

    private static void checkFrame(long frame, int index, int size) {
        assert frame != OutputFrameQueue.EMPTY;
        assert OutputFrameQueue.index(frame) == index;
        assert OutputFrameQueue.size(frame) == size;
    }

    public static void main(String[] args) throws InterruptedException {
        OutputFrameQueue queue = new OutputFrameQueue();
        assert queue.poll() == OutputFrameQueue.EMPTY;
        assert queue.offer(0, 0) == -1;
        checkFrame(queue.poll(), 0, 0);

        // A format change must not relabel the frame still awaiting vsync.
        assert queue.offer(3, HD) == -1;
        assert queue.offer(7, FULL_HD) == -1;
        checkFrame(queue.poll(), 3, HD);
        checkFrame(queue.poll(), 7, FULL_HD);

        // When the display falls behind, only the last two frames stay queued.
        assert queue.offer(0, HD) == -1;
        assert queue.offer(1, HD) == -1;
        assert queue.offer(2, FULL_HD) == 0;
        assert queue.offer(3, FULL_HD) == 1;
        checkFrame(queue.poll(), 2, FULL_HD);
        checkFrame(queue.poll(), 3, FULL_HD);
        assert queue.poll() == OutputFrameQueue.EMPTY;

        // Codec recovery invalidates both slots and can reuse the same indices.
        queue.offer(1, HD);
        queue.offer(2, FULL_HD);
        queue.clear();
        assert queue.poll() == OutputFrameQueue.EMPTY;
        assert queue.offer(1, 0x80000001) == -1;
        checkFrame(queue.poll(), 1, 0x80000001);

        concurrentHandoff(queue);
    }

    private static void concurrentHandoff(OutputFrameQueue queue) throws InterruptedException {
        // Unique indices make a dropped, duplicated or stale buffer observable.
        int frames = 100_000;
        int[] evicted = new int[frames];
        Thread producer = new Thread(() -> {
            for (int i = 0; i < frames; i++) {
                int old = queue.offer(i, (i & 1) == 0 ? HD : FULL_HD);
                if (old >= 0) evicted[old]++;
            }
        });
        producer.start();

        int last = -1;
        boolean[] rendered = new boolean[frames];
        while (true) {
            boolean done = !producer.isAlive();
            long frame = queue.poll();
            if (frame == OutputFrameQueue.EMPTY) {
                if (done) break;
                Thread.yield();
                continue;
            }
            int index = OutputFrameQueue.index(frame);
            assert index > last;
            checkFrame(frame, index, (index & 1) == 0 ? HD : FULL_HD);
            rendered[index] = true;
            last = index;
        }
        producer.join();
        assert last == frames - 1;
        for (int i = 0; i < frames; i++) assert evicted[i] == (rendered[i] ? 0 : 1) : i;
    }
}
