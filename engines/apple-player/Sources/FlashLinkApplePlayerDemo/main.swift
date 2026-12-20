// SPDX-License-Identifier: GPL-3.0-only

import CoreMedia
import CoreVideo
import FlashLinkApplePlayer
import Foundation
import VideoToolbox

#if canImport(AppKit)
import CFlashLinkClientCore
#endif

private struct CLIOptions {
    var selfTest = false
    var stressTest = false
    var address: String?
    var appVersion = AppleStreamLaunchParameters.defaultSunshineAppVersion
    var gfeVersion: String? = "3.23.0.74"
    var rtspSessionURL: String?
    var rikeyHex: String?
    var rikeyId: UInt32 = 1
    var portOffset: Int32 = 0
    var width: Int32 = 1920
    var height: Int32 = 1080
    var fps: Int32 = 60
    var bitrateKbps: Int32 = 20_000
    var codec: AppleVideoCodec = .h264
    var attemptId: UInt64 = 1
    var timeoutSeconds: Double = 30
    var showWindow = false

    static func parse(_ args: [String]) -> CLIOptions {
        var opts = CLIOptions()
        var idx = 1
        while idx < args.count {
            let arg = args[idx]
            func nextValue() -> String {
                guard idx + 1 < args.count else {
                    fputs("Missing value for \(arg)\n", stderr)
                    exit(2)
                }
                idx += 1
                return args[idx]
            }

            switch arg {
            case "--self-test":
                opts.selfTest = true
            case "--stress-test":
                opts.stressTest = true
            case "--address":
                opts.address = nextValue()
            case "--app-version":
                opts.appVersion = nextValue()
            case "--gfe-version":
                opts.gfeVersion = nextValue()
            case "--rtsp-url":
                opts.rtspSessionURL = nextValue()
            case "--rikey":
                opts.rikeyHex = nextValue()
            case "--rikeyid":
                opts.rikeyId = UInt32(nextValue()) ?? 1
            case "--port-offset":
                opts.portOffset = Int32(nextValue()) ?? 0
            case "--width":
                opts.width = Int32(nextValue()) ?? 1920
            case "--height":
                opts.height = Int32(nextValue()) ?? 1080
            case "--fps":
                opts.fps = Int32(nextValue()) ?? 60
            case "--bitrate":
                opts.bitrateKbps = Int32(nextValue()) ?? 20_000
            case "--codec":
                let val = nextValue().lowercased()
                opts.codec = (val == "hevc" || val == "h265") ? .hevc : .h264
            case "--attempt-id":
                opts.attemptId = UInt64(nextValue()) ?? 1
            case "--timeout":
                guard let timeout = Double(nextValue()), timeout.isFinite, timeout > 0 else {
                    fputs("--timeout requires a positive number of seconds\n", stderr)
                    exit(2)
                }
                opts.timeoutSeconds = timeout
            case "--window":
                opts.showWindow = true
            case "-h", "--help":
                printUsage()
                exit(0)
            default:
                fputs("Unknown argument: \(arg)\n", stderr)
                printUsage()
                exit(2)
            }
            idx += 1
        }
        return opts
    }

    static func printUsage() {
        print("""
        FlashLinkApplePlayerDemo — Apple 共享播放器测试入口

        离线硬解与显示层入队自检（无窗口，不替代真机上屏验证）:
          swift run FlashLinkApplePlayerDemo --self-test

        Mac 可见窗口、缩放与静音 Opus 输出自检:
          swift run FlashLinkApplePlayerDemo --self-test --window

        10 轮中断、前后台与资源释放压测自检:
          swift run FlashLinkApplePlayerDemo --stress-test

        使用已授权会话参数连接主机:
          swift run FlashLinkApplePlayerDemo \\
            --address <host> \\
            --rikey <32-hex-chars|-> \\
            [--rikeyid <uint32>] \\
            [--rtsp-url <url>] \\
            [--app-version 7.1.431.-1] \\
            [--port-offset 0] \\
            [--width 1920 --height 1080 --fps 60 --bitrate 20000] \\
            [--codec h264|hevc] \\
            [--attempt-id 1] \\
            [--timeout 30] \\
            [--window]

        --rikey - 可从标准输入读取一行本次会话的密钥。Mac 联调与验收见 MACOS.md。
        """)
    }
}

private func formatHardwareFlag(_ hw: Bool?) -> String {
    switch hw {
    case .some(true): return "true"
    case .some(false): return "false"
    case .none: return "unknown"
    }
}

// MARK: - Offline H.264 synthetic bitstream self-test

private func makeSyntheticH264AnnexBFrames(width: Int, height: Int, frameCount: Int, startPtsMs: UInt32) -> [EncodedVideoUnit] {
    final class CaptureBox {
        var units: [EncodedVideoUnit] = []
        var frameNumber: Int32 = 1
        var nextPtsMs: UInt32 = 0
    }

    let box = CaptureBox()
    box.nextPtsMs = startPtsMs

    let callback: VTCompressionOutputCallback = { refCon, _, status, _, sampleBuffer in
        guard status == noErr, let refCon, let sampleBuffer else { return }
        let box = Unmanaged<CaptureBox>.fromOpaque(refCon).takeUnretainedValue()
        guard let annexB = sampleBufferToAnnexB(sampleBuffer) else { return }
        let unit = EncodedVideoUnit(
            frameNumber: box.frameNumber,
            isKeyFrame: annexB.isKeyFrame,
            presentationTimeMs: box.nextPtsMs,
            annexBData: annexB.data
        )
        box.frameNumber += 1
        box.nextPtsMs &+= 16
        box.units.append(unit)
    }

    var session: VTCompressionSession?
    let createStatus = VTCompressionSessionCreate(
        allocator: kCFAllocatorDefault,
        width: Int32(width),
        height: Int32(height),
        codecType: kCMVideoCodecType_H264,
        encoderSpecification: nil,
        imageBufferAttributes: nil,
        compressedDataAllocator: nil,
        outputCallback: callback,
        refcon: Unmanaged.passUnretained(box).toOpaque(),
        compressionSessionOut: &session
    )
    guard createStatus == noErr, let compressionSession = session else {
        return []
    }

    VTSessionSetProperty(compressionSession, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
    VTSessionSetProperty(compressionSession, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
    VTSessionSetProperty(compressionSession, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_Baseline_AutoLevel)
    VTCompressionSessionPrepareToEncodeFrames(compressionSession)

    for idx in 0..<frameCount {
        var pixelBuffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary,
            &pixelBuffer
        )
        guard status == kCVReturnSuccess, let pb = pixelBuffer else { continue }
        CVPixelBufferLockBaseAddress(pb, [])
        if let yPlane = CVPixelBufferGetBaseAddressOfPlane(pb, 0) {
            let bytesPerRow = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
            memset(yPlane, Int32(40 + (idx * 35) % 180), bytesPerRow * height)
        }
        if let uvPlane = CVPixelBufferGetBaseAddressOfPlane(pb, 1) {
            let bytesPerRow = CVPixelBufferGetBytesPerRowOfPlane(pb, 1)
            memset(uvPlane, 128, bytesPerRow * (height / 2))
        }
        CVPixelBufferUnlockBaseAddress(pb, [])

        let pts = CMTime(value: Int64(idx) * 16, timescale: 1000)
        var frameProps: [CFString: Any]? = nil
        if idx == 0 {
            frameProps = [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue!]
        }
        VTCompressionSessionEncodeFrame(
            compressionSession,
            imageBuffer: pb,
            presentationTimeStamp: pts,
            duration: .invalid,
            frameProperties: frameProps as CFDictionary?,
            sourceFrameRefcon: nil,
            infoFlagsOut: nil
        )
    }

    VTCompressionSessionCompleteFrames(compressionSession, untilPresentationTimeStamp: .invalid)
    VTCompressionSessionInvalidate(compressionSession)
    return box.units
}

private func sampleBufferToAnnexB(_ sampleBuffer: CMSampleBuffer) -> (data: Data, isKeyFrame: Bool)? {
    let startCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]
    var isKeyFrame = true
    if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
       let first = attachments.first,
       let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool {
        isKeyFrame = !notSync
    }

    var output = Data()
    if isKeyFrame, let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
        var count = 0
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            formatDesc,
            parameterSetIndex: 0,
            parameterSetPointerOut: nil,
            parameterSetSizeOut: nil,
            parameterSetCountOut: &count,
            nalUnitHeaderLengthOut: nil
        )
        for index in 0..<count {
            var ptr: UnsafePointer<UInt8>?
            var size = 0
            let status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                formatDesc,
                parameterSetIndex: index,
                parameterSetPointerOut: &ptr,
                parameterSetSizeOut: &size,
                parameterSetCountOut: nil,
                nalUnitHeaderLengthOut: nil
            )
            if status == noErr, let ptr, size > 0 {
                output.append(contentsOf: startCode)
                output.append(ptr, count: size)
            }
        }
    }

    guard let dataBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else { return nil }
    var totalLength = 0
    var dataPointer: UnsafeMutablePointer<Int8>?
    let status = CMBlockBufferGetDataPointer(
        dataBuffer,
        atOffset: 0,
        lengthAtOffsetOut: nil,
        totalLengthOut: &totalLength,
        dataPointerOut: &dataPointer
    )
    guard status == kCMBlockBufferNoErr, let dataPointer else { return nil }

    var offset = 0
    while offset + 4 <= totalLength {
        var naluLenBE: UInt32 = 0
        memcpy(&naluLenBE, dataPointer.advanced(by: offset), 4)
        let naluLen = Int(UInt32(bigEndian: naluLenBE))
        offset += 4
        guard naluLen > 0, offset + naluLen <= totalLength else { break }
        output.append(contentsOf: startCode)
        output.append(UnsafeRawPointer(dataPointer.advanced(by: offset)).assumingMemoryBound(to: UInt8.self), count: naluLen)
        offset += naluLen
    }

    return output.isEmpty ? nil : (output, isKeyFrame)
}

private final class SelfTestStreamingBackend: StreamingCoreBackend, @unchecked Sendable {
    private let units: [EncodedVideoUnit]
    private let audioPacket: Data?
    private let feedQueue = DispatchQueue(label: "com.flashlink.apple-player.demo-feed")
    private var stopFeed = DispatchSemaphore(value: 0)

    init(units: [EncodedVideoUnit], audioPacket: Data? = nil) {
        self.audioPacket = audioPacket
        self.units = units
    }

    func startConnection(
        token: UInt64,
        params: AppleStreamLaunchParameters,
        callbacks: StreamingCoreCallbacks
    ) -> Int32 {
        let setupRes = callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
        guard setupRes == 0 else { return -1 }
        callbacks.onVideoStart(token)
        if audioPacket != nil {
            guard callbacks.onAudioInit(token, 0, .stereo48k()) == 0 else { return -1 }
            callbacks.onAudioStart(token)
        }
        callbacks.onConnectionStarted(token)

        // The player serializes stopConnection after this start call returns.
        stopFeed = DispatchSemaphore(value: 0)
        feedQueue.async { [units, audioPacket, stopFeed] in
            guard let audioPacket, let idr = units.first else {
                for unit in units {
                    _ = callbacks.onSubmitDecodeUnit(token, unit)
                    if stopFeed.wait(timeout: .now() + .milliseconds(5)) == .success { return }
                }
                return
            }

            // Keep feeding the window until close or timeout, even across a slow resize or restore.
            var frameNumber = idr.frameNumber
            var pts = idr.presentationTimeMs
            while true {
                let unit = EncodedVideoUnit(frameNumber: frameNumber, isKeyFrame: true,
                                            presentationTimeMs: pts, annexBData: idr.annexBData)
                _ = callbacks.onSubmitDecodeUnit(token, unit)
                for _ in 0..<3 {
                    callbacks.onAudioDecodeAndPlay(token, audioPacket)
                    if stopFeed.wait(timeout: .now() + .milliseconds(5)) == .success { return }
                }
                frameNumber &+= 1
                pts &+= 15
            }
        }
        return 0
    }

    func interruptConnection() {}
    func stopConnection() {
        stopFeed.signal()
        feedQueue.sync {}
    }
    func detachCallbacks(token: UInt64) {}
    func requestIdrFrame() {}
    func stageName(for stage: Int32) -> String { "self-test(\(stage))" }
}

#if canImport(AppKit)
@MainActor
private func runWindowSelfTest(timeout: TimeInterval) -> Int32 {
    print("[mac-self-test] Local H.264 and muted stereo Opus, no network session.")
    guard let frame = makeSyntheticH264AnnexBFrames(width: 640, height: 360, frameCount: 1, startPtsMs: 0).first,
          frame.isKeyFrame else {
        fputs("[mac-self-test] H.264 encoding failed\n", stderr)
        return 1
    }
    var packet = [UInt8](repeating: 0, count: 1500)
    let count = packet.withUnsafeMutableBufferPointer {
        fl_opus_test_encode_stereo_sine(48_000, 240, 440, $0.baseAddress, Int32($0.count))
    }
    guard count > 0 else {
        fputs("[mac-self-test] Opus encoding failed\n", stderr)
        return 1
    }
    let backend = SelfTestStreamingBackend(units: [frame], audioPacket: Data(packet.prefix(Int(count))))
    let presenter = AVSampleBufferDisplayLayerPresenter()
    let player = AppleStreamPlayer(backend: backend, presenter: presenter)
    player.setAudioMuted(true)
    let params = AppleStreamLaunchParameters(
        attemptId: 1, address: "127.0.0.1", width: 640, height: 360,
        remoteInputAesKey: Data(repeating: 0, count: 16),
        remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 1)
    )
    return MacPlayerWindow(player: player, presenter: presenter, selfTest: true)
        .run(params: params, timeout: timeout)
}
#endif

private func runSelfTest() -> Int32 {
    print("[self-test] Generating real H.264 Annex B frames (640x360 -> 1280x720)...")
    let stream1 = makeSyntheticH264AnnexBFrames(width: 640, height: 360, frameCount: 3, startPtsMs: 0)
    let stream2 = makeSyntheticH264AnnexBFrames(width: 1280, height: 720, frameCount: 3, startPtsMs: 64)
    let allUnits = stream1 + stream2
    guard allUnits.count == 6 else {
        fputs("[self-test] FAIL: failed to encode synthetic H.264 frames\n", stderr)
        return 1
    }

    // Headless display layer (superlayer == nil): verifies decode, display-layer enqueue,
    // resolution switch, and confirms unmounted layers do NOT falsely report on-screen presentation.
    let presenter = AVSampleBufferDisplayLayerPresenter()
    let backend = SelfTestStreamingBackend(units: allUnits)
    let player = AppleStreamPlayer(
        backend: backend,
        decoder: VideoToolboxDecoder(),
        presenter: presenter,
        sessionGate: ProcessStreamingSessionGate()
    )

    final class SelfTestState: @unchecked Sendable {
        let lock = NSLock()
        var sawConnected = false
        var sawDecoded = false
        var sawEnqueued = false
        var sawFalselyPresented = false
        var sawResize720p = false
    }

    let resizedSemaphore = DispatchSemaphore(value: 0)
    let state = SelfTestState()

    player.setEventHandler { event in
        switch event {
        case let .connectionStarted(attempt, ms, _):
            state.lock.lock(); state.sawConnected = true; state.lock.unlock()
            print(String(format: "[self-test] attempt=#%llu 1. connectionStarted: %.2f ms", attempt, ms))
        case let .firstFrameDecoded(attempt, w, h, hw, ms, _):
            state.lock.lock(); state.sawDecoded = true; state.lock.unlock()
            print(String(format: "[self-test] attempt=#%llu 2. firstFrameDecoded: %dx%d hw=%@ %.2f ms", attempt, w, h, formatHardwareFlag(hw), ms))
        case let .firstFrameEnqueued(attempt, w, h, ms, _):
            state.lock.lock(); state.sawEnqueued = true; state.lock.unlock()
            print(String(format: "[self-test] attempt=#%llu 3. firstFrameEnqueued (headless layer): %dx%d %.2f ms", attempt, w, h, ms))
        case let .firstFramePresented(attempt, w, h, ms, _):
            state.lock.lock(); state.sawFalselyPresented = true; state.lock.unlock()
            fputs(String(format: "[self-test] UNEXPECTED firstFramePresented on unmounted layer: attempt=#%llu %dx%d %.2f ms\n", attempt, w, h, ms), stderr)
        case let .videoSizeChanged(attempt, w, h, _):
            print("[self-test] attempt=#\(attempt) videoSizeChanged: \(w)x\(h)")
            if w == 1280 && h == 720 {
                state.lock.lock(); state.sawResize720p = true; state.lock.unlock()
                resizedSemaphore.signal()
            }
        case let .failed(attempt, failure, _):
            fputs("[self-test] attempt=#\(attempt) FAILED: \(failure.category) — \(failure.message)\n", stderr)
            resizedSemaphore.signal()
        case let .stopped(attempt, reason, timeline, _):
            print("[self-test] attempt=#\(attempt) stopped(\(reason)) received=\(timeline.receivedVideoUnits) decoded=\(timeline.decodedFrames) enqueued=\(timeline.enqueuedFrames) presented=\(timeline.presentedFrames) dropped=\(timeline.droppedFrames)")
        default:
            break
        }
    }

    let params = AppleStreamLaunchParameters(
        attemptId: 1,
        address: "127.0.0.1",
        width: 640,
        height: 360,
        fps: 60,
        bitrateKbps: 5_000,
        codec: .h264,
        remoteInputAesKey: Data(repeating: 0x11, count: 16),
        remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 1)
    )

    do {
        try player.start(with: params)
    } catch {
        fputs("[self-test] FAIL: start threw \(error)\n", stderr)
        return 1
    }

    _ = resizedSemaphore.wait(timeout: .now() + 5)
    usleep(100_000)
    player.stopAndWait()

    state.lock.lock()
    let sawConnected = state.sawConnected
    let sawDecoded = state.sawDecoded
    let sawEnqueued = state.sawEnqueued
    let sawFalselyPresented = state.sawFalselyPresented
    let sawResize720p = state.sawResize720p
    state.lock.unlock()
    let ok = sawConnected && sawDecoded && sawEnqueued && !sawFalselyPresented && sawResize720p

    if ok {
        print("[self-test] PASS: H.264 VideoToolbox decode, headless layer enqueue, resolution switch, and clean teardown verified (on-screen presentation requires mounted window/device).")
        return 0
    } else {
        fputs("[self-test] FAIL: unexpected milestones (connected=\(sawConnected), decoded=\(sawDecoded), enqueued=\(sawEnqueued), falselyPresented=\(sawFalselyPresented), resize720p=\(sawResize720p))\n", stderr)
        return 1
    }
}

// MARK: - Live pre-authorized host verification

func logSessionEvent(_ event: PlayerEvent) {
    switch event {
    case let .stageStarting(attempt, stage, name, isNet, _):
        print("[attempt #\(attempt)] stage \(stage) (\(name), network=\(isNet))")
    case let .connectionStarted(attempt, ms, _):
        print(String(format: "[attempt #%llu] MILESTONE 1 connectionStarted: %.2f ms", attempt, ms))
    case let .firstFrameDecoded(attempt, w, h, hw, ms, _):
        print(String(format: "[attempt #%llu] MILESTONE 2 firstFrameDecoded: %dx%d hw=%@ %.2f ms", attempt, w, h, formatHardwareFlag(hw), ms))
    case let .firstFrameEnqueued(attempt, w, h, ms, _):
        print(String(format: "[attempt #%llu] MILESTONE 3 firstFrameEnqueued: %dx%d %.2f ms", attempt, w, h, ms))
    case let .firstFramePresented(attempt, w, h, ms, _):
        print(String(format: "[attempt #%llu] MILESTONE 4 firstFramePresented: %dx%d %.2f ms", attempt, w, h, ms))
    case let .videoSizeChanged(attempt, w, h, _):
        print("[attempt #\(attempt)] videoSizeChanged: \(w)x\(h)")
    case let .backgroundSuspended(attempt, _):
        print("[attempt #\(attempt)] backgroundSuspended")
    case let .foregroundResumed(attempt, requestedIDR, _):
        print("[attempt #\(attempt)] foregroundResumed (requestedIDR=\(requestedIDR))")
    case let .foregroundFirstFramePresented(attempt, w, h, _):
        print("[attempt #\(attempt)] foregroundFirstFramePresented: \(w)x\(h)")
    case let .failed(attempt, failure, _):
        fputs("[attempt #\(attempt)] FAILED [\(failure.category)]: \(failure.message)\n", stderr)
    case let .stopped(attempt, reason, timeline, _):
        print("[attempt #\(attempt)] stopped(\(reason)) receivedUnits=\(timeline.receivedVideoUnits) decoded=\(timeline.decodedFrames) enqueued=\(timeline.enqueuedFrames) presented=\(timeline.presentedFrames) dropped=\(timeline.droppedFrames)")
    case let .diagnosticLog(attempt, message, _):
        print("[attempt #\(attempt)] core: \(message)")
    }
}

@MainActor
private func runLiveSession(_ options: CLIOptions) -> Int32 {
    guard let address = options.address, !address.isEmpty else {
        fputs("Error: --address is required (or pass --self-test).\n", stderr)
        CLIOptions.printUsage()
        return 2
    }
    let keyInput = options.rikeyHex == "-" ? readLine() : options.rikeyHex
    guard let rikeyHex = keyInput,
          let aesKey = AppleStreamLaunchParameters.decodeHex16(rikeyHex) else {
        fputs("Error: --rikey must be a 32-character hex string (16-byte AES key).\n", stderr)
        return 2
    }

    let params = AppleStreamLaunchParameters(
        attemptId: options.attemptId,
        address: address,
        appVersion: options.appVersion,
        gfeVersion: options.gfeVersion,
        rtspSessionURL: options.rtspSessionURL,
        portOffset: options.portOffset,
        width: options.width,
        height: options.height,
        fps: options.fps,
        bitrateKbps: options.bitrateKbps,
        codec: options.codec,
        remoteInputAesKey: aesKey,
        remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: options.rikeyId)
    )

    let presenter = AVSampleBufferDisplayLayerPresenter()
    let player = AppleStreamPlayer(presenter: presenter)

    #if canImport(AppKit)
    if options.showWindow {
        return MacPlayerWindow(player: player, presenter: presenter, selfTest: false)
            .run(params: params, timeout: options.timeoutSeconds)
    }
    #endif

    let stopSignal = DispatchSemaphore(value: 0)
    player.setEventHandler { event in
        logSessionEvent(event)
        if case .stopped = event { stopSignal.signal() }
    }

    do {
        try player.start(with: params)
    } catch {
        fputs("Failed to start player: \(error)\n", stderr)
        return 1
    }

    let result = stopSignal.wait(timeout: .now() + options.timeoutSeconds)
    if result == .timedOut {
        print("[demo] Timeout reached (\(options.timeoutSeconds)s); stopping cleanly...")
        player.stopAndWait()
    }
    return 0
}

private func runStressTest() -> Int32 {
    print("[stress-test] Running 10-round connect/interrupt/background/teardown cycle...")
    let frames = makeSyntheticH264AnnexBFrames(width: 640, height: 360, frameCount: 3, startPtsMs: 0)
    guard frames.count == 3 else {
        fputs("[stress-test] FAIL: failed to encode synthetic H.264 frames\n", stderr)
        return 1
    }

    let backend = SelfTestStreamingBackend(units: frames)
    let player = AppleStreamPlayer(
        backend: backend,
        decoder: VideoToolboxDecoder(),
        presenter: AVSampleBufferDisplayLayerPresenter(),
        audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
        sessionGate: ProcessStreamingSessionGate()
    )

    for round in 1...10 {
        let params = AppleStreamLaunchParameters(
            attemptId: UInt64(round),
            address: "127.0.0.1",
            width: 640,
            height: 360,
            fps: 60,
            bitrateKbps: 5_000,
            codec: .h264,
            remoteInputAesKey: Data(repeating: UInt8(round), count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: UInt32(round))
        )
        do {
            try player.start(with: params)
        } catch {
            fputs("[stress-test] FAIL round \(round): start threw \(error)\n", stderr)
            return 1
        }
        usleep(40_000)
        if round % 2 == 0 {
            player.handleDidEnterBackground()
            player.handleWillEnterForeground()
        }
        player.stopAndWait()

        let diag = player.resourceDiagnostics
        guard diag.isCleanlyReleased else {
            fputs("[stress-test] FAIL round \(round): resources not cleanly released: \(diag)\n", stderr)
            return 1
        }
        print("[stress-test] round \(round)/10 PASS (completed=\(diag.completedSessionsCount), clean=true)")
    }

    print("[stress-test] PASS: 10 rounds completed with zero leaked decoder/audio/input/gate resources.")
    return 0
}

// main.swift starts on the main thread in both Swift 5 and Swift 6 language modes.
MainActor.assumeIsolated {
    let options = CLIOptions.parse(CommandLine.arguments)
    if options.selfTest {
        #if canImport(AppKit)
        if options.showWindow {
            exit(runWindowSelfTest(timeout: options.timeoutSeconds))
        }
        #endif
        exit(runSelfTest())
    } else if options.stressTest {
        exit(runStressTest())
    } else {
        exit(runLiveSession(options))
    }
}
