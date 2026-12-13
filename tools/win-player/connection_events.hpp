// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <Limelight.h>
#include <winsock2.h>
#include <string>

namespace PlayerConnection {

inline bool is_network_stage(int stage) {
    return stage == STAGE_RTSP_HANDSHAKE || stage == STAGE_NAME_RESOLUTION ||
           stage == STAGE_CONTROL_STREAM_START;
}

inline bool transport_error(int code) {
    switch (code) {
        case WSAENETDOWN:
        case WSAENETUNREACH:
        case WSAENETRESET:
        case WSAECONNABORTED:
        case WSAECONNRESET:
        case WSAENOTCONN:
        case WSAETIMEDOUT:
        case WSAECONNREFUSED:
        case WSAEHOSTDOWN:
        case WSAEHOSTUNREACH:
            return true;
        default:
            return false;
    }
}

// A handshake can also fail on an explicit RTSP refusal (401/403), invalid
// authentication tag or local setup error. Only advance on a transport fault.
inline bool stage_transport_failure(int stage, int code) {
    return is_network_stage(stage) && (stage == STAGE_NAME_RESOLUTION || transport_error(code));
}

struct Event {
    const char* name;
    std::string message;
};

inline Event termination(int code, bool control_loss) {
    if (control_loss) {
        return {code == -1 || transport_error(code) ? "network_error" : "error",
                "串流控制通道已中断（错误码 " + std::to_string(code) + "）。"};
    }
    switch (code) {
        case ML_ERROR_GRACEFUL_TERMINATION:
            return {"closed", {}};
        case ML_ERROR_NO_VIDEO_TRAFFIC:
            return {"network_error", "未收到被控电脑的视频。请检查两端网络和被控电脑的串流服务。"};
        case ML_ERROR_NO_VIDEO_FRAME:
            return {"network_error", "未收到完整的视频画面。请检查网络稳定性，或降低串流码率后重试。"};
        default:
            return {"error", "远程桌面连接已中断（错误码 " + std::to_string(code) + "）。"};
    }
}

} // namespace PlayerConnection
