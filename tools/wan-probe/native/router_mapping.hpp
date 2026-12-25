// SPDX-License-Identifier: GPL-3.0-only
#pragma once
#include "probe.hpp"
#include "router_lease.h"

class RouterMapping {
public:
    explicit RouterMapping(fs::path directory) : directory_(std::move(directory)) {}
    ~RouterMapping();
    RouterMapping(const RouterMapping &) = delete;
    RouterMapping &operator=(const RouterMapping &) = delete;

    void prepare(rtc::Description &description, bool complete);
    void refresh(Clock::time_point now);

private:
    void status(const std::string &value);
    fs::path directory_;
    std::string status_, address_, interface_;
    uint16_t port_ = 0, internal_port_ = 0;
    fl_router_lease *lease_ = nullptr;
    bool inspected_ = false;
    Clock::time_point next_check_{};
};
