// SPDX-License-Identifier: GPL-3.0-only
#pragma once
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Each handle belongs to one ICE socket. The caller owns the handle until
// release, even when a late mapping was discarded at the SDP snapshot.
typedef struct fl_router_lease fl_router_lease;

// 1 = behind a router, 0 = public IPv4, -1 = no usable IPv4 interface.
int fl_router_local(char address[16]);
fl_router_lease *fl_router_start(uint16_t port);
// Never wait for discovery. An incomplete or invalid result is cancelled.
int fl_router_snapshot(fl_router_lease *lease, char address[16], uint16_t *port);
// Stop renewal before closing the socket. The final worker join in release
// can then run on a blocking thread.
void fl_router_cancel(fl_router_lease *lease);
void fl_router_release(fl_router_lease *lease);

#ifdef __cplusplus
}
#endif
