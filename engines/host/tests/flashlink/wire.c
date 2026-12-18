// SPDX-License-Identifier: GPL-3.0-only
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "Input.h"
#include "RtpAudioQueue.h"
#include "Rtsp.h"
#include "rs.h"

// The same assertions must hold for the header sets used on both sides.
_Static_assert(sizeof(RTP_PACKET) == 12 && offsetof(RTP_PACKET, timestamp) == 4, "RTP");
_Static_assert(sizeof(NV_VIDEO_PACKET) == 16 && offsetof(NV_VIDEO_PACKET, fecInfo) == 12, "video FEC");
_Static_assert(sizeof(AUDIO_FEC_HEADER) == 12 && offsetof(AUDIO_FEC_HEADER, baseTimestamp) == 4, "audio FEC");
_Static_assert(sizeof(NV_KEYBOARD_PACKET) == 14 && offsetof(NV_KEYBOARD_PACKET, keyCode) == 9, "keyboard");
_Static_assert(sizeof(SS_CONTROLLER_TOUCH_PACKET) == 28 &&
               offsetof(SS_CONTROLLER_TOUCH_PACKET, pointerId) == 12, "controller touch");
_Static_assert(RTPA_DATA_SHARDS == 4 && RTPA_FEC_SHARDS == 2, "audio matrix");
#ifdef FLASHLINK_HOST_VECTOR
_Static_assert(offsetof(NV_VIDEO_PACKET, extraFlags) == 9, "host LTR flag");
_Static_assert(offsetof(SS_CONTROLLER_TOUCH_PACKET, touchpadIndex) == 11, "host touchpad index");
#else
_Static_assert(offsetof(NV_VIDEO_PACKET, reserved) == 9, "client reserved byte");
_Static_assert(offsetof(SS_CONTROLLER_TOUCH_PACKET, zero) + 1 == 11, "client reserved touch byte");
#endif

// Platform.h disables assert() outside LC_DEBUG builds.
#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #expr); exit(1); \
} } while (0)

static void check_packets(void) {
    // Input length is big-endian, while the event and key code are little-endian.
    const uint8_t key[] = {0, 0, 0, 10, 3, 0, 0, 0, 1, 0x41, 0x80, 2, 0, 0};
    NV_KEYBOARD_PACKET keyboard;
    memcpy(&keyboard, key, sizeof(keyboard));
    CHECK(BE32(keyboard.header.size) == sizeof(key) - 4);
    CHECK(LE32(keyboard.header.magic) == KEY_DOWN_EVENT_MAGIC);
    CHECK(LE16((uint16_t)keyboard.keyCode) == 0x8041 && keyboard.modifiers == MODIFIER_CTRL);

    // Network-order RTP, four extension bytes, then the little-endian video header.
    const uint8_t video[] = {
        0x90, 0, 0x12, 0x34, 1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0x34, 0x12, 0, 0x78, 0x56, 0x34, 0x12, 1, 0, 0x10, 0, 0x90, 0x21, 0, 2
    };
    RTP_PACKET rtp;
    NV_VIDEO_PACKET packet;
    _Static_assert(sizeof(video) == MAX_RTP_HEADER_SIZE + sizeof(packet), "extended video header");
    memcpy(&rtp, video, sizeof(rtp));
    memcpy(&packet, video + MAX_RTP_HEADER_SIZE, sizeof(packet));
    CHECK((rtp.header & FLAG_EXTENSION) && BE16(rtp.sequenceNumber) == 0x1234);
    CHECK(BE32(rtp.timestamp) == 0x01020304 && LE32(packet.streamPacketIndex) == 0x123400);
    CHECK(LE32(packet.frameIndex) == 0x12345678 && packet.flags == FLAG_CONTAINS_PIC_DATA);
    uint32_t fec = LE32(packet.fecInfo);
    CHECK((fec >> 22) == 8 && ((fec >> 12) & 0x3ff) == 2 && ((fec >> 4) & 0xff) == 25);
}

static void check_rtsp(void) {
    char request[] = "SETUP streamid=video/0/0 RTSP/1.0\r\nCSeq: 7\r\nTransport: unicast\r\n\r\n";
    RTSP_MESSAGE msg;
    CHECK(parseRtspMessage(&msg, request, sizeof(request) - 1) == RTSP_ERROR_SUCCESS);
    CHECK(msg.type == TYPE_REQUEST && msg.sequenceNumber == 7);
    CHECK(strcmp(msg.message.request.command, "SETUP") == 0);
    CHECK(strcmp(msg.message.request.target, "streamid=video/0/0") == 0);
    int size;
    char *encoded = serializeRtspMessage(&msg, &size);
    CHECK(encoded && size == sizeof(request) - 1 && memcmp(encoded, request, size) == 0);
    free(encoded);
    freeMessage(&msg);

    char response[] = "RTSP/1.0 200 OK\r\nCSeq: 7\r\nContent-Length: 5\r\n\r\nv=0\r\n";
    CHECK(parseRtspMessage(&msg, response, sizeof(response) - 1) == RTSP_ERROR_SUCCESS);
    CHECK(msg.type == TYPE_RESPONSE && msg.message.response.statusCode == 200);
    CHECK(msg.payloadLength == 5 && memcmp(msg.payload, "v=0\r\n", 5) == 0);
    freeMessage(&msg);
}

enum { VIDEO_DATA = 8, MAX_BYTES = 1024, PARITY = 2, MAX_SHARDS = VIDEO_DATA + PARITY };

static void check_fec(FILE *vectors, int data, int bytes) {
    int total = data + PARITY;
    uint8_t storage[MAX_SHARDS][MAX_BYTES] = {0};
    uint8_t *shards[MAX_SHARDS];
    for (int i = 0; i < total; i++) shards[i] = storage[i];
    for (int i = 0; i < data; i++) {
        for (int j = 0; j < bytes; j++) shards[i][j] = (uint8_t)(61 * i + j * (13 + i * 2) + (j >> 3));
    }

    reed_solomon *rs = reed_solomon_new(data, PARITY);
    CHECK(rs != NULL);
    if (data == RTPA_DATA_SHARDS) {
        // Audio uses the fixed matrix in stream.cpp and RtpAudioQueue.c.
        const uint8_t audio[] = {0x77, 0x40, 0x38, 0x0e, 0xc7, 0xa7, 0x0d, 0x6c};
#ifdef FLASHLINK_HOST_VECTOR
        memcpy(rs->p, audio, sizeof(audio));
#else
        memcpy(rs->m + data * data, audio, sizeof(audio));
        memcpy(rs->parity, audio, sizeof(audio));
#endif
    }
#ifdef FLASHLINK_HOST_VECTOR
    CHECK(reed_solomon_encode(rs, shards, total, bytes) == 0);
    for (int i = data; i < total; i++) CHECK(fwrite(shards[i], bytes, 1, vectors) == 1);
#else
    for (int i = data; i < total; i++) CHECK(fread(shards[i], bytes, 1, vectors) == 1);
    // Lose every pair containing at least one data shard, including data + parity.
    uint8_t original[MAX_SHARDS][MAX_BYTES];
    memcpy(original, storage, sizeof(storage));
    for (int i = 0; i < data; i++) {
        for (int j = i + 1; j < total; j++) {
            uint8_t missing[MAX_SHARDS] = {0};
            missing[i] = missing[j] = 1;
            memcpy(storage, original, sizeof(storage));
            memset(shards[i], 0, bytes);
            memset(shards[j], 0, bytes);
            CHECK(reed_solomon_reconstruct(rs, shards, missing, total, bytes) == 0);
            CHECK(memcmp(storage, original, data * sizeof(storage[0])) == 0);
        }
    }
    uint8_t missing[MAX_SHARDS] = {1, 1, 1};
    CHECK(reed_solomon_reconstruct(rs, shards, missing, total, bytes) != 0);
#endif
    reed_solomon_release(rs);
}

int main(int argc, char **argv) {
    CHECK(argc == 2);
    check_packets();
    check_rtsp();
    reed_solomon_init();
#ifdef FLASHLINK_HOST_VECTOR
    FILE *vectors = fopen(argv[1], "wb");
#else
    FILE *vectors = fopen(argv[1], "rb");
#endif
    CHECK(vectors != NULL);
    check_fec(vectors, RTPA_DATA_SHARDS, 240);
    check_fec(vectors, VIDEO_DATA, MAX_BYTES);
    CHECK(fclose(vectors) == 0);
    return 0;
}
