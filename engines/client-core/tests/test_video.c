// SPDX-License-Identifier: GPL-3.0-only
#include "../src/Limelight-internal.h"

#undef NDEBUG
#include <assert.h>

// Exercise the real receive loop without sleeping or starting network threads.
enum Traffic { SILENT, FRAGMENTS, THEN_SILENT, KEY_FRAME };
static enum Traffic traffic;
static uint64_t elapsed;
static int termination;

static int receiveVideo(char* buffer) {
    elapsed += 100;
    if (traffic == SILENT || (traffic != FRAGMENTS && elapsed != 9000)) {
        return 0;
    }
    memset(buffer, 0, sizeof(RTP_PACKET));
    return sizeof(RTP_PACKET);
}

static int queueVideo(void) {
    if (traffic == KEY_FRAME) {
        notifyKeyFrameReceived();
    }
    return RTPF_RET_REJECTED; // leave ownership of the buffer with the loop
}

#define PltGetMillis() (42000 + elapsed)
#define PltIsThreadInterrupted(thread) (elapsed >= 20000)
#define setNonFatalRecvTimeoutMs(socket, timeout) 0
#define recvUdpSocket(socket, buffer, size, useSelect) receiveVideo(buffer)
#define RtpvAddPacket(queue, packet, size, entry) queueVideo()
#include "../src/VideoStream.c"

static void terminated(int error) {
    termination = error;
}

static void checkTraffic(enum Traffic pattern, int expected) {
    traffic = pattern;
    elapsed = 0;
    termination = 0;
    receivedDataFromPeer = false;
    receivedFullFrame = false;
    VideoReceiveThreadProc(NULL);
    assert(termination == expected);
    assert(elapsed == (expected ? 10000 : 20000));
}

int main(void) {
    StreamConfig.packetSize = 1024;
    ListenerCallbacks.connectionTerminated = terminated;
    checkTraffic(SILENT, ML_ERROR_NO_VIDEO_TRAFFIC);
    checkTraffic(FRAGMENTS, ML_ERROR_NO_VIDEO_FRAME);
    checkTraffic(THEN_SILENT, ML_ERROR_NO_VIDEO_FRAME);
    checkTraffic(KEY_FRAME, 0);
    return 0;
}
