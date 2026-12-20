// SPDX-License-Identifier: GPL-3.0-only
#include "../src/Limelight-internal.h"

#undef NDEBUG
#include <assert.h>

// Delay the callback until after a competing termination has been reported.
static ThreadEntry pending;
static void* pendingContext;
static int queueTermination(ThreadEntry entry, void* context) {
    assert(!pending);
    pending = entry;
    pendingContext = context;
    return 0;
}

#define PltCreateThread(name, entry, context, thread) queueTermination(entry, context)
#define PltDetachThread(thread) ((void)0)
#include "../src/Connection.c"
#undef PltCreateThread
#undef PltDetachThread

// Exercise the actual ENet establishment and receive paths without sockets.
static ENetHost host;
static ENetPeer remote;
static int socketError;
static int nextEvent(ENetEvent* event) {
    if (socketError > 0) {
        SetLastSocketError(socketError);
        return -1;
    }
    if (socketError == 0) {
        return 0; // Timeout while waiting for the disconnect retransmission.
    }
    event->type = ENET_EVENT_TYPE_DISCONNECT;
    return 1;
}

enum SendFailure { ALLOCATION, ENCRYPTION, QUEUE, SERVICE };
static enum SendFailure failAt;
static int queuePacket(ENetPacket* packet) {
    if (failAt == QUEUE) {
        return -1;
    }
    enet_packet_destroy(packet);
    return 0;
}

static int serviceSend(void) {
    assert(failAt == SERVICE);
    SetLastSocketError(10054);
    return -1;
}

#define enet_packet_create(...) (failAt == ALLOCATION ? NULL : enet_packet_create(__VA_ARGS__))
#define PltEncryptMessage(...) (failAt != ENCRYPTION)
#define enet_peer_send(peer, channel, packet) queuePacket(packet)
#define enet_host_service(...) serviceSend()
#define serviceEnetHost(host, event, timeout) nextEvent(event)
#define enet_host_create(...) (&host)
#define enet_host_connect(...) (&remote)
#define enet_socket_set_option(...) ((void)0)
#define enet_peer_reset(...) ((void)0)
#define enet_host_destroy(...) SetLastSocketError(0)
#include "../src/ControlStream.c"

static int reportedCode;
static bool reportedLoss;
static uint64_t reportedTag;

static void onTermination(int code) {
    reportedCode = code;
    reportedLoss = LiWasControlStreamLost();
    reportedTag = LiGetTerminationTag();
}

static void deliverNotification(void) {
    assert(pending && !LiWasControlStreamLost());
    pending(pendingContext);
    pending = NULL;
    assert(!LiWasControlStreamLost());
    setTerminated(false);
}

static void checkNotification(int code, bool expectedLoss) {
    deliverNotification();
    assert(reportedCode == code && reportedLoss == expectedLoss);
}

int main(void) {
    client = &host;
    peer = &remote;
    AppVersionQuad[0] = 7;
    originalTerminationCallback = onTermination;
    ListenerCallbacks.connectionTerminated = ClInternalConnectionTerminated;
    assert(PltCreateMutex(&enetMutex) == 0);

    // A detached callback queued by A must still identify A after B has
    // registered the same static JNI function for another player.
    LiSetTerminationTag(0x100000001ULL);
    notifyControlStreamLoss(-1);
    LiSetTerminationTag(0x200000001ULL);
    checkNotification(-1, true);
    assert(reportedTag == 0x100000001ULL && LiGetTerminationTag() == 0);
    ListenerCallbacks.connectionTerminated(-1);
    checkNotification(-1, false);
    assert(reportedTag == 0x200000001ULL && LiGetTerminationTag() == 0);

    const int errors[] = {10054, 10060, -1, 0};
    for (size_t i = 0; i < sizeof(errors) / sizeof(errors[0]); i++) {
        socketError = errors[i];
        disconnectPending = socketError == 0;
        controlReceiveThreadFunc(NULL);
        ListenerCallbacks.connectionTerminated(-1);
        checkNotification(socketError ? socketError : -1, true);

        // The same numeric errors from a host termination or a local failure
        // must never acquire the control transport marker.
        ListenerCallbacks.connectionTerminated(socketError);
        notifyControlStreamLoss(10054);
        checkNotification(socketError, false);
    }

    // The periodic ping can observe the broken path before the receiver.
    // A local or queue failure with a stale socket error must stay terminal.
    usePeriodicPing = true;
    encryptedControlStream = true;
    for (failAt = ALLOCATION; failAt <= SERVICE; failAt++) {
        SetLastSocketError(10054);
        lossStatsThreadFunc(NULL);
        deliverNotification();
        assert(reportedLoss == (failAt == SERVICE));
        if (reportedLoss) assert(reportedCode == 10054);
    }

    // An input send uses the same control channel. A local send failure
    // retains its generic -1, while a socket failure carries its actual code.
    packetTypes = (short*)packetTypesGen7Enc;
    unsigned char data[4] = { 0 };
    failAt = QUEUE;
    assert(sendInputPacketOnControlStream(data, sizeof(data), CTRL_CHANNEL_GENERIC, 0, false) == -1);
    checkNotification(-1, false);
    failAt = SERVICE;
    assert(sendInputPacketOnControlStream(data, sizeof(data), CTRL_CHANNEL_GENERIC, 0, false) == -1);
    checkNotification(10054, true);

    // Live settings are optional. They report a failed send without ending
    // the connection, even when the same service call fails.
    AppVersionQuad[3] = -1;
    assert(LiSendBitrateRequest(1, 12000) == -1);
    assert(!pending);
    AppVersionQuad[3] = 0;

    LiInterruptConnection();
    lossStatsThreadFunc(NULL);
    assert(!pending);
    ConnectionInterrupted = false;

    LocalAddr.ss_family = RemoteAddr.ss_family = AF_INET;
    AddrLen = sizeof(struct sockaddr_in);
    ControlPortNumber = 47999;
    socketError = 10054;
    assert(startControlStream() == 10054);
    socketError = -1;
    assert(startControlStream() == ECONNRESET);
    socketError = 0;
    assert(startControlStream() == ETIMEDOUT);

    LiInterruptConnection();
    notifyControlStreamLoss(-1);
    assert(!pending);
    PltDeleteMutex(&enetMutex);
    return 0;
}
