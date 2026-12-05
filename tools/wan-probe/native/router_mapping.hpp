// SPDX-License-Identifier: GPL-3.0-only
#pragma once
#include "probe.hpp"

class RouterMapping {
public:
    explicit RouterMapping(fs::path directory) : directory_(std::move(directory)) {}
    ~RouterMapping();
    RouterMapping(const RouterMapping &) = delete;
    RouterMapping &operator=(const RouterMapping &) = delete;

    void add_candidate(rtc::Description &description);
    void refresh(Clock::time_point now);

private:
    void status(const std::string &value);
    fs::path directory_;
    std::string status_, address_;
    uint16_t port_ = 0;
    int mapping_ = -1;
    bool initialized_ = false;
    Clock::time_point next_check_{};
};
