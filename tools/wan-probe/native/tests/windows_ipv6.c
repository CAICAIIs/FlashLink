// SPDX-License-Identifier: GPL-3.0-only
// Pure selection test. No IPv6 adapter, WAN connectivity or TURN service required.
#include "udp.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void ipv6(addr_record_t *record, const char *address) {
    struct sockaddr_in6 *addr = (struct sockaddr_in6 *)&record->addr;
    addr->sin6_family = AF_INET6;
    addr->sin6_port = htons(32123);
    record->len = sizeof(*addr);
    record->socktype = SOCK_DGRAM;
    if (inet_pton(AF_INET6, address, &addr->sin6_addr) != 1)
        abort();
}

int main(void) {
    addr_record_t records[5] = {0}, expected[5];
    records[0].addr.ss_family = AF_INET;
    ipv6(&records[1], "2001:db8:1234:1::1");
    ipv6(&records[2], "2001:db8:1234:2::1");
    ipv6(&records[3], "fd00::1");
    ipv6(&records[4], "fe80::1");

    // Only the matching /64 changes. All other addresses, ports and socket types stay intact.
    memcpy(expected, records, sizeof(records));
    ipv6(&expected[2], "2001:db8:1234:2:abcd:ef01:2:3");
    const char *routes[] = {"2001:db8:1234:2:abcd:ef01:2:3", "2001:db8:1234:3::2",
                            "fd00::2", "fe80::2", "::", "::ffff:192.0.2.1"};
    for (size_t i = 0; i < sizeof(routes) / sizeof(routes[0]); ++i) {
        struct in6_addr source;
        if (inet_pton(AF_INET6, routes[i], &source) != 1)
            return 1;
        udp_prefer_ipv6_source(records, 5, &source);
        if (memcmp(expected, records, sizeof(records)) != 0) {
            fprintf(stderr, "Unexpected address or port after route %s\n", routes[i]);
            return 1;
        }
    }
    return 0;
}
