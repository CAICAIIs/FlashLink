// SPDX-License-Identifier: GPL-3.0-only
#include "router_mapping.hpp"
#include <plum/plum.h>
#include <winsock2.h>
#include <ws2tcpip.h>
#include <fstream>

namespace {
bool public_ipv4(const char *ip) {
    in_addr parsed{};
    if (inet_pton(AF_INET, ip, &parsed) != 1) return false;
    const auto &octet = parsed.S_un.S_un_b;
    if (octet.s_b1 == 0 || octet.s_b1 == 10 || octet.s_b1 == 127 || octet.s_b1 >= 224)
        return false;
    return !(octet.s_b1 == 100 && octet.s_b2 >= 64 && octet.s_b2 <= 127) &&
           !(octet.s_b1 == 169 && octet.s_b2 == 254) &&
           !(octet.s_b1 == 172 && octet.s_b2 >= 16 && octet.s_b2 <= 31) &&
           !(octet.s_b1 == 192 && (octet.s_b2 == 168 ||
               (octet.s_b2 == 0 && (octet.s_b3 == 0 || octet.s_b3 == 2)))) &&
           !(octet.s_b1 == 198 && (octet.s_b2 == 18 || octet.s_b2 == 19 ||
               (octet.s_b2 == 51 && octet.s_b3 == 100))) &&
           !(octet.s_b1 == 203 && octet.s_b2 == 0 && octet.s_b3 == 113);
}
}

void RouterMapping::status(const std::string &value) {
    if (value == status_) return;
    const auto temp = directory_ / "mapping-status.tmp";
    const auto target = directory_ / "mapping-status";
    std::ofstream file(temp, std::ios::binary);
    file << value;
    file.close();
    if (file && MoveFileExW(temp.c_str(), target.c_str(), MOVEFILE_REPLACE_EXISTING))
        status_ = value;
}

RouterMapping::~RouterMapping() {
    if (mapping_ >= 0) plum_destroy_mapping(mapping_);
    if (initialized_) plum_cleanup();
}

void RouterMapping::add_candidate(rtc::Description &description) {
    // Only an authenticated offer reaches this host process. Use the port that
    // ICE actually bound on the router's interface, never a GameStream port.
    char interface_ip[PLUM_MAX_ADDRESS_LEN]{};
    if (plum_get_local_address(interface_ip, sizeof(interface_ip)) < 0) {
        status("unavailable");
        return;
    }
    for (auto local : description.candidates()) {
        if (local.type() != rtc::Candidate::Type::Host ||
            local.transportType() != rtc::Candidate::TransportType::Udp ||
            !local.resolve() || local.address() != interface_ip || !local.port()) continue;
        if (public_ipv4(interface_ip)) {
            status("unneeded");
            return;
        }
        plum_config_t config{};
        config.log_level = PLUM_LOG_LEVEL_NONE;
        config.discover_timeout = 1100;
        config.mapping_timeout = 1200;
        if (plum_init(&config) != PLUM_ERR_SUCCESS) break;
        initialized_ = true;
        plum_mapping_t request{};
        request.protocol = PLUM_IP_PROTOCOL_UDP;
        request.internal_port = *local.port();
        mapping_ = plum_create_mapping(&request, nullptr);
        const auto deadline = Clock::now() + 3500ms;
        while (mapping_ >= 0 && Clock::now() < deadline) {
            plum_state_t state{};
            plum_mapping_t result{};
            if (plum_query_mapping(mapping_, &state, &result) < 0 || state == PLUM_STATE_FAILURE) break;
            if (state == PLUM_STATE_SUCCESS) {
                if (!public_ipv4(result.external_host) || !result.external_port ||
                    result.internal_port != request.internal_port ||
                    result.mapping_protocol == PLUM_MAPPING_PROTOCOL_DIRECT) break;
                address_ = result.external_host;
                port_ = result.external_port;
                // A server-reflexive candidate with its related ICE socket. The
                // peer still performs connectivity checks and DTLS verification.
                std::string sdp = "candidate:flmap 1 UDP 16777215 " + address_ + " " +
                    std::to_string(port_) + " typ srflx raddr " + interface_ip +
                    " rport " + std::to_string(request.internal_port);
                rtc::Candidate mapped(sdp, local.mid());
                if (!description.hasCandidate(mapped)) description.addCandidate(mapped);
                status("mapped");
                return;
            }
            std::this_thread::sleep_for(25ms);
        }
        // A late mapping wasn't signaled. Release it and continue with ICE/STUN.
        if (mapping_ >= 0) {
            plum_destroy_mapping(mapping_);
            mapping_ = -1;
        }
        break;
    }
    status("unavailable");
}

void RouterMapping::refresh(Clock::time_point now) {
    if (!port_ || now < next_check_) return;
    next_check_ = now + 2s;
    plum_state_t state{};
    plum_mapping_t current{};
    const bool valid = plum_query_mapping(mapping_, &state, &current) == PLUM_ERR_SUCCESS &&
        state == PLUM_STATE_SUCCESS && current.external_host == address_ && current.external_port == port_;
    status(valid ? "mapped" : "unavailable");
}
