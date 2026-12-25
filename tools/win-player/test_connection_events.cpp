// SPDX-License-Identifier: GPL-3.0-only
#include "connection_events.hpp"
#include "direct_health.hpp"
#include <string_view>

#undef NDEBUG
#include <cassert>

namespace {
struct Playback {
    PlayerConnection::DirectHealth health;
    uint32_t number = UINT32_MAX - 4; // Exercise frame-number wrap in the first sample.
    uint64_t now = 16000;
    uint64_t presented = 0;

    Playback() {
        health.network(true);
        assert(!health.tick(now, presented, 60, true)); // No first frame.
        health.first_frame(1000);
        assert(!health.tick(now - 1, presented, 60, true));
        assert(!health.tick(now, presented, 60, true));
    }

    bool window(int received = 40, int rendered = 40, int skip_every = 4,
                int cost_us = 500, int duration = 1000, bool focused = true) {
        for (int i = 1; i <= received; ++i) {
            number += (skip_every && i % skip_every == 0) ? 2 : 1;
            health.frame(number, true, cost_us);
        }
        presented += rendered;
        now += duration;
        return health.tick(now, presented, 60, focused);
    }

    void seven_windows() {
        for (int i = 0; i < 7; ++i) assert(!window());
    }
};

void test_direct_health() {
    Playback bad;
    bad.seven_windows();
    assert(bad.window()); // 40 received, 10 lost, exactly 20% loss for 8 s.

    auto resets = [](auto interrupt) {
        Playback p;
        p.seven_windows();
        interrupt(p);
        p.seven_windows(); // All failures break the consecutive sample sequence.
    };
    resets([](Playback& p) { assert(!p.window(40, 40, 5)); }); // Below threshold.
    resets([](Playback& p) { assert(!p.window(4, 4, 1)); }); // Too few frames.
    resets([](Playback& p) { assert(!p.window(0, 0)); });
    resets([](Playback& p) { assert(!p.window(40, 31)); }); // Local render lag.
    resets([](Playback& p) { assert(!p.window(40, 40, 4, 18000)); }); // Decoder stalls.
    resets([](Playback& p) { assert(!p.window(40, 40, 4, 500, 2501)); });
    resets([](Playback& p) { assert(!p.window(40, 40, 4, 500, 1000, false)); });
    resets([](Playback& p) { p.health.network(false); p.health.network(true); });
    resets([](Playback& p) { p.health.frame(++p.number, false, 0); }); // Local IDR request.
    resets([](Playback& p) { p.health.frame(++p.number, true, 100000); });
    resets([](Playback& p) { p.health.frame(p.number, true, 0); }); // Duplicate.
    resets([](Playback& p) { p.health.frame(p.number - 1, true, 0); }); // Reordered.
    resets([](Playback& p) { p.health.frame(p.number + 10000, true, 0); });
    resets([](Playback& p) { p.health.suspend(); });

    Playback healthy;
    healthy.health.network(false);
    for (int i = 0; i < 12; ++i) assert(!healthy.window());
    healthy.health.network(true);
    for (int i = 0; i < 12; ++i) assert(!healthy.window(40, 40, 0));
}
} // namespace

int main() {
    test_direct_health();
    using namespace PlayerConnection;
    using namespace std::literals;
    for (int code : {-1, 10054, 10060}) {
        const auto loss = termination(code, true);
        assert(loss.name == "network_error"sv);
        assert(loss.message.find(std::to_string(code)) != std::string::npos);
        assert(termination(code, false).name == "error"sv);
        assert(!stage_transport_failure(STAGE_VIDEO_STREAM_START, code));
    }
    assert(termination(WSAEINTR, true).name == "error"sv);
    assert(termination(WSAEACCES, true).name == "error"sv);
    assert(termination(ML_ERROR_NO_VIDEO_TRAFFIC, false).name == "network_error"sv);
    assert(termination(ML_ERROR_NO_VIDEO_FRAME, false).name == "network_error"sv);
    assert(termination(ML_ERROR_GRACEFUL_TERMINATION, false).name == "closed"sv);
    assert(termination(ML_ERROR_UNEXPECTED_EARLY_TERMINATION, false).name == "error"sv);
    assert(termination(ML_ERROR_FRAME_CONVERSION, false).name == "error"sv);
    for (int stage : {STAGE_RTSP_HANDSHAKE, STAGE_CONTROL_STREAM_START}) {
        assert(stage_transport_failure(stage, WSAECONNRESET));
        assert(stage_transport_failure(stage, WSAETIMEDOUT));
        for (int code : {-1, 401, 403, static_cast<int>(WSAEINTR)}) {
            assert(!stage_transport_failure(stage, code));
        }
    }
    return 0;
}
