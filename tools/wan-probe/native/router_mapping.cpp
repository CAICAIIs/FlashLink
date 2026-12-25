// SPDX-License-Identifier: GPL-3.0-only
#include "router_mapping.hpp"
#include <fstream>
#ifdef _WIN32
#include <windows.h>
#endif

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
    fl_router_release(lease_);
}

void RouterMapping::prepare(rtc::Description &description, bool complete) {
    if (!inspected_) {
        inspected_ = true;
        char address[16]{};
        const int result = fl_router_local(address);
        if (result <= 0) {
            status(result == 0 ? "unneeded" : "unavailable");
            return;
        }
        interface_ = address;
    }
    if (interface_.empty()) return;

    // Start while the peer is gathering STUN candidates. Only use a UDP
    // socket which ICE actually bound on the default router's interface.
    for (auto local : description.candidates()) {
        if (local.type() != rtc::Candidate::Type::Host ||
            local.transportType() != rtc::Candidate::TransportType::Udp ||
            !local.resolve(rtc::Candidate::ResolveMode::Simple) ||
            local.address() != interface_ || !local.port()) continue;
        if (!internal_port_) {
            internal_port_ = *local.port();
            lease_ = fl_router_start(internal_port_);
        }
        if (!complete) return;
        if (*local.port() != internal_port_) continue;
        char external[16]{};
        if (!fl_router_snapshot(lease_, external, &port_)) break;
        address_ = external;
        std::string sdp = "candidate:flmap 1 UDP 16777215 " + address_ + " " +
            std::to_string(port_) + " typ srflx raddr " + interface_ +
            " rport " + std::to_string(internal_port_);
        rtc::Candidate mapped(sdp, local.mid());
        if (!description.hasCandidate(mapped)) description.addCandidate(mapped);
        status("mapped");
        return;
    }
    if (complete) {
        // The interface or local candidate may have changed during gathering.
        fl_router_cancel(lease_);
        status("unavailable");
    }
}

void RouterMapping::refresh(Clock::time_point now) {
    if (!port_ || now < next_check_) return;
    next_check_ = now + 2s;
    char current[16]{};
    uint16_t port{};
    const bool valid = fl_router_snapshot(lease_, current, &port) &&
        current == address_ && port == port_;
    if (!valid) fl_router_cancel(lease_);
    status(valid ? "mapped" : "unavailable");
}
