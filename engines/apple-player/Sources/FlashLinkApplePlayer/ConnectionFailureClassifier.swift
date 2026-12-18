// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Darwin
import Foundation

/// Aligns Apple player failure classification with tools/win-player/connection_events.hpp
/// and engines/client-core/src/Limelight.h error semantics.
public enum ConnectionFailureClassifier {
    public static func isNetworkStage(_ stage: Int32) -> Bool {
        stage == FL_STAGE_RTSP_HANDSHAKE ||
        stage == FL_STAGE_NAME_RESOLUTION ||
        stage == FL_STAGE_CONTROL_STREAM_START
    }

    public static func isPosixTransportError(_ code: Int32) -> Bool {
        switch code {
        case ENETDOWN,
             ENETUNREACH,
             ENETRESET,
             ECONNABORTED,
             ECONNRESET,
             ENOTCONN,
             ETIMEDOUT,
             ECONNREFUSED,
             EHOSTDOWN,
             EHOSTUNREACH,
             EPIPE:
            return true
        default:
            return false
        }
    }

    public static func isStageTransportFailure(stage: Int32, errorCode: Int32) -> Bool {
        isNetworkStage(stage) && (stage == FL_STAGE_NAME_RESOLUTION || isPosixTransportError(errorCode))
    }

    public static func classifyStageFailure(stage: Int32, stageName: String, errorCode: Int32) -> PlayerFailure {
        let isTransport = isStageTransportFailure(stage: stage, errorCode: errorCode)
        return PlayerFailure(
            category: .connectionFailed(stage: stageName, errorCode: errorCode, isTransportError: isTransport),
            message: "串流阶段 \(stageName) 失败（错误码 \(errorCode)）。"
        )
    }

    public static func classifyTermination(
        errorCode: Int32,
        controlStreamLost: Bool,
        receivedAnyVideoUnit: Bool,
        firstFramePresented: Bool
    ) -> PlayerFailure {
        if controlStreamLost {
            return PlayerFailure(
                category: .streamInterrupted(errorCode: errorCode, controlStreamLost: true),
                message: "串流控制通道已中断（错误码 \(errorCode)）。"
            )
        }

        switch errorCode {
        case FL_ML_ERROR_GRACEFUL_TERMINATION:
            return PlayerFailure(
                category: .remoteGracefulTermination,
                message: "远端主机已正常结束串流。"
            )
        case FL_ML_ERROR_NO_VIDEO_TRAFFIC:
            return PlayerFailure(
                category: .noVideoTraffic(errorCode: errorCode),
                message: "未收到被控电脑的视频包（错误码 \(errorCode)）。请检查两端网络、防火墙或端口偏移。"
            )
        case FL_ML_ERROR_NO_VIDEO_FRAME:
            let detail = receivedAnyVideoUnit
                ? "已收到部分视频数据但未组成完整关键帧（错误码 \(errorCode)）。"
                : "未收到完整的视频关键帧（错误码 \(errorCode)）。"
            return PlayerFailure(
                category: .noCompleteVideoFrame(errorCode: errorCode),
                message: detail
            )
        default:
            let message = firstFramePresented
                ? "远程桌面连接已中断（错误码 \(errorCode)）。"
                : "串流在首帧呈现前终止（错误码 \(errorCode)）。"
            return PlayerFailure(
                category: .streamInterrupted(errorCode: errorCode, controlStreamLost: false),
                message: message
            )
        }
    }
}
