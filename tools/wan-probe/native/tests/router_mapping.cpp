// SPDX-License-Identifier: GPL-3.0-only
// Exercise the signed-answer candidate without changing a developer's router.
#include "bridge_socket.hpp"
#include "router_mapping.hpp"
#include <plum/plum.h>
#include <fstream>
#include <cstring>

namespace {
const char *interface_ip = "192.168.7.2";
const char *external_ip = "93.184.216.34";
int requests = 0, released = 0, cleaned = 0, queries = 0, starts = 0;
uint16_t reported_port = 32123;
plum_state_t router_state = PLUM_STATE_SUCCESS;

rtc::Description local() {
    rtc::Description desc("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:0\r\n");
    desc.addCandidate(rtc::Candidate("candidate:1 1 UDP 2015363327 192.168.7.2 32123 typ host", "0"));
    return desc;
}
std::string mapping_status(const fs::path &dir) {
    std::ifstream file(dir / "mapping-status");
    std::string value;
    file >> value;
    return value;
}
}

extern "C" {
int plum_init(const plum_config_t *cfg) {
    check(cfg->dummytls_domain == nullptr, "unexpected external service");
    ++starts;
    return 0;
}
int plum_cleanup() { ++cleaned; return 0; }
int plum_get_local_address(char *out, size_t len) {
    return snprintf(out, len, "%s", interface_ip);
}
int plum_create_mapping(const plum_mapping_t *m, plum_mapping_callback_t) {
    check(m->protocol == PLUM_IP_PROTOCOL_UDP && m->internal_port == 32123, "wrong local ICE socket");
    ++requests;
    return 7;
}
int plum_query_mapping(int id, plum_state_t *state, plum_mapping_t *m) {
    check(id == 7, "wrong mapping");
    ++queries;
    *state = router_state;
    m->protocol = PLUM_IP_PROTOCOL_UDP;
    m->mapping_protocol = PLUM_MAPPING_PROTOCOL_UPNP;
    m->internal_port = reported_port;
    m->external_port = 51234;
    snprintf(m->external_host, sizeof(m->external_host), "%s", external_ip);
    return 0;
}
int plum_destroy_mapping(int id) { check(id == 7, "wrong release"); ++released; return 0; }
}

int main() {
    net::Runtime sockets;
    auto dir = fs::temp_directory_path() / ("flashlink-router-test-" + std::to_string(now_us()));
    check(fs::create_directory(dir), "temporary directory unavailable");
    {
        auto desc = local();
        RouterMapping router(dir);
        router_state = PLUM_STATE_PENDING;
        router.prepare(desc, false);
        router.prepare(desc, false);
        check(requests == 1 && !queries && desc.candidates().size() == 1,
              "must overlap discovery with ICE gathering");
        router_state = PLUM_STATE_SUCCESS;
        router.prepare(desc, true);
        const std::string sdp(desc);
        check(sdp.find("93.184.216.34 51234 typ srflx raddr 192.168.7.2 rport 32123") != std::string::npos &&
              mapping_status(dir) == "mapped", "external mapping absent from the answer");
        router_state = PLUM_STATE_FAILURE;
        router.refresh(Clock::now());
        check(mapping_status(dir) == "unavailable", "expired mapping reported active");
    }
    {
        router_state = PLUM_STATE_SUCCESS;
        external_ip = "100.64.0.10";
        auto desc = local();
        RouterMapping router(dir);
        router.prepare(desc, true);
        check(desc.candidates().size() == 1 && mapping_status(dir) == "unavailable", "CGNAT address advertised");
    }
    {
        interface_ip = "192.168.8.2";
        auto desc = local();
        RouterMapping router(dir);
        router.prepare(desc, true);
        check(desc.candidates().size() == 1 && mapping_status(dir) == "unavailable", "unrelated interface advertised");
    }
    check(requests == 2 && released == 2 && cleaned == 2, "mapping lifecycle mismatch");
    {
        interface_ip = "192.168.7.2";
        external_ip = "93.184.216.34";
        router_state = PLUM_STATE_PENDING;
        auto desc = local();
        RouterMapping router(dir);
        router.prepare(desc, false);
        int before = queries;
        router.prepare(desc, true);
        check(queries == before + 1 && released == 3, "late mapping polled or leaked");
        router_state = PLUM_STATE_SUCCESS;
        router.refresh(Clock::now());
        check(desc.candidates().size() == 1 && mapping_status(dir) == "unavailable",
              "late result changed signed answer");
    }
    {
        auto desc = local();
        RouterMapping router(dir);
        reported_port = 33333;
        router.prepare(desc, true);
        check(desc.candidates().size() == 1, "foreign socket mapped");
        reported_port = 32123;
    }
    {
        // QUIC sessions share the process, but not socket leases.
        auto first = fl_router_start(32123);
        auto second = fl_router_start(32123);
        check(first && second && starts == 5, "multiple global clients");
        fl_router_cancel(first);
        fl_router_cancel(first);
        check(released == 5 && cleaned == 4, "cancel must release only the retired mapping");
        fl_router_release(first);
        check(cleaned == 4, "destroyed libplum before last owner");
        fl_router_release(second);
        check(cleaned == 5 && released == 6, "early cancellation leaked a lease");
    }
    {
        auto initial = local();
        RouterMapping router(dir);
        router.prepare(initial, false);
        rtc::Description final_answer("v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:0\r\n");
        final_answer.addCandidate(rtc::Candidate("candidate:1 1 UDP 2015363327 192.168.8.2 32123 typ host", "0"));
        router.prepare(final_answer, true);
        check(final_answer.candidates().size() == 1 && released == 7,
              "retained a lease for an interface missing from the final answer");
    }
    fs::remove(dir / "mapping-status");
    fs::remove(dir);
}
