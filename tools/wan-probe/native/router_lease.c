// SPDX-License-Identifier: GPL-3.0-only
#include "router_lease.h"
#include <plum/plum.h>
#include <stdlib.h>
#include <string.h>

// libplum has one process-wide client. QUIC can have multiple sessions.
// Do not make a new answer wait for cleanup of the previous client's worker.
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
static SRWLOCK lock = SRWLOCK_INIT;
static int try_lock(void) { return TryAcquireSRWLockExclusive(&lock); }
static void enter(void) { AcquireSRWLockExclusive(&lock); }
static void leave(void) { ReleaseSRWLockExclusive(&lock); }
#else
#include <arpa/inet.h>
#include <pthread.h>
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static int try_lock(void) { return pthread_mutex_trylock(&lock) == 0; }
static void enter(void) { pthread_mutex_lock(&lock); }
static void leave(void) { pthread_mutex_unlock(&lock); }
#endif

struct fl_router_lease {
    int id;
    uint16_t port;
};
static unsigned users;

static int public_ipv4(const char *ip) {
    struct in_addr parsed;
    if (inet_pton(AF_INET, ip, &parsed) != 1) return 0;
    const uint8_t *b = (const uint8_t *)&parsed.s_addr;
    if (b[0] == 0 || b[0] == 10 || b[0] == 127 || b[0] >= 224)
        return 0;
    return !(b[0] == 100 && b[1] >= 64 && b[1] <= 127) &&
           !(b[0] == 169 && b[1] == 254) &&
           !(b[0] == 172 && b[1] >= 16 && b[1] <= 31) &&
           !(b[0] == 192 && (b[1] == 168 ||
               (b[1] == 0 && (b[2] == 0 || b[2] == 2)))) &&
           !(b[0] == 198 && (b[1] == 18 || b[1] == 19 ||
               (b[1] == 51 && b[2] == 100))) &&
           !(b[0] == 203 && b[1] == 0 && b[2] == 113);
}

int fl_router_local(char address[16]) {
    struct in_addr parsed;
    if (plum_get_local_address(address, 16) < 0 || inet_pton(AF_INET, address, &parsed) != 1)
        return -1;
    return !public_ipv4(address);
}

fl_router_lease *fl_router_start(uint16_t port) {
    if (port < 1024 || !try_lock()) return NULL;
    fl_router_lease *lease = malloc(sizeof(*lease));
    if (lease && !users) {
        plum_config_t config = {0};
        config.log_level = PLUM_LOG_LEVEL_NONE;
        config.discover_timeout = 1100;
        config.mapping_timeout = 1200;
        if (plum_init(&config) != PLUM_ERR_SUCCESS) {
            free(lease);
            lease = NULL;
        }
    }
    if (lease) {
        plum_mapping_t request = {0};
        request.protocol = PLUM_IP_PROTOCOL_UDP;
        request.internal_port = port;
        ++users;
        lease->port = port;
        lease->id = plum_create_mapping(&request, NULL);
    }
    leave();
    return lease;
}

int fl_router_snapshot(fl_router_lease *lease, char address[16], uint16_t *port) {
    if (!lease || lease->id < 0) return 0;
    plum_state_t state;
    plum_mapping_t result = {0};
    if (plum_query_mapping(lease->id, &state, &result) == PLUM_ERR_SUCCESS &&
        state == PLUM_STATE_SUCCESS && result.internal_port == lease->port &&
        result.external_port >= 1024 && result.protocol == PLUM_IP_PROTOCOL_UDP &&
        (result.mapping_protocol == PLUM_MAPPING_PROTOCOL_PCP ||
         result.mapping_protocol == PLUM_MAPPING_PROTOCOL_NATPMP ||
         result.mapping_protocol == PLUM_MAPPING_PROTOCOL_UPNP) &&
        memchr(result.external_host, 0, 16) && public_ipv4(result.external_host)) {
        memcpy(address, result.external_host, 16);
        *port = result.external_port;
        return 1;
    }
    // The signed answer is final. No trickle or renewal of unseen candidates.
    fl_router_cancel(lease);
    return 0;
}

void fl_router_cancel(fl_router_lease *lease) {
    if (lease && lease->id >= 0) {
        plum_destroy_mapping(lease->id);
        lease->id = -1;
    }
}

void fl_router_release(fl_router_lease *lease) {
    if (!lease) return;
    fl_router_cancel(lease);
    free(lease);
    enter();
    if (!--users) plum_cleanup();
    leave();
}
