// SPDX-License-Identifier: GPL-3.0-only
#include "../src/ControlStream.c"

#undef NDEBUG
#include <assert.h>

static unsigned replies;

static void onResult(uint32_t id, uint32_t status, uint32_t value) {
    assert(id == 0x12345678);
    assert(status == 1);
    assert(value == 12000);
    replies++;
}

int main(void) {
    // Use the host's wire IDs independently of the client's constants.
    const struct {
        uint16_t type;
        void (**callback)(uint32_t, uint32_t, uint32_t);
    } settings[] = {
        { 0x6A41, &ListenerCallbacks.bitrateResult },
        { 0x6A43, &ListenerCallbacks.frameRateResult },
        { 0x6A45, &ListenerCallbacks.resolutionResult },
        { 0x6A47, &ListenerCallbacks.cursorResult },
    };
    // Decrypted V1 header followed by little-endian ID, status and value.
    struct {
        NVCTL_ENET_PACKET_HEADER_V1 header;
        uint8_t payload[13];
    } reply = { { 0 }, { 0x78, 0x56, 0x34, 0x12, 1, 0, 0, 0, 0xe0, 0x2e, 0, 0, 0xff } };
    const int length = sizeof(reply.header) + 12;

    AppVersionQuad[3] = -1;
    packetTypes = (short*)packetTypesGen7Enc;
    encryptedControlStream = true;

    // A client may probe before a control peer has connected.
    assert(LiSendBitrateRequest(1, 0) == -1);
    assert(LiSendFrameRateRequest(2, 0) == -1);
    assert(LiSendResolutionRequest(3, 0) == -1);
    assert(LiSendCursorRequest(4, 0) == -1);

    for (unsigned i = 0; i < sizeof(settings) / sizeof(settings[0]); i++) {
        reply.header.type = settings[i].type;
        *settings[i].callback = onResult;
        LiInitializeConnectionCallbacks(&ListenerCallbacks);
        assert(*settings[i].callback == NULL);
        assert(!needsAsyncCallback(reply.header.type));

        *settings[i].callback = onResult;
        encryptedControlStream = false;
        assert(!needsAsyncCallback(reply.header.type));
        encryptedControlStream = true;
        assert(needsAsyncCallback(reply.header.type));

        // Drain synchronously without network I/O or a background thread.
        assert(LbqInitializeLinkedBlockingQueue(&asyncCallbackQueue, 4) == LBQ_SUCCESS);
        queueAsyncCallback(&reply.header, length - 1);
        queueAsyncCallback(&reply.header, length + 1);
        assert(LbqGetItemCount(&asyncCallbackQueue) == 0);
        queueAsyncCallback(&reply.header, length);
        LbqSignalQueueDrain(&asyncCallbackQueue);
        asyncCallbackThreadFunc(NULL);
        assert(replies == i + 1);
        assert(LbqDestroyLinkedBlockingQueue(&asyncCallbackQueue) == NULL);
    }
    return 0;
}
