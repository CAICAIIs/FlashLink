// SPDX-License-Identifier: GPL-3.0-only
#include "../src/RtspConnection.c"

#undef NDEBUG
#include <assert.h>

int main(void) {
    // No offset for direct connections. The bridge can shift in either direction.
    assert(applyPortOffset(47998) == 47998);
    LiSetPortOffset(1000);
    assert(applyPortOffset(47998) == 48998);
    assert(applyPortOffset(64535) == 65535);
    assert(applyPortOffset(64536) == 64536);
    LiSetPortOffset(-1000);
    assert(applyPortOffset(47998) == 46998);
    assert(applyPortOffset(1001) == 1);
    assert(applyPortOffset(1000) == 1000);
    LiSetPortOffset(0);
    assert(applyPortOffset(47998) == 47998);

    OPUS_MULTISTREAM_CONFIGURATION opus = { 0 };
    assert(parseOpusConfigFromParamString("5301234567", 8, &opus) == 0);
    assert(opus.channelCount == 8 && opus.mapping[7] == 7);
    assert(parseOpusConfigFromParamString("53012345678", 9, &opus) != 0);
    assert(parseOpusConfigFromParamString("53", 0, &opus) != 0);

    RTSP_MESSAGE request;
    assert(initializeRtspRequest(&request, "PLAY", "/"));
    int plainLength = 0;
    char* plain = sealRtspMessage(&request, &plainLength);
    assert(plain != NULL && plainLength > 0);
    free(plain);

    // The output length comes from the serialized request, never from the caller.
    encryptedRtspEnabled = true;
    encryptionCtx = PltCreateCryptoContext();
    assert(encryptionCtx != NULL);
    int sealedLength = 0;
    PENC_RTSP_HEADER sealed = (PENC_RTSP_HEADER)sealRtspMessage(&request, &sealedLength);
    assert(sealed != NULL);
    assert(sealedLength == plainLength + (int)sizeof(*sealed));
    assert(BE32(sealed->typeAndLength) == (ENCRYPTED_RTSP_BIT | (uint32_t)plainLength));

    // EOF/truncation before the declared record ends is a transport loss.
    // A complete record with an invalid authentication tag is terminal.
    RTSP_MESSAGE response;
    int error = -1;
    assert(!unsealRtspMessage(NULL, 0, &response, &error) && error == ECONNRESET);
    error = -1;
    assert(!unsealRtspMessage((char*)sealed, sealedLength - 1, &response, &error));
    assert(error == ECONNRESET);
    decryptionCtx = PltCreateCryptoContext();
    assert(decryptionCtx != NULL);
    error = -1;
    sealed->tag[0] ^= 1;
    assert(!unsealRtspMessage((char*)sealed, sealedLength, &response, &error));
    assert(error == -1);
    PltDestroyCryptoContext(decryptionCtx);
    free(sealed);
    PltDestroyCryptoContext(encryptionCtx);
    freeMessage(&request);
    return 0;
}
