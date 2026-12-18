// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import CoreMedia
import CoreVideo
import Darwin
import FlashLinkApplePlayer
import Foundation
import XCTest

private final class LockedValue<Value>: @unchecked Sendable {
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

final class AppleStreamPlayerLifecycleTests: XCTestCase {
    // MARK: - Deterministic test doubles

    private final class FakeClock: MonotonicClock, @unchecked Sendable {
        private let lock = NSLock()
        private var currentNs: UInt64 = 1_000_000_000

        func nowNanoseconds() -> UInt64 {
            lock.lock()
            defer { lock.unlock() }
            return currentNs
        }

        func advance(ms: UInt64) {
            lock.lock()
            currentNs &+= ms * 1_000_000
            lock.unlock()
        }
    }

    private final class MockStreamingBackend: StreamingCoreBackend, @unchecked Sendable {
        let lock = NSLock()
        var startHandler: (@Sendable (UInt64, AppleStreamLaunchParameters, StreamingCoreCallbacks) -> Int32)?
        var interruptCalls = 0
        var stopCalls = 0
        var detachedTokens: [UInt64] = []
        var lastToken: UInt64 = 0
        var lastCallbacks: StreamingCoreCallbacks?
        var onInterrupt: (@Sendable () -> Void)?

        func startConnection(
            token: UInt64,
            params: AppleStreamLaunchParameters,
            callbacks: StreamingCoreCallbacks
        ) -> Int32 {
            lock.lock()
            lastToken = token
            lastCallbacks = callbacks
            let handler = startHandler
            lock.unlock()

            if let handler {
                return handler(token, params, callbacks)
            }
            _ = callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
            callbacks.onConnectionStarted(token)
            return 0
        }

        func interruptConnection() {
            lock.lock()
            interruptCalls += 1
            let cb = onInterrupt
            lock.unlock()
            cb?()
        }

        func stopConnection() {
            lock.lock()
            stopCalls += 1
            lock.unlock()
        }

        func detachCallbacks(token: UInt64) {
            lock.lock()
            detachedTokens.append(token)
            lock.unlock()
        }

        func requestIdrFrame() {}
        func stageName(for stage: Int32) -> String { "stage_\(stage)" }
    }

    private final class MockDecoder: AppleVideoDecoding, @unchecked Sendable {
        let lock = NSLock()
        var callbacks: VideoDecoderCallbacks?
        var shutdownCalls = 0
        var submitHandler: (@Sendable (EncodedVideoUnit, VideoDecoderCallbacks?) -> DecodeSubmissionResult)?

        func configure(
            sessionToken: UInt64,
            codec: AppleVideoCodec,
            initialWidth: Int,
            initialHeight: Int,
            callbacks: VideoDecoderCallbacks
        ) -> Bool {
            lock.lock()
            self.callbacks = callbacks
            lock.unlock()
            return true
        }

        func submit(_ unit: EncodedVideoUnit) -> DecodeSubmissionResult {
            lock.lock()
            let cb = callbacks
            let handler = submitHandler
            lock.unlock()
            if let handler {
                return handler(unit, cb)
            }
            return .ok
        }

        func shutdown() {
            lock.lock()
            shutdownCalls += 1
            lock.unlock()
        }
    }

    private final class MockPresenter: AppleVideoPresenting, @unchecked Sendable {
        let lock = NSLock()
        var flushCalls = 0
        var autoPresent = true
        var pendingPresentCallback: (@Sendable () -> Void)?

        func beginSession(token: UInt64) {
            lock.lock()
            flushCalls += 1
            pendingPresentCallback = nil
            lock.unlock()
        }

        func enqueue(
            _ frame: DecodedVideoFrame,
            onEnqueued: @escaping @Sendable (Int, Int) -> Void,
            onPresented: @escaping @Sendable (Int, Int) -> Void
        ) -> Bool {
            onEnqueued(frame.width, frame.height)
            lock.lock()
            let immediate = autoPresent
            if !immediate {
                pendingPresentCallback = { onPresented(frame.width, frame.height) }
            }
            lock.unlock()

            if immediate {
                onPresented(frame.width, frame.height)
            }
            return true
        }

        func triggerPendingPresent() {
            lock.lock()
            let cb = pendingPresentCallback
            pendingPresentCallback = nil
            lock.unlock()
            cb?()
        }

        func resetForFormatChange(sessionToken: UInt64, generation: UInt64) {}

        func flushAndClear(sessionToken: UInt64?) {
            lock.lock()
            flushCalls += 1
            pendingPresentCallback = nil
            lock.unlock()
        }
    }

    private func makeParams(attemptId: UInt64) -> AppleStreamLaunchParameters {
        AppleStreamLaunchParameters(
            attemptId: attemptId,
            address: "192.168.1.42",
            remoteInputAesKey: Data(repeating: 0x22, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: UInt32(attemptId))
        )
    }

    private static func makeDecodedFrame(sessionToken: UInt64 = 1, width: Int = 1920, height: Int = 1080) -> DecodedVideoFrame {
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(kCFAllocatorDefault, width, height, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &pb)
        return DecodedVideoFrame(
            pixelBuffer: pb!,
            presentationTimeStamp: CMTime(value: 0, timescale: 1000),
            width: width,
            height: height,
            sessionToken: sessionToken,
            formatGeneration: 1,
            isKeyFrame: true,
            hardwareAccelerated: true
        )
    }

    // MARK: - Lifecycle tests

    func testTracksDistinctMilestonesAndReportsFirstFrameOnlyOnPresentation() throws {
        let clock = FakeClock()
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        presenter.autoPresent = false
        let gate = ProcessStreamingSessionGate()

        let player = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: presenter, clock: clock, sessionGate: gate)

        let events = LockedValue<[PlayerEvent]>([])
        let connectedExp = expectation(description: "connected")
        let decodedExp = expectation(description: "first frame decoded")
        let enqueuedExp = expectation(description: "first frame enqueued")
        let presentedExp = expectation(description: "first frame presented")

        player.setEventHandler { event in
            events.withLock { $0.append(event) }
            switch event {
            case .connectionStarted: connectedExp.fulfill()
            case .firstFrameDecoded: decodedExp.fulfill()
            case .firstFrameEnqueued: enqueuedExp.fulfill()
            case .firstFramePresented: presentedExp.fulfill()
            default: break
            }
        }

        backend.startHandler = { token, params, cb in
            _ = cb.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
            clock.advance(ms: 25)
            cb.onConnectionStarted(token)
            return 0
        }

        try player.start(with: makeParams(attemptId: 101))
        wait(for: [connectedExp], timeout: 2.0)
        XCTAssertEqual(player.lifecycleState, .waitingFirstFrame(attemptId: 101))

        // Enforce single active session while attempt 101 is running.
        XCTAssertThrowsError(try player.start(with: makeParams(attemptId: 102))) { err in
            XCTAssertEqual(err as? AppleStreamValidationError, .sessionAlreadyActive(activeAttemptId: 101))
        }

        decoder.submitHandler = { _, cb in
            clock.advance(ms: 40)
            cb?.onFrameDecoded(Self.makeDecodedFrame())
            return .ok
        }

        backend.lock.lock()
        let cb = backend.lastCallbacks
        let token = backend.lastToken
        backend.lock.unlock()

        _ = cb?.onSubmitDecodeUnit(token, EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: Data([0x00])))
        wait(for: [decodedExp, enqueuedExp], timeout: 2.0)

        // First frame decoded & enqueued, NOT yet presented -> still waitingFirstFrame!
        XCTAssertEqual(player.lifecycleState, .waitingFirstFrame(attemptId: 101))
        XCTAssertNotNil(player.currentTimeline?.firstFrameDecodedAtNs)
        XCTAssertNotNil(player.currentTimeline?.firstFrameEnqueuedAtNs)
        XCTAssertNil(player.currentTimeline?.firstFramePresentedAtNs)

        // Now presenter confirms on-screen commit.
        clock.advance(ms: 15)
        presenter.triggerPendingPresent()
        wait(for: [presentedExp], timeout: 2.0)

        XCTAssertEqual(player.lifecycleState, .playing(attemptId: 101))
        let snapshot = try XCTUnwrap(player.currentTimeline)
        XCTAssertEqual(snapshot.connectionElapsedMs ?? -1, 25.0, accuracy: 0.001)
        XCTAssertEqual(snapshot.firstFrameDecodeElapsedMs ?? -1, 65.0, accuracy: 0.001)
        XCTAssertEqual(snapshot.firstFrameEnqueueElapsedMs ?? -1, 65.0, accuracy: 0.001)
        XCTAssertEqual(snapshot.firstFramePresentElapsedMs ?? -1, 80.0, accuracy: 0.001)

        player.stopAndWait()
        XCTAssertEqual(player.lifecycleState, .idle)

        let recorded = events.withLock { $0 }
        XCTAssertTrue(recorded.allSatisfy { $0.attemptId == 101 })
    }

    /// Regression test for P0-4: dropping the last strong reference to `AppleStreamPlayer` while
    /// connected must complete teardown promptly without deadlocking, call `stopConnection` once,
    /// and release the session gate so another player can connect immediately.
    func testDeallocatingActivePlayerCompletesTeardownAndReleasesSessionGate() throws {
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        let gate = ProcessStreamingSessionGate()

        let deinitCompleted = DispatchSemaphore(value: 0)
        let connected = DispatchSemaphore(value: 0)
        let params501 = makeParams(attemptId: 501)

        DispatchQueue.global().async {
            var player: AppleStreamPlayer? = AppleStreamPlayer(
                backend: backend,
                decoder: decoder,
                presenter: presenter,
                sessionGate: gate
            )
            player?.setEventHandler { event in
                if case .connectionStarted = event {
                    connected.signal()
                }
            }
            try? player?.start(with: params501)
            _ = connected.wait(timeout: .now() + 2)
            // Release the sole strong reference directly without calling stop().
            player = nil
            deinitCompleted.signal()
        }

        XCTAssertEqual(
            deinitCompleted.wait(timeout: .now() + 2),
            .success,
            "Player deinit deadlocked waiting on teardown"
        )

        XCTAssertEqual(backend.stopCalls, 1)
        XCTAssertNil(gate.currentAttemptId)

        // A brand-new player sharing the same session gate must be able to start immediately.
        let nextPlayer = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: presenter, sessionGate: gate)
        XCTAssertNoThrow(try nextPlayer.start(with: makeParams(attemptId: 502)))
        nextPlayer.stopAndWait()
        XCTAssertEqual(backend.stopCalls, 2)
    }

    func testCancelDuringStartupUsesInterruptAndWaitsBeforeNextSession() throws {
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        let gate = ProcessStreamingSessionGate()
        let player = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: presenter, sessionGate: gate)

        let enteredStart = DispatchSemaphore(value: 0)
        let releaseStart = DispatchSemaphore(value: 0)

        backend.startHandler = { _, _, _ in
            enteredStart.signal()
            releaseStart.wait()
            return -1 // interrupted startup returns non-zero
        }
        backend.onInterrupt = {}

        try player.start(with: makeParams(attemptId: 1))
        XCTAssertEqual(enteredStart.wait(timeout: .now() + 2), .success)

        player.stop()
        XCTAssertEqual(backend.interruptCalls, 1)
        XCTAssertEqual(backend.stopCalls, 0)
        XCTAssertFalse(player.isAcceptingInput)

        XCTAssertThrowsError(try player.start(with: makeParams(attemptId: 2))) { err in
            XCTAssertEqual(err as? AppleStreamValidationError, .sessionAlreadyActive(activeAttemptId: 1))
        }

        releaseStart.signal()
        player.waitUntilStopped()

        XCTAssertEqual(backend.stopCalls, 0, "Failed/interrupted LiStartConnection must not call LiStopConnection")
        XCTAssertEqual(player.lifecycleState, .idle)

        backend.startHandler = { token, params, cb in
            _ = cb.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
            cb.onConnectionStarted(token)
            return 0
        }
        XCTAssertNoThrow(try player.start(with: makeParams(attemptId: 2)))
        player.stopAndWait()
    }

    func testSerializedStopCallsLiStopOnceAndDoesNotDependOnRemoteCallback() throws {
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        let gate = ProcessStreamingSessionGate()
        let player = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: presenter, sessionGate: gate)

        let connectedExp = expectation(description: "connected")
        let stoppedExp = expectation(description: "stopped")
        let stopReason = LockedValue<PlayerStopReason?>(nil)

        player.setEventHandler { event in
            if case .connectionStarted = event { connectedExp.fulfill() }
            if case let .stopped(_, reason, _, _) = event {
                stopReason.withLock { $0 = reason }
                stoppedExp.fulfill()
            }
        }

        try player.start(with: makeParams(attemptId: 7))
        wait(for: [connectedExp], timeout: 2.0)
        XCTAssertTrue(player.isAcceptingInput)

        let group = DispatchGroup()
        for _ in 0..<5 {
            group.enter()
            DispatchQueue.global().async {
                player.stop()
                group.leave()
            }
        }
        group.wait()
        player.waitUntilStopped()
        wait(for: [stoppedExp], timeout: 2.0)

        XCTAssertFalse(player.isAcceptingInput)
        XCTAssertEqual(backend.stopCalls, 1)
        XCTAssertGreaterThanOrEqual(decoder.shutdownCalls, 1)
        XCTAssertGreaterThanOrEqual(presenter.flushCalls, 1)
        XCTAssertEqual(player.lifecycleState, .idle)
        XCTAssertEqual(stopReason.withLock { $0 }, .userClosed)
    }

    func testLateCallbacksFromAttemptADoNotAffectAttemptB() throws {
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        let gate = ProcessStreamingSessionGate()
        let player = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: presenter, sessionGate: gate)

        let connectedA = expectation(description: "connected A")
        let connectedB = expectation(description: "connected B")
        let stoppedA = expectation(description: "stopped A delivered")
        let stoppedB = expectation(description: "stopped B delivered")
        let tracking = LockedValue<(enabled: Bool, events: [PlayerEvent])>((false, []))

        player.setEventHandler { event in
            tracking.withLock { state in
                if state.enabled {
                    state.events.append(event)
                }
            }

            if case let .connectionStarted(attempt, _, _) = event {
                if attempt == 10 { connectedA.fulfill() }
                if attempt == 20 { connectedB.fulfill() }
            } else if case let .stopped(attempt, _, _, _) = event {
                if attempt == 10 { stoppedA.fulfill() }
                if attempt == 20 { stoppedB.fulfill() }
            }
        }

        try player.start(with: makeParams(attemptId: 10))
        wait(for: [connectedA], timeout: 2.0)

        backend.lock.lock()
        let staleTokenA = backend.lastToken
        let staleCallbacksA = try XCTUnwrap(backend.lastCallbacks)
        backend.lock.unlock()

        player.stopAndWait()

        // stopAndWait waits for teardown, not delivery on the asynchronous event queue.
        wait(for: [stoppedA], timeout: 2.0)
        tracking.withLock { $0.enabled = true }

        try player.start(with: makeParams(attemptId: 20))
        wait(for: [connectedB], timeout: 2.0)

        staleCallbacksA.onConnectionTerminated(staleTokenA, FL_ML_ERROR_NO_VIDEO_TRAFFIC, false)
        _ = staleCallbacksA.onSubmitDecodeUnit(staleTokenA, EncodedVideoUnit(frameNumber: 99, isKeyFrame: true, presentationTimeMs: 999, annexBData: Data([0x01])))

        XCTAssertEqual(player.lifecycleState, .waitingFirstFrame(attemptId: 20))

        player.stopAndWait()

        wait(for: [stoppedB], timeout: 2.0)
        let capturedB = tracking.withLock { $0.events }
        XCTAssertTrue(capturedB.allSatisfy { $0.attemptId == 20 }, "Stale attempt A leaked into B events: \(capturedB)")
    }

    func testDistinguishesNoVideoTrafficFromLocalDecodeFailureAndControlLoss() throws {
        // 1. No video traffic (-100)
        do {
            let backend = MockStreamingBackend()
            let player = AppleStreamPlayer(backend: backend, decoder: MockDecoder(), presenter: MockPresenter(), sessionGate: ProcessStreamingSessionGate())
            let connected = expectation(description: "connected")
            let failed = expectation(description: "no video traffic")
            let failureBox = LockedValue<PlayerFailure?>(nil)

            player.setEventHandler { event in
                if case .connectionStarted = event { connected.fulfill() }
                if case let .failed(_, f, _) = event {
                    failureBox.withLock { $0 = f }
                    failed.fulfill()
                }
            }

            try player.start(with: makeParams(attemptId: 30))
            wait(for: [connected], timeout: 2.0)

            backend.lock.lock()
            let tok = backend.lastToken
            let cb = backend.lastCallbacks
            backend.lock.unlock()

            cb?.onConnectionTerminated(tok, FL_ML_ERROR_NO_VIDEO_TRAFFIC, false)
            wait(for: [failed], timeout: 2.0)
            player.waitUntilStopped()

            let recorded = try XCTUnwrap(failureBox.withLock { $0 })
            XCTAssertEqual(recorded.category, .noVideoTraffic(errorCode: FL_ML_ERROR_NO_VIDEO_TRAFFIC))
            XCTAssertFalse(recorded.category.isLocalDecodeFailure)
            XCTAssertTrue(recorded.category.isNetworkOrVideoDeliveryFailure)
        }

        // 2. Local first-frame decode failure
        do {
            let backend = MockStreamingBackend()
            let decoder = MockDecoder()
            let player = AppleStreamPlayer(backend: backend, decoder: decoder, presenter: MockPresenter(), sessionGate: ProcessStreamingSessionGate())
            let connected = expectation(description: "connected")
            let failed = expectation(description: "local decode failed")
            let failureBox = LockedValue<PlayerFailure?>(nil)

            player.setEventHandler { event in
                if case .connectionStarted = event { connected.fulfill() }
                if case let .failed(_, f, _) = event {
                    failureBox.withLock { $0 = f }
                    failed.fulfill()
                }
            }

            decoder.submitHandler = { _, cb in
                cb?.onDecodeFailure(true, -12909, "mock VT failure")
                return .needIDR
            }

            try player.start(with: makeParams(attemptId: 31))
            wait(for: [connected], timeout: 2.0)

            backend.lock.lock()
            let tok = backend.lastToken
            let cb = backend.lastCallbacks
            backend.lock.unlock()

            _ = cb?.onSubmitDecodeUnit(tok, EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: Data([0x00, 0x00, 0x00, 0x01, 0x67])))
            wait(for: [failed], timeout: 2.0)
            player.waitUntilStopped()

            let recorded = try XCTUnwrap(failureBox.withLock { $0 })
            XCTAssertEqual(recorded.category, .firstFrameDecodeFailed(osStatus: -12909))
            XCTAssertTrue(recorded.category.isLocalDecodeFailure)
            XCTAssertFalse(recorded.category.isNetworkOrVideoDeliveryFailure)
        }

        // 3. Control stream lost during playback
        do {
            let failure = ConnectionFailureClassifier.classifyTermination(
                errorCode: ECONNRESET,
                controlStreamLost: true,
                receivedAnyVideoUnit: true,
                firstFramePresented: true
            )
            XCTAssertEqual(failure.category, .streamInterrupted(errorCode: ECONNRESET, controlStreamLost: true))
            XCTAssertTrue(failure.category.isNetworkOrVideoDeliveryFailure)
        }

        // 4. Connection stage transport error vs non-transport refusal
        do {
            let netFail = ConnectionFailureClassifier.classifyStageFailure(
                stage: FL_STAGE_RTSP_HANDSHAKE,
                stageName: "RTSP handshake",
                errorCode: ECONNREFUSED
            )
            XCTAssertEqual(netFail.category, .connectionFailed(stage: "RTSP handshake", errorCode: ECONNREFUSED, isTransportError: true))

            let authFail = ConnectionFailureClassifier.classifyStageFailure(
                stage: FL_STAGE_RTSP_HANDSHAKE,
                stageName: "RTSP handshake",
                errorCode: 401
            )
            XCTAssertEqual(authFail.category, .connectionFailed(stage: "RTSP handshake", errorCode: 401, isTransportError: false))
        }
    }
}
