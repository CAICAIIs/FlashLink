// SPDX-License-Identifier: GPL-3.0-only
#include "../src/AudioStream.c"

#undef NDEBUG
#include <assert.h>

// Independent AES-128-CBC fixtures generated with openssl enc, a zero key
// and IV = BE32(0x12345678 + sequence) followed by 12 zero bytes.
static const unsigned char payload[] = {
    0xf8, 0xff, 0xfe, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12
};
static const unsigned char shortFrame[] = {
    0x66, 0x2b, 0xc6, 0x11, 0xc1, 0x88, 0x42, 0xb4, 0xb9, 0x03, 0xcf, 0x1a, 0xd3, 0x03, 0x92, 0xf8
};
static const unsigned char alignedFrame[] = {
    0xd1, 0x0b, 0xc5, 0x40, 0xd9, 0x46, 0x3c, 0x35, 0x66, 0x31, 0xb7, 0x4c, 0xcd, 0xe3, 0xec, 0x40,
    0x6b, 0x95, 0xbb, 0x7b, 0x15, 0x6f, 0x7c, 0x72, 0x4d, 0x0c, 0x39, 0xc3, 0x89, 0x08, 0xf3, 0xa2
};

static int samples;

static void onSample(char* data, int length) {
    assert(length == (samples == 0 ? 3 : (int)sizeof(payload)));
    assert(memcmp(data, payload, length) == 0);
    samples++;
}

static void deliver(uint16_t sequence, const unsigned char* ciphertext, int length) {
    QUEUED_AUDIO_PACKET packet = { 0 };
    PRTP_PACKET rtp = (PRTP_PACKET)packet.data;
    rtp->sequenceNumber = sequence;
    memcpy(rtp + 1, ciphertext, length);
    packet.header.size = (int)sizeof(*rtp) + length;
    decodeInputData(&packet);
}

int main(void) {
    AudioEncryptionEnabled = true;
    AudioCallbacks.decodeAndPlaySample = onSample;
    avRiKeyId = 0x12345678;
    audioDecryptionCtx = PltCreateCryptoContext();
    assert(audioDecryptionCtx);

    // Reuse the context with a new IV. A block-aligned payload adds a full
    // padding block which must not reach the Opus decoder.
    deliver(1, shortFrame, sizeof(shortFrame));
    assert(samples == 1);
    deliver(2, alignedFrame, sizeof(alignedFrame));
    assert(samples == 2);

    // Corrupt the final padding byte via the preceding CBC block.
    unsigned char bad[sizeof(alignedFrame)], out[sizeof(alignedFrame)];
    unsigned char iv[16] = { 0x12, 0x34, 0x56, 0x7a };
    int length = sizeof(out);
    memcpy(bad, alignedFrame, sizeof(bad));
    bad[15] ^= 1;
    assert(!PltDecryptMessage(audioDecryptionCtx, ALGORITHM_AES_CBC, CIPHER_FLAG_RESET_IV | CIPHER_FLAG_FINISH,
                              (unsigned char*)StreamConfig.remoteInputAesKey, 16, iv, sizeof(iv),
                              NULL, 0, bad, sizeof(bad), out, &length));
    PltDestroyCryptoContext(audioDecryptionCtx);
    return 0;
}
