// SPDX-License-Identifier: GPL-3.0-only
#include "router_mapping.hpp"
#include <plum/plum.h>
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#else
#include <arpa/inet.h>
#endif
#include <cstring>
#include <fstream>

namespace {
bool public_ipv4(const char *ip) {
    in_addr parsed{};
    if (inet_pton(AF_INET, ip, &parsed) != 1) return false;
    uint8_t b[4]{};
    std::memcpy(b, &parsed.s_addr, sizeof(b));
    if (b[0] == 0 || b[0] == 10 || b[0] == 127 || b[0] >= 224)
        return false;
    return !(b[0] == 100 && b[1] >= 64 && b[1] <= 127) &&
           !(b[0] == 169 && b[1] == 254) &&
           !(b[0] == 172 && b[1] >= 16 && b[1] <= 31) &&
           !(b[0] == 192 && (b[1] == 168 ||
               (b[1] == 0 && (b[2] == 0 || b[2] == 2)))) &&
           !(b[0] == 198 && (b[1] == 18 || b[1] == 19 ||
               (b[1] == 51 && b[2] == 100))) &&
           !(b[0] == 203 && b[1] == 0 && b[2] == 113);
}
}

void RouterMapping::status(const std::string &value) {
    if (value == status_) return;
    const auto temp = directory_ / "mapping-status.tmp";
    const auto target = directory_ / "mapping-status";
    std::ofstream file(temp, std::ios::binary);
    file << value;
    file.close();
#ifdef _WIN32
    if (file && MoveFileExW(temp.c_str(), target.c_str(), MOVEFILE_REPLACE_EXISTING))
        status_ = value;
#else
    std::error_code ec;
    if (file) {
        fs::rename(temp, target, ec);
        if (!ec) status_ = value;
    }
#endif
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
