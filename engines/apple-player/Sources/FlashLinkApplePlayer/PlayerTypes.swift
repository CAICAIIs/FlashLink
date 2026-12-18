// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Foundation

public enum AppleVideoCodec: String, Sendable, CaseIterable {
    case h264
    case hevc

    public var limelightFormatMask: Int32 {
        switch self {
        case .h264:
            return FL_VIDEO_FORMAT_H264
        case .hevc:
            return FL_VIDEO_FORMAT_H265
        }
    }

    public init?(limelightVideoFormat: Int32) {
        if (limelightVideoFormat & 0x000F) != 0 {
            self = .h264
        } else if (limelightVideoFormat & 0x0F00) != 0 {
            self = .hevc
        } else {
            return nil
        }
    }
}

public enum AppleStreamingMode: Int32, Sendable {
    case local = 0
    case remote = 1
    case auto = 2
}

/// Session launch parameters supplied by the session layer (#146) or test harness.
/// The player never persists pairing credentials, selects relays, or initiates retries.
public struct AppleStreamLaunchParameters: Sendable, Equatable {
    /// Fallback Sunshine `appversion` matching `crates/host-windows/src/client/gamestream.rs`.
    /// A negative 4th component (`-1`) is required by `engines/client-core` (`IS_SUNSHINE`)
    /// to advertise Sunshine video encryption in SDP when `/serverinfo` did not supply one.
    public static let defaultSunshineAppVersion = "7.1.431.-1"

    public var attemptId: UInt64
    public var address: String
    public var appVersion: String
    public var gfeVersion: String?
    public var rtspSessionURL: String?
    public var serverCodecModeSupport: Int32
    public var portOffset: Int32

    public var width: Int32
    public var height: Int32
    public var fps: Int32
    public var bitrateKbps: Int32
    public var packetSize: Int32
    public var streamingMode: AppleStreamingMode
    public var codec: AppleVideoCodec
    public var clientRefreshRateX100: Int32
    public var colorSpace: Int32
    public var colorRange: Int32
    public var encryptionFlags: UInt32
    public var remoteInputAesKey: Data
    public var remoteInputAesIv: Data

    public init(
        attemptId: UInt64,
        address: String,
        appVersion: String = AppleStreamLaunchParameters.defaultSunshineAppVersion,
        gfeVersion: String? = "3.23.0.74",
        rtspSessionURL: String? = nil,
        serverCodecModeSupport: Int32 = 0x00001,
        portOffset: Int32 = 0,
        width: Int32 = 1920,
        height: Int32 = 1080,
        fps: Int32 = 60,
        bitrateKbps: Int32 = 20_000,
        packetSize: Int32? = nil,
        streamingMode: AppleStreamingMode? = nil,
        codec: AppleVideoCodec = .h264,
        clientRefreshRateX100: Int32 = 0,
        colorSpace: Int32 = FL_COLORSPACE_REC_709,
        colorRange: Int32 = FL_COLOR_RANGE_LIMITED,
        encryptionFlags: UInt32 = UInt32(bitPattern: Int32(bitPattern: FL_ENCFLG_ALL)),
        remoteInputAesKey: Data,
        remoteInputAesIv: Data
    ) {
        self.attemptId = attemptId
        self.address = address
        self.appVersion = appVersion
        self.gfeVersion = gfeVersion
        self.rtspSessionURL = rtspSessionURL
        self.serverCodecModeSupport = serverCodecModeSupport
        self.portOffset = portOffset
        self.width = width
        self.height = height
        self.fps = fps
        self.bitrateKbps = bitrateKbps
        self.packetSize = packetSize ?? (address == "127.0.0.1" ? 1024 : 1392)
        self.streamingMode = streamingMode ?? (address == "127.0.0.1" ? .remote : .auto)
        self.codec = codec
        self.clientRefreshRateX100 = clientRefreshRateX100
        self.colorSpace = colorSpace
        self.colorRange = colorRange
        self.encryptionFlags = encryptionFlags
        self.remoteInputAesKey = remoteInputAesKey
        self.remoteInputAesIv = remoteInputAesIv
    }

    public static func makeAesIv(rikeyId: UInt32) -> Data {
        var bytes = [UInt8](repeating: 0, count: 16)
        bytes[0] = UInt8((rikeyId >> 24) & 0xFF)
        bytes[1] = UInt8((rikeyId >> 16) & 0xFF)
        bytes[2] = UInt8((rikeyId >> 8) & 0xFF)
        bytes[3] = UInt8(rikeyId & 0xFF)
        return Data(bytes)
    }

    public static func decodeHex16(_ hex: String) -> Data? {
        let trimmed = hex.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count == 32 else { return nil }
        var bytes: [UInt8] = []
        bytes.reserveCapacity(16)
        var idx = trimmed.startIndex
        while idx < trimmed.endIndex {
            let next = trimmed.index(idx, offsetBy: 2)
            guard let byte = UInt8(trimmed[idx..<next], radix: 16) else {
                return nil
            }
            bytes.append(byte)
            idx = next
        }
        return Data(bytes)
    }

    public func validate() throws {
        guard attemptId > 0 else {
            throw AppleStreamValidationError.invalidAttemptId
        }
        guard !address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw AppleStreamValidationError.emptyAddress
        }
        guard width > 0, height > 0 else {
            throw AppleStreamValidationError.invalidDimensions(width: width, height: height)
        }
        guard fps > 0 else {
            throw AppleStreamValidationError.invalidFrameRate(fps)
        }
        guard bitrateKbps > 0 else {
            throw AppleStreamValidationError.invalidBitrate(bitrateKbps)
        }
        guard remoteInputAesKey.count == 16 else {
            throw AppleStreamValidationError.invalidAesKeyLength(remoteInputAesKey.count)
        }
        guard remoteInputAesIv.count == 16 else {
            throw AppleStreamValidationError.invalidAesIvLength(remoteInputAesIv.count)
        }
    }
}

public enum AppleStreamValidationError: Error, Sendable, Equatable, CustomStringConvertible {
    case invalidAttemptId
    case emptyAddress
    case invalidDimensions(width: Int32, height: Int32)
    case invalidFrameRate(Int32)
    case invalidBitrate(Int32)
    case invalidAesKeyLength(Int)
    case invalidAesIvLength(Int)
    case sessionAlreadyActive(activeAttemptId: UInt64)

    public var description: String {
        switch self {
        case .invalidAttemptId:
            return "attemptId must be non-zero"
        case .emptyAddress:
            return "host address must not be empty"
        case let .invalidDimensions(width, height):
            return "invalid stream dimensions \(width)x\(height)"
        case let .invalidFrameRate(fps):
            return "invalid frame rate \(fps)"
        case let .invalidBitrate(bitrate):
            return "invalid bitrate \(bitrate) kbps"
        case let .invalidAesKeyLength(len):
            return "remoteInputAesKey must be 16 bytes (got \(len))"
        case let .invalidAesIvLength(len):
            return "remoteInputAesIv must be 16 bytes (got \(len))"
        case let .sessionAlreadyActive(activeAttemptId):
            return "a streaming session is already active (attempt \(activeAttemptId))"
        }
    }
}

/// Normalized failure categories reported back to the session layer (#146).
/// Explicitly distinguishes connection setup failure, missing video traffic,
/// local VideoToolbox decode failure, playback interruption, and user close.
public enum PlayerFailureCategory: Sendable, Equatable {
    case connectionFailed(stage: String, errorCode: Int32, isTransportError: Bool)
    case noVideoTraffic(errorCode: Int32)
    case noCompleteVideoFrame(errorCode: Int32)
    case firstFrameDecodeFailed(osStatus: Int32?)
    case localDecodeFailed(osStatus: Int32?)
    case streamInterrupted(errorCode: Int32, controlStreamLost: Bool)
    case remoteGracefulTermination

    /// Whether the failure is a local media/decoder issue that should NOT trigger
    /// a network route fallback in #146.
    public var isLocalDecodeFailure: Bool {
        switch self {
        case .firstFrameDecodeFailed, .localDecodeFailed:
            return true
        default:
            return false
        }
    }

    /// Whether the failure indicates network/transport or missing video packets.
    public var isNetworkOrVideoDeliveryFailure: Bool {
        switch self {
        case let .connectionFailed(_, _, isTransportError):
            return isTransportError
        case .noVideoTraffic, .noCompleteVideoFrame:
            return true
        case let .streamInterrupted(_, controlStreamLost):
            return controlStreamLost
        default:
            return false
        }
    }
}

public struct PlayerFailure: Sendable, Equatable {
    public let category: PlayerFailureCategory
    public let message: String

    public init(category: PlayerFailureCategory, message: String) {
        self.category = category
        self.message = message
    }
}

public enum PlayerStopReason: Sendable, Equatable {
    case userClosed
    case cancelledDuringStartup
    case failed(PlayerFailure)
    case remoteClosed
}

public enum PlayerLifecycleState: Sendable, Equatable {
    case idle
    case starting(attemptId: UInt64)
    case waitingFirstFrame(attemptId: UInt64)
    case playing(attemptId: UInt64)
    case stopping(attemptId: UInt64)
}

/// Every player event carries the #146 attempt identifier and a monotonic timestamp.
public enum PlayerEvent: Sendable, Equatable {
    case stageStarting(attemptId: UInt64, stage: Int32, stageName: String, isNetworkStage: Bool, timestampNs: UInt64)
    case connectionStarted(attemptId: UInt64, elapsedMs: Double, timestampNs: UInt64)
    /// `hardwareAccelerated` is `nil` when unavailable (e.g. iOS 16 or property query failure).
    case firstFrameDecoded(attemptId: UInt64, width: Int, height: Int, hardwareAccelerated: Bool?, elapsedMs: Double, timestampNs: UInt64)
    /// First decoded frame accepted into the display layer queue (does not guarantee on-screen presentation).
    case firstFrameEnqueued(attemptId: UInt64, width: Int, height: Int, elapsedMs: Double, timestampNs: UInt64)
    /// Business-layer "first frame" milestone: emitted only after a frame is confirmed presented on a mounted display layer.
    case firstFramePresented(attemptId: UInt64, width: Int, height: Int, elapsedMs: Double, timestampNs: UInt64)
    case videoSizeChanged(attemptId: UInt64, width: Int, height: Int, timestampNs: UInt64)
    case failed(attemptId: UInt64, failure: PlayerFailure, timestampNs: UInt64)
    case stopped(attemptId: UInt64, reason: PlayerStopReason, timeline: PlayerTimelineSnapshot, timestampNs: UInt64)
    case diagnosticLog(attemptId: UInt64, message: String, timestampNs: UInt64)

    public var attemptId: UInt64 {
        switch self {
        case let .stageStarting(id, _, _, _, _),
             let .connectionStarted(id, _, _),
             let .firstFrameDecoded(id, _, _, _, _, _),
             let .firstFrameEnqueued(id, _, _, _, _),
             let .firstFramePresented(id, _, _, _, _),
             let .videoSizeChanged(id, _, _, _),
             let .failed(id, _, _),
             let .stopped(id, _, _, _),
             let .diagnosticLog(id, _, _):
            return id
        }
    }
}

/// Owned, self-contained compressed video decode unit handed off from the C callback
/// before any asynchronous decoding begins.
public struct EncodedVideoUnit: Sendable {
    public let frameNumber: Int32
    public let isKeyFrame: Bool
    public let presentationTimeMs: UInt32
    public let receiveTimeMs: UInt64
    public let enqueueTimeMs: UInt64
    public let hostProcessingLatencyTenthsMs: UInt16
    public let hdrActive: Bool
    public let colorspace: UInt8
    public let annexBData: Data

    public init(
        frameNumber: Int32,
        isKeyFrame: Bool,
        presentationTimeMs: UInt32,
        receiveTimeMs: UInt64 = 0,
        enqueueTimeMs: UInt64 = 0,
        hostProcessingLatencyTenthsMs: UInt16 = 0,
        hdrActive: Bool = false,
        colorspace: UInt8 = 1,
        annexBData: Data
    ) {
        self.frameNumber = frameNumber
        self.isKeyFrame = isKeyFrame
        self.presentationTimeMs = presentationTimeMs
        self.receiveTimeMs = receiveTimeMs
        self.enqueueTimeMs = enqueueTimeMs
        self.hostProcessingLatencyTenthsMs = hostProcessingLatencyTenthsMs
        self.hdrActive = hdrActive
        self.colorspace = colorspace
        self.annexBData = annexBData
    }
}

public enum DecodeSubmissionResult: Int32, Sendable {
    case ok = 0
    case needIDR = -1
}
