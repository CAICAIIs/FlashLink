// SPDX-License-Identifier: GPL-3.0-only
#include "connection_events.hpp"
#include <string_view>

#undef NDEBUG
#include <cassert>

int main() {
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
