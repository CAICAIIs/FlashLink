package com.limelight.binding.video;

public interface PerfOverlayListener {
    default void onVideoWindow(long windowMs, int received, int rendered, int lost,
                               long decodeMs, long videoBytes) {}
    void onStreamSizeChanged(int width, int height);
    void onOversizedStreamFrame(int size);
    void onFirstFrameSubmitted(int width, int height, int fps);
    void onPerfUpdate(final String text);
}
