// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <rtc/rtc.hpp>
#include <nlohmann/json.hpp>
#include <algorithm>
#include <chrono>
#include <filesystem>
#include <iostream>
#include <functional>
#include <mutex>
#include <thread>

using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;
using Json = nlohmann::json;
using Channel = std::shared_ptr<rtc::DataChannel>;
namespace fs = std::filesystem;

struct Options {
    bool host;
    fs::path directory;
    std::string stun;
    int mbps = 10;
    int seconds = 10;
};

inline void check(bool condition, const char *message) {
    if (!condition) throw std::runtime_error(message);
}

inline int64_t now_us() {
    return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now().time_since_epoch()).count();
}

inline void emit(const Json &event) {
    static std::mutex output;
    std::lock_guard<std::mutex> lock(output);
    std::cout << event.dump() << std::endl;
}

inline void trace(const char *stage) { emit({{"event", "wan_trace"}, {"stage", stage}}); }

struct Channels {
    Channel control, media;
    std::string route;
};

enum class IceMode { DirectProbe, Paired, RelayRequired };
void negotiate(rtc::PeerConnection &peer, bool offerer, const fs::path &directory, Channels &channels,
               const std::string &prefix = {}, std::function<void(Channel)> on_extra = {},
               std::function<void(rtc::Description &, bool)> prepare_local = {}, IceMode mode = IceMode::DirectProbe);
void measure(const Options &options, const Channels &channels);
