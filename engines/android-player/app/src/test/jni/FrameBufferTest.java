// SPDX-License-Identifier: GPL-3.0-only
public final class FrameBufferTest {
    private static native int exercise();

    public static void main(String[] args) {
        System.load(args[0]);
        int failedLine = exercise();
        if (failedLine != 0) {
            throw new AssertionError("frame_buffer_test.c failed at line " + failedLine);
        }
    }
}
