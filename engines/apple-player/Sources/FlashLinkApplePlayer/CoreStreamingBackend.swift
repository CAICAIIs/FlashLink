// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Foundation

/// Callbacks delivered from the streaming core (real `engines/client-core` or a mock in tests).
public struct StreamingCoreCallbacks: Sendable {
    public var onStageStarting: @Sendable (_ token: UInt64, _ stage: Int32, _ stageName: String) -> Void
    public var onStageComplete: @Sendable (_ token: UInt64, _ stage: Int32) -> Void
    public var onStageFailed: @Sendable (_ token: UInt64, _ stage: Int32, _ stageName: String, _ errorCode: Int32) -> Void
    public var onConnectionStarted: @Sendable (_ token: UInt64) -> Void
    public var onConnectionTerminated: @Sendable (_ token: UInt64, _ errorCode: Int32, _ controlStreamLost: Bool) -> Void
    public var onLogMessage: @Sendable (_ token: UInt64, _ message: String) -> Void

    public var onVideoSetup: @Sendable (_ token: UInt64, _ videoFormat: Int32, _ width: Int32, _ height: Int32, _ redrawRate: Int32) -> Int32
    public var onVideoStart: @Sendable (_ token: UInt64) -> Void
    public var onVideoStop: @Sendable (_ token: UInt64) -> Void
    public var onVideoCleanup: @Sendable (_ token: UInt64) -> Void
    public var onSubmitDecodeUnit: @Sendable (_ token: UInt64, _ unit: EncodedVideoUnit) -> DecodeSubmissionResult

    public var onAudioInit: @Sendable (_ token: UInt64, _ audioConfiguration: Int32, _ opusConfig: OpusAudioConfig) -> Int32
    public var onAudioStart: @Sendable (_ token: UInt64) -> Void
    public var onAudioStop: @Sendable (_ token: UInt64) -> Void
    public var onAudioCleanup: @Sendable (_ token: UInt64) -> Void
    public var onAudioDecodeAndPlay: @Sendable (_ token: UInt64, _ packet: Data?) -> Void

    public init(
        onStageStarting: @escaping @Sendable (UInt64, Int32, String) -> Void,
        onStageComplete: @escaping @Sendable (UInt64, Int32) -> Void,
        onStageFailed: @escaping @Sendable (UInt64, Int32, String, Int32) -> Void,
        onConnectionStarted: @escaping @Sendable (UInt64) -> Void,
        onConnectionTerminated: @escaping @Sendable (UInt64, Int32, Bool) -> Void,
        onLogMessage: @escaping @Sendable (UInt64, String) -> Void,
        onVideoSetup: @escaping @Sendable (UInt64, Int32, Int32, Int32, Int32) -> Int32,
        onVideoStart: @escaping @Sendable (UInt64) -> Void,
        onVideoStop: @escaping @Sendable (UInt64) -> Void,
        onVideoCleanup: @escaping @Sendable (UInt64) -> Void,
        onSubmitDecodeUnit: @escaping @Sendable (UInt64, EncodedVideoUnit) -> DecodeSubmissionResult,
        onAudioInit: @escaping @Sendable (UInt64, Int32, OpusAudioConfig) -> Int32 = { _, _, _ in 0 },
        onAudioStart: @escaping @Sendable (UInt64) -> Void = { _ in },
        onAudioStop: @escaping @Sendable (UInt64) -> Void = { _ in },
        onAudioCleanup: @escaping @Sendable (UInt64) -> Void = { _ in },
        onAudioDecodeAndPlay: @escaping @Sendable (UInt64, Data?) -> Void = { _, _ in }
    ) {
        self.onStageStarting = onStageStarting
        self.onStageComplete = onStageComplete
        self.onStageFailed = onStageFailed
        self.onConnectionStarted = onConnectionStarted
        self.onConnectionTerminated = onConnectionTerminated
        self.onLogMessage = onLogMessage
        self.onVideoSetup = onVideoSetup
        self.onVideoStart = onVideoStart
        self.onVideoStop = onVideoStop
        self.onVideoCleanup = onVideoCleanup
        self.onSubmitDecodeUnit = onSubmitDecodeUnit
        self.onAudioInit = onAudioInit
        self.onAudioStart = onAudioStart
        self.onAudioStop = onAudioStop
        self.onAudioCleanup = onAudioCleanup
        self.onAudioDecodeAndPlay = onAudioDecodeAndPlay
    }
}

/// Abstraction over engines/client-core so lifecycle and failure paths can be exhaustively tested.
public protocol StreamingCoreBackend: Sendable {
    func startConnection(
        token: UInt64,
        params: AppleStreamLaunchParameters,
        callbacks: StreamingCoreCallbacks
    ) -> Int32

    func interruptConnection()
    func stopConnection()
    func detachCallbacks(token: UInt64)
    func requestIdrFrame()
    func stageName(for stage: Int32) -> String
    var callbackBridgeStatus: CoreCallbackBridgeStatus { get }
}

public extension StreamingCoreBackend {
    var callbackBridgeStatus: CoreCallbackBridgeStatus { .unobserved }
}

/// Production backend backed directly by `engines/client-core` through `CFlashLinkClientCore`.
///
/// CallbackBox lifetime is reference-counted across the C bridge boundary:
/// - Registration passes a +1 retained `CallbackBox` pointer to the C bridge slot.
/// - Every C callback retains its own +1 reference under the bridge mutex inside `snapshot_bridge`
///   and releases it after returning, so concurrent `detachCallbacks` can disable new dispatches
///   without invalidating in-flight callbacks or deadlocking when called from a callback thread.
public final class ClientCoreStreamingBackend: StreamingCoreBackend, @unchecked Sendable {
    private final class CallbackBox: @unchecked Sendable {
        let callbacks: StreamingCoreCallbacks
        init(_ callbacks: StreamingCoreCallbacks) {
            self.callbacks = callbacks
        }
    }

    private let trackingLock = NSLock()
    private var trackedTokens: Set<UInt64> = []
    private var registeringTokens: Set<UInt64> = []

    public init() {}

    private func beginRegistration(_ token: UInt64) {
        trackingLock.lock()
        defer { trackingLock.unlock() }
        // Also prune on reuse: callers need not read diagnostics between sessions.
        _ = snapshotLocked()
        trackedTokens.insert(token)
        registeringTokens.insert(token)
    }

    private func finishRegistration(_ token: UInt64) {
        trackingLock.lock()
        registeringTokens.remove(token)
        trackingLock.unlock()
    }

    public var callbackBridgeStatus: CoreCallbackBridgeStatus {
        trackingLock.lock()
        defer { trackingLock.unlock() }
        return snapshotLocked()
    }

    private func snapshotLocked() -> CoreCallbackBridgeStatus {
        var anyActive = false
        var totalInFlight = 0
        for token in trackedTokens {
            let active = fl_core_is_callback_slot_active_for_token(token)
            let inFlight = Int(fl_core_in_flight_callback_count_for_token(token))
            if active { anyActive = true }
            totalInFlight += inFlight
            // A read between Swift registration and installation of the C slot must
            // not forget this token. The C call may block, so never hold the lock over it.
            if !active && inFlight == 0 && !registeringTokens.contains(token) {
                trackedTokens.remove(token)
            }
        }
        if !anyActive && totalInFlight == 0 && !registeringTokens.isEmpty {
            return .unobserved
        }
        return .observed(hasActiveCallbackSlot: anyActive, inFlightCallbackCount: totalInFlight)
    }

    internal func registerCallbacksForTesting(
        token: UInt64, callbacks: StreamingCoreCallbacks, beforeInstall: () -> Void = {}
    ) {
        beginRegistration(token)
        defer { finishRegistration(token) }
        beforeInstall()

        var cCallbacks = makeCCallbacks(callbacks)
        fl_core_test_register_callbacks(token, &cCallbacks)
    }

    public func startConnection(
        token: UInt64,
        params: AppleStreamLaunchParameters,
        callbacks: StreamingCoreCallbacks
    ) -> Int32 {
        beginRegistration(token)
        defer { finishRegistration(token) }

        var cCallbacks = makeCCallbacks(callbacks)

        return params.address.withCString { addrPtr in
            params.appVersion.withCString { appVerPtr in
                withOptionalCString(params.gfeVersion) { gfePtr in
                    withOptionalCString(params.rtspSessionURL) { rtspPtr in
                        var cParams = FLCoreStreamParams()
                        cParams.address = addrPtr
                        cParams.server_info_app_version = appVerPtr
                        cParams.server_info_gfe_version = gfePtr
                        cParams.rtsp_session_url = rtspPtr
                        cParams.server_codec_mode_support = params.serverCodecModeSupport
                        cParams.width = params.width
                        cParams.height = params.height
                        cParams.fps = params.fps
                        cParams.bitrate_kbps = params.bitrateKbps
                        cParams.packet_size = params.packetSize
                        cParams.streaming_remotely = params.streamingMode.rawValue
                        cParams.supported_video_formats = params.codec.limelightFormatMask
                        cParams.client_refresh_rate_x100 = params.clientRefreshRateX100
                        cParams.color_space = params.colorSpace
                        cParams.color_range = params.colorRange
                        cParams.encryption_flags = params.encryptionFlags
                        cParams.port_offset = params.portOffset

                        _ = withUnsafeMutableBytes(of: &cParams.remote_input_aes_key) { dst in
                            params.remoteInputAesKey.copyBytes(to: dst)
                        }
                        _ = withUnsafeMutableBytes(of: &cParams.remote_input_aes_iv) { dst in
                            params.remoteInputAesIv.copyBytes(to: dst)
                        }

                        return fl_core_start_connection(token, &cParams, &cCallbacks)
                    }
                }
            }
        }
    }

    private func makeCCallbacks(_ callbacks: StreamingCoreCallbacks) -> FLCoreCallbacks {
        let box = CallbackBox(callbacks)
        // Ownership of this +1 reference transfers to the C bridge slot and is released on detach
        // or slot replacement, while each in-flight callback retains/releases its own reference.
        let retainedContext = Unmanaged.passRetained(box).toOpaque()

        var cCallbacks = FLCoreCallbacks()
        cCallbacks.context = retainedContext
        cCallbacks.retain_context = { ctx in
            guard let ctx else { return }
            _ = Unmanaged<CallbackBox>.fromOpaque(ctx).retain()
        }
        cCallbacks.release_context = { ctx in
            guard let ctx else { return }
            Unmanaged<CallbackBox>.fromOpaque(ctx).release()
        }
        cCallbacks.stage_starting = { ctx, tok, stage in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            let name = String(cString: fl_core_get_stage_name(stage))
            box.callbacks.onStageStarting(tok, stage, name)
        }
        cCallbacks.stage_complete = { ctx, tok, stage in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onStageComplete(tok, stage)
        }
        cCallbacks.stage_failed = { ctx, tok, stage, err in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            let name = String(cString: fl_core_get_stage_name(stage))
            box.callbacks.onStageFailed(tok, stage, name, err)
        }
        cCallbacks.connection_started = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onConnectionStarted(tok)
        }
        cCallbacks.connection_terminated = { ctx, tok, err, controlLost in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onConnectionTerminated(tok, err, controlLost)
        }
        cCallbacks.log_message = { ctx, tok, msgPtr in
            guard let ctx, let msgPtr else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onLogMessage(tok, String(cString: msgPtr))
        }
        cCallbacks.video_setup = { ctx, tok, format, width, height, redrawRate in
            guard let ctx else { return -1 }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            return box.callbacks.onVideoSetup(tok, format, width, height, redrawRate)
        }
        cCallbacks.video_start = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onVideoStart(tok)
        }
        cCallbacks.video_stop = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onVideoStop(tok)
        }
        cCallbacks.video_cleanup = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onVideoCleanup(tok)
        }
        cCallbacks.video_submit_decode_unit = { ctx, tok, unitPtr in
            guard let ctx, let unitPtr else { return FL_DR_OK }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            let raw = unitPtr.pointee
            // Explicit ownership transfer: copy Annex B bytes into an owned Data buffer
            // before returning control to engines/client-core or scheduling async decode.
            let ownedData: Data
            if let dataPtr = raw.data, raw.length > 0 {
                ownedData = Data(bytes: dataPtr, count: raw.length)
            } else {
                ownedData = Data()
            }
            let unit = EncodedVideoUnit(
                frameNumber: raw.frame_number,
                isKeyFrame: raw.frame_type == FL_FRAME_TYPE_IDR,
                presentationTimeMs: raw.presentation_time_ms,
                receiveTimeMs: raw.receive_time_ms,
                enqueueTimeMs: raw.enqueue_time_ms,
                hostProcessingLatencyTenthsMs: raw.host_processing_latency_tenths_ms,
                hdrActive: raw.hdr_active,
                colorspace: raw.colorspace,
                annexBData: ownedData
            )
            return box.callbacks.onSubmitDecodeUnit(tok, unit).rawValue
        }
        cCallbacks.audio_init = { ctx, tok, audioCfg, opusCfgPtr in
            guard let ctx, let opusCfgPtr else { return -1 }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            let config = OpusAudioConfig(cConfig: opusCfgPtr.pointee)
            return box.callbacks.onAudioInit(tok, audioCfg, config)
        }
        cCallbacks.audio_start = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onAudioStart(tok)
        }
        cCallbacks.audio_stop = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onAudioStop(tok)
        }
        cCallbacks.audio_cleanup = { ctx, tok in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            box.callbacks.onAudioCleanup(tok)
        }
        cCallbacks.audio_decode_and_play = { ctx, tok, dataPtr, length in
            guard let ctx else { return }
            let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
            let packet: Data?
            if let dataPtr, length > 0 {
                packet = Data(bytes: dataPtr, count: Int(length))
            } else {
                packet = nil
            }
            box.callbacks.onAudioDecodeAndPlay(tok, packet)
        }
        return cCallbacks
    }

    public func interruptConnection() {
        fl_core_interrupt_connection()
    }

    public func stopConnection() {
        fl_core_stop_connection()
    }

    public func detachCallbacks(token: UInt64) {
        fl_core_detach_callbacks(token)
    }

    public func requestIdrFrame() {
        fl_core_request_idr_frame()
    }

    public func stageName(for stage: Int32) -> String {
        String(cString: fl_core_get_stage_name(stage))
    }

    private func withOptionalCString<R>(_ string: String?, _ body: (UnsafePointer<CChar>?) -> R) -> R {
        if let string {
            return string.withCString { body($0) }
        }
        return body(nil)
    }
}
