// SPDX-License-Identifier: GPL-3.0-only
#include "../src/Limelight-internal.h"
#include <time.h>

#undef NDEBUG
#include <assert.h>

// Exercise the production receive queue, including real Reed-Solomon repair.
// Capture its output before the codec parser and replace the control channel.
static unsigned int delivered, losses, reports;
static uint16_t firstSeq;
static bool reusePackets, skipParity;
static void capture(PRTPV_QUEUE_ENTRY entry) {
    unsigned int offset = delivered + (skipParity && delivered >= 4 ? 2 : 0);
    assert(!entry->isParity);
    assert(entry->receiveTimeMs != 0);
    assert(entry->packet->sequenceNumber == U16(firstSeq + offset));
    assert(((unsigned char*)entry->packet)[MAX_RTP_HEADER_SIZE + sizeof(NV_VIDEO_PACKET)] == (uint8_t)(offset));
    delivered++;
    if (!reusePackets) {
        free(entry->packet);
    }
}

#define queueRtpPacket(entry) capture(entry)
#define notifyFrameLost(frame, speculative) ((void)losses++)
#define connectionSawFrame(frame) ((void)0)
#define connectionSendFrameFecStatus(status) ((void)reports++)
#include "../src/RtpVideoQueue.c"

enum { PACKET_SIZE = 1024, WIRE_SIZE = MAX_RTP_HEADER_SIZE + PACKET_SIZE };

static unsigned char* shard(unsigned int frame, uint16_t base, unsigned int index,
                            unsigned int count, unsigned int percent, uint8_t blocks) {
    unsigned char* bytes = calloc(1, WIRE_SIZE + sizeof(RTPV_QUEUE_ENTRY));
    assert(bytes);
    PRTP_PACKET packet = (PRTP_PACKET)bytes;
    packet->header = 0x80 | FLAG_EXTENSION;
    packet->sequenceNumber = U16(base + index);
    packet->timestamp = frame * 1500;
    PNV_VIDEO_PACKET nv = (PNV_VIDEO_PACKET)(bytes + MAX_RTP_HEADER_SIZE);
    nv->frameIndex = LE32(frame);
    nv->multiFecFlags = 0x10;
    nv->multiFecBlocks = blocks;
    nv->flags = FLAG_CONTAINS_PIC_DATA | (index == 0 ? FLAG_SOF : 0) | (index + 1 == count ? FLAG_EOF : 0);
    nv->fecInfo = LE32((count << 22) | (index << 12) | (percent << 4));
    bytes[MAX_RTP_HEADER_SIZE + sizeof(*nv)] = (uint8_t)(base + index - firstSeq);
    return bytes;
}

static void sendShard(PRTP_VIDEO_QUEUE q, unsigned char* bytes, int expected) {
    int result = RtpvAddPacket(q, (PRTP_PACKET)bytes, WIRE_SIZE, (PRTPV_QUEUE_ENTRY)(bytes + WIRE_SIZE));
    assert(result == expected);
    if (result == RTPF_RET_REJECTED) {
        free(bytes);
    }
}

static void start(PRTP_VIDEO_QUEUE q, uint16_t base) {
    RtpvInitializeQueue(q);
    q->nextContiguousSequenceNumber = firstSeq = base;
    delivered = losses = reports = 0;
    skipParity = false;
}

static void testBlocks(void) {
    RTP_VIDEO_QUEUE q;
    start(&q, 1);
    for (int block = 0; block < 4; ++block) {
        for (int i = 0; i < 3; ++i) {
            sendShard(&q, shard(1, 1 + block * 3, i, 3, 0, 0xc0 | (block << 4)), RTPF_RET_QUEUED);
        }
        assert(delivered == (block == 3 ? 12 : 0));
    }
    RtpvCleanupQueue(&q);

    start(&q, 65534);
    // Reorder across sequence wrap, with duplicates before and after the gap.
    const int order[] = {0, 3, 0, 3, 2, 1};
    for (int i = 0; i < 6; ++i) {
        sendShard(&q, shard(1, firstSeq, order[i], 4, 0, 0x40),
                  i == 2 || i == 3 ? RTPF_RET_REJECTED : RTPF_RET_QUEUED);
    }
    assert(delivered == 0 && q.receivedOosData && q.multiFecCurrentBlockNumber == 1);
    for (int i = 3; i >= 0; --i) {
        sendShard(&q, shard(1, 2, i, 4, 0, 0x50), RTPF_RET_QUEUED);
    }
    assert(delivered == 8 && q.currentFrameNumber == 2);
    sendShard(&q, shard(1, 2, 3, 4, 0, 0x50), RTPF_RET_REJECTED);

    // Abandon a partial block and reuse its indexes in the following frame.
    sendShard(&q, shard(2, 6, 1, 3, 0, 0), RTPF_RET_QUEUED);
    sendShard(&q, shard(2, 6, 2, 3, 0, 0), RTPF_RET_QUEUED);
    delivered = 0;
    firstSeq = 9;
    for (int i = 2; i >= 0; --i) {
        sendShard(&q, shard(3, firstSeq, i, 3, 0, 0), RTPF_RET_QUEUED);
    }
    assert(delivered == 3 && losses != 0 && reports == 1);
    RtpvCleanupQueue(&q);
}

static void testRecovery(bool corrupt) {
    RTP_VIDEO_QUEUE q;
    start(&q, 65534);
    unsigned char* packets[6];
    // Follow the recovered block with an ordered block. RTP numbers for
    // parity must be skipped at the boundary when delivering data.
    uint8_t blocks = corrupt ? 0 : 0x40;
    for (int i = 0; i < 6; ++i) {
        packets[i] = shard(1, firstSeq, i, 4, 50, blocks);
    }
    if (corrupt) {
        // The first missing shard will look valid but contain wrong data.
        // A bad EOF in the second recovered shard must invalidate both.
        packets[1][MAX_RTP_HEADER_SIZE + sizeof(NV_VIDEO_PACKET)] ^= 1;
        ((PNV_VIDEO_PACKET)(packets[3] + MAX_RTP_HEADER_SIZE))->flags &= ~FLAG_EOF;
    }
    // Restore the RTP and FEC metadata the host writes over parity bytes.
    reed_solomon* rs = reed_solomon_new(4, 2);
    assert(rs);
    assert(reed_solomon_encode(rs, packets, 6, WIRE_SIZE) == 0);
    reed_solomon_release(rs);
    for (int i = 4; i < 6; ++i) {
        unsigned char* header = shard(1, firstSeq, i, 4, 50, 0);
        memcpy(packets[i], header, MAX_RTP_HEADER_SIZE);
        PNV_VIDEO_PACKET nv = (PNV_VIDEO_PACKET)(packets[i] + MAX_RTP_HEADER_SIZE);
        nv->frameIndex = LE32(1);
        nv->multiFecBlocks = blocks;
        nv->fecInfo = ((PNV_VIDEO_PACKET)(header + MAX_RTP_HEADER_SIZE))->fecInfo;
        free(header);
    }
    // Lose two data shards in release builds. Debug FEC validation reserves
    // one parity shard to simulate an additional loss.
    free(packets[1]);
    sendShard(&q, packets[0], RTPF_RET_QUEUED);
    sendShard(&q, packets[2], RTPF_RET_QUEUED);
#ifdef FEC_VALIDATION_MODE
    sendShard(&q, packets[3], RTPF_RET_QUEUED);
#else
    free(packets[3]);
#endif
    sendShard(&q, packets[4], RTPF_RET_QUEUED);
    assert(!delivered);
    sendShard(&q, packets[5], RTPF_RET_QUEUED);
    assert(!delivered && losses == 0 && reports == 1 && !q.receivedOosData);
    if (corrupt) {
        assert(q.pendingFecBlockList.count == 4);
        sendShard(&q, shard(1, firstSeq, 1, 4, 50, 0), RTPF_RET_QUEUED);
        assert(!delivered);
        sendShard(&q, shard(1, firstSeq, 3, 4, 50, 0), RTPF_RET_QUEUED);
        assert(delivered == 4);
    }
    else {
        assert(q.multiFecCurrentBlockNumber == 1);
        skipParity = true;
        sendShard(&q, shard(1, 4, 0, 2, 0, 0x50), RTPF_RET_QUEUED);
        sendShard(&q, shard(1, 4, 1, 2, 0, 0x50), RTPF_RET_QUEUED);
        assert(delivered == 6);
    }
    RtpvCleanupQueue(&q);
}

static void testBounds(void) {
    RTP_VIDEO_QUEUE q;
    start(&q, 1);
    sendShard(&q, shard(1, firstSeq, 0, 2, 0, 0), RTPF_RET_QUEUED);
    // Unnumberable blocks, empty data and indexes outside the new block
    // must not discard the valid partial frame already queued.
    sendShard(&q, shard(2, 3, 0, 1023, 20, 0), RTPF_RET_REJECTED);
    sendShard(&q, shard(2, 3, 0, 0, 0, 0), RTPF_RET_REJECTED);
    sendShard(&q, shard(2, 3, 2, 2, 0, 0), RTPF_RET_REJECTED);
    sendShard(&q, shard(1, firstSeq, 1, 2, 0, 0), RTPF_RET_QUEUED);
    assert(delivered == 2 && !losses && !reports);
    RtpvCleanupQueue(&q);
}

enum Pattern { ORDERED, EARLY_SWAP, STRIDED, REVERSED };

static void replay(enum Pattern pattern, int count, int rounds, const char* label) {
    // Reuse packet storage to isolate queue work from the allocator. Every
    // block is submitted before the next one overwrites its packet headers.
    unsigned char* packets[1023];
    RTP_VIDEO_QUEUE q;
    start(&q, 1);
    reusePackets = true;
    for (int i = 0; i < count; ++i) {
        packets[i] = shard(1, firstSeq, i, count, 0, 0);
    }
    clock_t begin = clock();
    for (int frame = 1; frame <= rounds; ++frame) {
        delivered = 0;
        firstSeq = U16((frame - 1) * count + 1);
        for (int i = 0; i < count; ++i) {
            int index = i;
            if (pattern == EARLY_SWAP && (i == 4 || i == 5)) index = i ^ 1;
            if (pattern == STRIDED) index = (i * 17) % count;
            if (pattern == REVERSED) index = count - i - 1;
            unsigned char* bytes = packets[index];
            ((PRTP_PACKET)bytes)->sequenceNumber = U16(firstSeq + index);
            ((PNV_VIDEO_PACKET)(bytes + MAX_RTP_HEADER_SIZE))->frameIndex = LE32((uint32_t)frame);
            sendShard(&q, bytes, RTPF_RET_QUEUED);
        }
        assert(delivered == (unsigned int)count);
    }
    if (label) {
        printf("%s %.4f us/block\n", label, (double)(clock() - begin) * 1000000 / CLOCKS_PER_SEC / rounds);
    }
    RtpvCleanupQueue(&q);
    for (int i = 0; i < count; ++i) {
        free(packets[i]);
    }
    reusePackets = false;
}

int main(int argc, char** argv) {
    AppVersionQuad[0] = 8;
    StreamConfig.packetSize = PACKET_SIZE;
    if (argc == 2 && strcmp(argv[1], "--bench") == 0) {
        replay(ORDERED, 128, 20000, "ordered");
        replay(EARLY_SWAP, 128, 20000, "swap");
        replay(STRIDED, 128, 20000, "stride17");
        replay(REVERSED, 128, 20000, "reversed");
        return 0;
    }
    testBlocks();
    testRecovery(false);
#ifndef FEC_VALIDATION_MODE
    testRecovery(true);
#endif
    testBounds();
    replay(ORDERED, 128, 2, NULL);
    replay(EARLY_SWAP, 128, 2, NULL);
    replay(STRIDED, 128, 2, NULL);
    replay(REVERSED, 1023, 2, NULL);
    return 0;
}
