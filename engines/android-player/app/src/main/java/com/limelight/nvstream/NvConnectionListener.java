package com.limelight.nvstream;

public interface NvConnectionListener {
    void stageStarting(String stage);
    void stageComplete(String stage);
    void stageFailed(String stage, int portFlags, int errorCode);
    
    void connectionStarted();
    void connectionTerminated(int errorCode, boolean controlLost);
    void connectionStatusUpdate(int connectionStatus);
    
    void displayMessage(String message);
    void displayTransientMessage(String message);

    void rumble(short controllerNumber, short lowFreqMotor, short highFreqMotor);
    void rumbleTriggers(short controllerNumber, short leftTrigger, short rightTrigger);

    void setHdrMode(boolean enabled, byte[] hdrMetadata);

    void setMotionEventState(short controllerNumber, byte motionType, short reportRateHz);

    default void cursorResult(int id, int status, int visibility) {}
    default void resolutionResult(int id, int status, int size) {}
    default void frameRateResult(int id, int status, int fps) {}
    default void bitrateResult(int id, int status, int kbps) {}
    void setControllerLED(short controllerNumber, byte r, byte g, byte b);
}
