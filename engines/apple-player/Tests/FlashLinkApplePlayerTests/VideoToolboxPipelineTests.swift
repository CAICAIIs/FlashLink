// SPDX-License-Identifier: GPL-3.0-only

import CoreGraphics
import CoreMedia
import CoreVideo
import AVFoundation
@testable import FlashLinkApplePlayer
import Foundation
import QuartzCore
import VideoToolbox
import XCTest

private final class TestLockedBox<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value

    init(_ initial: Value) {
        self.value = initial
    }

    @discardableResult
    func withLock<R>(_ body: (inout Value) -> R) -> R {
        lock.lock()
        defer { lock.unlock() }
        return body(&value)
    }
}

final class VideoToolboxPipelineTests: XCTestCase {
    // Headless CI has no WindowServer-backed view. Simulate only the output readiness
    // signal; enqueue, Core Animation completion and generation checks remain real.
    private func simulatedVisiblePresenter() -> AVSampleBufferDisplayLayerPresenter {
        AVSampleBufferDisplayLayerPresenter(displayLayer: AVSampleBufferDisplayLayer(), canPresent: { _ in true })
    }

    func testDetachedLayerTreeDoesNotReportPresentation() throws {
        let presenter = AVSampleBufferDisplayLayerPresenter()
        let root = CALayer()
        root.bounds = CGRect(x: 0, y: 0, width: 320, height: 180)
        presenter.displayLayer.frame = root.bounds
        root.addSublayer(presenter.displayLayer)
        presenter.beginSession(token: 1)
        let frame = try makeTestDecodedFrame(sessionToken: 1, generation: 1)
        let presented = expectation(description: "detached layer must not report a visible frame")
        presented.isInverted = true
        XCTAssertTrue(presenter.enqueue(frame, onEnqueued: { _, _ in },
                                       onPresented: { _, _ in presented.fulfill() }))
        withExtendedLifetime(root) { wait(for: [presented], timeout: 0.15) }
    }

    func testDecodesRealH264StreamPresentsOnMountedLayerAndHandlesResolutionChange() throws {
        let frames360p = encodeRealH264AnnexB(width: 640, height: 360, count: 3, basePtsMs: 0)
        let frames720p = encodeRealH264AnnexB(width: 1280, height: 720, count: 3, basePtsMs: 64)
        XCTAssertEqual(frames360p.count, 3)
        XCTAssertEqual(frames720p.count, 3)

        let decoder = VideoToolboxDecoder()
        let presenter = simulatedVisiblePresenter()

        // Mount displayLayer onto a host layer with non-zero bounds to simulate an attached view.
        let hostLayer = CALayer()
        hostLayer.bounds = CGRect(x: 0, y: 0, width: 640, height: 360)
        presenter.displayLayer.frame = hostLayer.bounds
        hostLayer.addSublayer(presenter.displayLayer)

        let sessionToken: UInt64 = 1
        presenter.beginSession(token: sessionToken)

        struct PipelineState {
            var decodedSizes: [(Int, Int, UInt64)] = []
            var enqueuedSizes: [(Int, Int)] = []
            var presentedSizes: [(Int, Int)] = []
            var formatChanges: [(UInt64, Int, Int)] = []
            var failures: [(Bool, OSStatus, String)] = []
            var fulfilled360 = false
            var fulfilled720 = false
        }

        let state = TestLockedBox(PipelineState())
        let gotFirst360 = expectation(description: "first 360p frame presented")
        let gotFirst720 = expectation(description: "first 720p frame presented")

        let configured = decoder.configure(
            sessionToken: sessionToken,
            codec: .h264,
            initialWidth: 640,
            initialHeight: 360,
            callbacks: VideoDecoderCallbacks(
                onFrameDecoded: { frame in
                    state.withLock { $0.decodedSizes.append((frame.width, frame.height, frame.formatGeneration)) }

                    _ = presenter.enqueue(
                        frame,
                        onEnqueued: { width, height in
                            state.withLock { $0.enqueuedSizes.append((width, height)) }
                        },
                        onPresented: { width, height in
                            let (hit360, hit720): (Bool, Bool) = state.withLock { s in
                                s.presentedSizes.append((width, height))
                                let first360 = !s.fulfilled360 && width == 640 && height == 360
                                if first360 { s.fulfilled360 = true }
                                let first720 = !s.fulfilled720 && width == 1280 && height == 720
                                if first720 { s.fulfilled720 = true }
                                return (first360, first720)
                            }
                            if hit360 { gotFirst360.fulfill() }
                            if hit720 { gotFirst720.fulfill() }
                        }
                    )
                },
                onFormatChanged: { tok, generation, width, height in
                    presenter.resetForFormatChange(sessionToken: tok, generation: generation)
                    state.withLock { $0.formatChanges.append((generation, width, height)) }
                },
                onDecodeFailure: { isFirst, status, message in
                    state.withLock { $0.failures.append((isFirst, status, message)) }
                },
                onFrameDropped: {}
            )
        )
        XCTAssertTrue(configured)

        // Submitting a P-frame before any SPS/PPS must request an IDR without triggering local decode failure.
        let earlyPFrame = frames360p[1]
        XCTAssertEqual(decoder.submit(earlyPFrame), .needIDR)

        for unit in frames360p {
            XCTAssertEqual(decoder.submit(unit), .ok)
        }
        wait(for: [gotFirst360], timeout: 5.0)

        for unit in frames720p {
            XCTAssertEqual(decoder.submit(unit), .ok)
        }
        wait(for: [gotFirst720], timeout: 5.0)

        decoder.shutdown()
        presenter.flushAndClear(sessionToken: sessionToken)

        let snapshot = state.withLock { $0 }
        XCTAssertTrue(snapshot.failures.isEmpty, "unexpected decode failures: \(snapshot.failures)")
        XCTAssertGreaterThanOrEqual(snapshot.formatChanges.count, 2)
        XCTAssertEqual(snapshot.formatChanges.first?.1, 640)
        XCTAssertEqual(snapshot.formatChanges.first?.2, 360)
        XCTAssertEqual(snapshot.formatChanges.last?.1, 1280)
        XCTAssertEqual(snapshot.formatChanges.last?.2, 720)
        XCTAssertTrue(snapshot.enqueuedSizes.contains(where: { $0.0 == 640 && $0.1 == 360 }))
        XCTAssertTrue(snapshot.presentedSizes.contains(where: { $0.0 == 640 && $0.1 == 360 }))
        XCTAssertTrue(snapshot.presentedSizes.contains(where: { $0.0 == 1280 && $0.1 == 720 }))
        XCTAssertGreaterThan(snapshot.formatChanges.last?.0 ?? 0, snapshot.formatChanges.first?.0 ?? 0)
    }

    /// Regression test for P0-3: repeated early connection failures (before video setup) must NOT
    /// drift the presenter's format generation ahead of the decoder and cause a black screen on retry.
    func testRepeatedEarlyFailuresBeforeVideoSetupDoNotCauseBlackScreenOnThirdAttempt() throws {
        let frames = encodeRealH264AnnexB(width: 640, height: 360, count: 6, basePtsMs: 0)
        XCTAssertEqual(frames.count, 6)

        final class SequenceBackend: StreamingCoreBackend, @unchecked Sendable {
            let lock = NSLock()
            var callCount = 0
            let frames: [EncodedVideoUnit]
            init(frames: [EncodedVideoUnit]) { self.frames = frames }

            func startConnection(
                token: UInt64,
                params: AppleStreamLaunchParameters,
                callbacks: StreamingCoreCallbacks
            ) -> Int32 {
                lock.lock()
                callCount += 1
                let current = callCount
                lock.unlock()

                if current <= 2 {
                    // Fail BEFORE video setup (e.g. RTSP handshake failed).
                    callbacks.onStageFailed(token, 4, "RTSP handshake", 61)
                    return -1
                }

                let setupRes = callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
                guard setupRes == 0 else { return -1 }
                callbacks.onVideoStart(token)
                callbacks.onConnectionStarted(token)

                DispatchQueue.global(qos: .userInitiated).async { [frames] in
                    for unit in frames {
                        _ = callbacks.onSubmitDecodeUnit(token, unit)
                        usleep(5_000)
                    }
                }
                return 0
            }

            func interruptConnection() {}
            func stopConnection() {}
            func detachCallbacks(token: UInt64) {}
            func requestIdrFrame() {}
            func stageName(for stage: Int32) -> String { "stage_\(stage)" }
        }

        let presenter = simulatedVisiblePresenter()
        let hostLayer = CALayer()
        hostLayer.bounds = CGRect(x: 0, y: 0, width: 640, height: 360)
        presenter.displayLayer.frame = hostLayer.bounds
        hostLayer.addSublayer(presenter.displayLayer)

        let backend = SequenceBackend(frames: frames)
        let player = AppleStreamPlayer(
            backend: backend,
            decoder: VideoToolboxDecoder(),
            presenter: presenter,
            sessionGate: ProcessStreamingSessionGate()
        )

        func makeParams(_ id: UInt64) -> AppleStreamLaunchParameters {
            AppleStreamLaunchParameters(
                attemptId: id,
                address: "127.0.0.1",
                width: 640,
                height: 360,
                fps: 60,
                bitrateKbps: 5_000,
                codec: .h264,
                remoteInputAesKey: Data(repeating: 0x33, count: 16),
                remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: UInt32(id))
            )
        }

        // Attempts 1 and 2 fail before video setup.
        try player.start(with: makeParams(1))
        player.waitUntilStopped()
        try player.start(with: makeParams(2))
        player.waitUntilStopped()

        // Attempt 3 succeeds and streams 6 fixed-resolution H.264 frames.
        let presentedExp = expectation(description: "attempt 3 first frame presented")
        let fulfilled = TestLockedBox(false)
        player.setEventHandler { event in
            if case .firstFramePresented = event {
                let shouldFulfill = fulfilled.withLock { done -> Bool in
                    guard !done else { return false }
                    done = true
                    return true
                }
                if shouldFulfill { presentedExp.fulfill() }
            }
        }

        try player.start(with: makeParams(3))
        wait(for: [presentedExp], timeout: 5.0)

        // Allow all 6 async VT frames to finish decoding and enqueuing.
        let deadline = Date().addingTimeInterval(2.0)
        while Date() < deadline {
            if let snap = player.currentTimeline, snap.decodedFrames >= 6 && snap.enqueuedFrames >= 6 {
                break
            }
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }

        let snap = try XCTUnwrap(player.currentTimeline)
        XCTAssertEqual(snap.decodedFrames, 6)
        XCTAssertEqual(snap.enqueuedFrames, 6)
        XCTAssertEqual(snap.droppedFrames, 0)
        XCTAssertGreaterThanOrEqual(snap.presentedFrames, 1)
        XCTAssertEqual(player.lifecycleState, .playing(attemptId: 3))

        player.stopAndWait()
    }

    /// Regression test for P1-1: an unmounted display layer (superlayer == nil) may report
    /// `onEnqueued`, but MUST NOT report `onPresented`.
    func testUnmountedDisplayLayerDoesNotReportPresentation() throws {
        let presenter = AVSampleBufferDisplayLayerPresenter()
        // Intentionally do NOT attach presenter.displayLayer to any superlayer.
        XCTAssertNil(presenter.displayLayer.superlayer)
        presenter.beginSession(token: 1)

        let frame = try makeTestDecodedFrame(sessionToken: 1, generation: 1)
        let enqueued = TestLockedBox(false)
        let presented = TestLockedBox(false)

        let accepted = presenter.enqueue(
            frame,
            onEnqueued: { _, _ in enqueued.withLock { $0 = true } },
            onPresented: { _, _ in presented.withLock { $0 = true } }
        )
        XCTAssertTrue(accepted)
        XCTAssertTrue(enqueued.withLock { $0 })

        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        XCTAssertFalse(presented.withLock { $0 }, "Unmounted display layer must not report on-screen presentation")
    }

    /// Regression test for P1-1: flushing immediately after enqueue on a mounted layer must
    /// cancel pending presentation confirmation so it never falsely reports playback.
    func testFlushImmediatelyAfterEnqueueSuppressesPresentationCallback() throws {
        let presenter = simulatedVisiblePresenter()
        let hostLayer = CALayer()
        hostLayer.bounds = CGRect(x: 0, y: 0, width: 320, height: 180)
        presenter.displayLayer.frame = hostLayer.bounds
        hostLayer.addSublayer(presenter.displayLayer)
        presenter.beginSession(token: 1)

        let frame = try makeTestDecodedFrame(sessionToken: 1, generation: 1)
        let enqueued = TestLockedBox(false)
        let presented = TestLockedBox(false)

        let accepted = presenter.enqueue(
            frame,
            onEnqueued: { _, _ in enqueued.withLock { $0 = true } },
            onPresented: { _, _ in presented.withLock { $0 = true } }
        )
        presenter.flushAndClear(sessionToken: 1)

        XCTAssertTrue(accepted)
        XCTAssertTrue(enqueued.withLock { $0 })

        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        XCTAssertFalse(presented.withLock { $0 }, "Frame flushed immediately after enqueue must not report presentation")
    }

    func testStaleGenerationAndStaleSessionFramesAreRejectedByPresenter() throws {
        let presenter = AVSampleBufferDisplayLayerPresenter()
        presenter.beginSession(token: 2)
        presenter.resetForFormatChange(sessionToken: 2, generation: 5)

        // Older format generation in the same session -> rejected.
        let staleGenFrame = try makeTestDecodedFrame(sessionToken: 2, generation: 4)
        let presented = TestLockedBox(false)
        XCTAssertFalse(presenter.enqueue(
            staleGenFrame,
            onEnqueued: { _, _ in presented.withLock { $0 = true } },
            onPresented: { _, _ in presented.withLock { $0 = true } }
        ))
        XCTAssertFalse(presented.withLock { $0 })

        // Frame from an older session token even with higher generation -> rejected.
        let staleSessionFrame = try makeTestDecodedFrame(sessionToken: 1, generation: 99)
        XCTAssertFalse(presenter.enqueue(
            staleSessionFrame,
            onEnqueued: { _, _ in presented.withLock { $0 = true } },
            onPresented: { _, _ in presented.withLock { $0 = true } }
        ))
        XCTAssertFalse(presented.withLock { $0 })
    }

    func testCorruptParameterSetsReportFirstFrameLocalDecodeFailure() {
        let decoder = VideoToolboxDecoder()
        let failedExpectation = expectation(description: "first frame local decode failure")
        let resultBox = TestLockedBox<(recordedIsFirst: Bool, fulfilled: Bool)>((false, false))

        XCTAssertTrue(decoder.configure(
            sessionToken: 1,
            codec: .h264,
            initialWidth: 640,
            initialHeight: 360,
            callbacks: VideoDecoderCallbacks(
                onFrameDecoded: { _ in },
                onFormatChanged: { _, _, _, _ in },
                onDecodeFailure: { isFirst, _, _ in
                    let shouldFulfill = resultBox.withLock { state -> Bool in
                        guard !state.fulfilled else { return false }
                        state.recordedIsFirst = isFirst
                        state.fulfilled = true
                        return true
                    }
                    if shouldFulfill {
                        failedExpectation.fulfill()
                    }
                },
                onFrameDropped: {}
            )
        ))

        // Corrupt SPS (type 7) + PPS (type 8) + IDR (type 5) that fail format description creation.
        var badAnnexB = Data()
        badAnnexB.append(contentsOf: [0x00, 0x00, 0x00, 0x01, 0x67]) // truncated SPS
        badAnnexB.append(contentsOf: [0x00, 0x00, 0x00, 0x01, 0x68]) // truncated PPS
        badAnnexB.append(contentsOf: [0x00, 0x00, 0x00, 0x01, 0x65, 0x00])

        let result = decoder.submit(EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: badAnnexB))
        XCTAssertEqual(result, .needIDR)
        wait(for: [failedExpectation], timeout: 2.0)

        XCTAssertTrue(resultBox.withLock { $0.recordedIsFirst })
        decoder.shutdown()
    }

    func testAspectFitVideoRectCalculation() {
        let pillar = AVSampleBufferDisplayLayerPresenter.aspectFitVideoRect(
            videoWidth: 1920,
            videoHeight: 1080,
            containerSize: CGSize(width: 2000, height: 900)
        )
        XCTAssertEqual(pillar.height, 900, accuracy: 0.01)
        XCTAssertEqual(pillar.width, 1600, accuracy: 0.01)
        XCTAssertEqual(pillar.origin.x, 200, accuracy: 0.01)
        XCTAssertEqual(pillar.origin.y, 0, accuracy: 0.01)

        let letter = AVSampleBufferDisplayLayerPresenter.aspectFitVideoRect(
            videoWidth: 1920,
            videoHeight: 1080,
            containerSize: CGSize(width: 1600, height: 1200)
        )
        XCTAssertEqual(letter.width, 1600, accuracy: 0.01)
        XCTAssertEqual(letter.height, 900, accuracy: 0.01)
        XCTAssertEqual(letter.origin.x, 0, accuracy: 0.01)
        XCTAssertEqual(letter.origin.y, 150, accuracy: 0.01)
    }

    // MARK: - Helpers

    private func makeTestDecodedFrame(sessionToken: UInt64, generation: UInt64) throws -> DecodedVideoFrame {
        var pb: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            320,
            180,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            nil,
            &pb
        )
        XCTAssertEqual(status, kCVReturnSuccess)
        let pixelBuffer = try XCTUnwrap(pb)
        return DecodedVideoFrame(
            pixelBuffer: pixelBuffer,
            presentationTimeStamp: CMTime(value: 16, timescale: 1000),
            width: 320,
            height: 180,
            sessionToken: sessionToken,
            formatGeneration: generation,
            isKeyFrame: true,
            hardwareAccelerated: true
        )
    }

    private func encodeRealH264AnnexB(width: Int, height: Int, count: Int, basePtsMs: UInt32) -> [EncodedVideoUnit] {
        final class Box {
            var units: [EncodedVideoUnit] = []
            var frameNumber: Int32 = 1
            var nextPtsMs: UInt32 = 0
        }

        let box = Box()
        box.nextPtsMs = basePtsMs

        let callback: VTCompressionOutputCallback = { refCon, _, status, _, sampleBuffer in
            guard status == noErr, let refCon, let sampleBuffer else { return }
            let box = Unmanaged<Box>.fromOpaque(refCon).takeUnretainedValue()
            let startCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]
            var isKeyFrame = true
            if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
               let first = attachments.first,
               let notSync = first[kCMSampleAttachmentKey_NotSync] as? Bool {
                isKeyFrame = !notSync
            }

            var annexB = Data()
            if isKeyFrame, let fmt = CMSampleBufferGetFormatDescription(sampleBuffer) {
                var paramCount = 0
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt,
                    parameterSetIndex: 0,
                    parameterSetPointerOut: nil,
                    parameterSetSizeOut: nil,
                    parameterSetCountOut: &paramCount,
                    nalUnitHeaderLengthOut: nil
                )
                for idx in 0..<paramCount {
                    var ptr: UnsafePointer<UInt8>?
                    var size = 0
                    let st = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt,
                        parameterSetIndex: idx,
                        parameterSetPointerOut: &ptr,
                        parameterSetSizeOut: &size,
                        parameterSetCountOut: nil,
                        nalUnitHeaderLengthOut: nil
                    )
                    if st == noErr, let ptr, size > 0 {
                        annexB.append(contentsOf: startCode)
                        annexB.append(ptr, count: size)
                    }
                }
            }

            guard let dataBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else { return }
            var totalLen = 0
            var ptr: UnsafeMutablePointer<Int8>?
            guard CMBlockBufferGetDataPointer(
                dataBuffer,
                atOffset: 0,
                lengthAtOffsetOut: nil,
                totalLengthOut: &totalLen,
                dataPointerOut: &ptr
            ) == kCMBlockBufferNoErr, let ptr else { return }

            var offset = 0
            while offset + 4 <= totalLen {
                var lenBE: UInt32 = 0
                memcpy(&lenBE, ptr.advanced(by: offset), 4)
                let len = Int(UInt32(bigEndian: lenBE))
                offset += 4
                guard len > 0, offset + len <= totalLen else { break }
                annexB.append(contentsOf: startCode)
                annexB.append(UnsafeRawPointer(ptr.advanced(by: offset)).assumingMemoryBound(to: UInt8.self), count: len)
                offset += len
            }

            box.units.append(EncodedVideoUnit(
                frameNumber: box.frameNumber,
                isKeyFrame: isKeyFrame,
                presentationTimeMs: box.nextPtsMs,
                annexBData: annexB
            ))
            box.frameNumber += 1
            box.nextPtsMs &+= 16
        }

        var session: VTCompressionSession?
        let status = VTCompressionSessionCreate(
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
        guard status == noErr, let comp = session else { return [] }

        VTSessionSetProperty(comp, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(comp, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(comp, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_Baseline_AutoLevel)
        VTCompressionSessionPrepareToEncodeFrames(comp)

        for i in 0..<count {
            var pb: CVPixelBuffer?
            guard CVPixelBufferCreate(
                kCFAllocatorDefault,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                nil,
                &pb
            ) == kCVReturnSuccess, let pixelBuffer = pb else { continue }

            CVPixelBufferLockBaseAddress(pixelBuffer, [])
            if let y = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) {
                memset(y, Int32(50 + i * 30), CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0) * height)
            }
            if let uv = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) {
                memset(uv, 128, CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1) * (height / 2))
            }
            CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

            var props: [CFString: Any]? = nil
            if i == 0 {
                props = [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue!]
            }
            VTCompressionSessionEncodeFrame(
                comp,
                imageBuffer: pixelBuffer,
                presentationTimeStamp: CMTime(value: Int64(i) * 16, timescale: 1000),
                duration: .invalid,
                frameProperties: props as CFDictionary?,
                sourceFrameRefcon: nil,
                infoFlagsOut: nil
            )
        }

        VTCompressionSessionCompleteFrames(comp, untilPresentationTimeStamp: .invalid)
        VTCompressionSessionInvalidate(comp)
        return box.units
    }
}
