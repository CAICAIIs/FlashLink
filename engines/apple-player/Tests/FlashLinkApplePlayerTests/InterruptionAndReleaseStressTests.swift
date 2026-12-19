// SPDX-License-Identifier: GPL-3.0-only

import AVFoundation
import CFlashLinkClientCore
import CoreGraphics
import CoreMedia
import CoreVideo
import Darwin
@testable import FlashLinkApplePlayer
import Foundation
import QuartzCore
import VideoToolbox
import XCTest

final class InterruptionAndReleaseStressTests: XCTestCase {
    private final class TrackingInputForwarder: StreamingInputForwarding, @unchecked Sendable {
        let lock = NSLock()
        var pressedButtons = 0
        var releasedButtons = 0
        var pressedKeys = 0
        var releasedKeys = 0
        var cancelAllTouches = 0
        var activeGamepadsSent = 0
        var neutralGamepadsSent = 0

        @discardableResult
        func sendMousePosition(x: Int16, y: Int16, referenceWidth: Int16, referenceHeight: Int16) -> Int32 { 0 }
        @discardableResult
        func sendMouseMove(deltaX: Int16, deltaY: Int16) -> Int32 { 0 }
        @discardableResult
        func sendMouseButton(pressed: Bool, button: RemoteMouseButton) -> Int32 {
            lock.lock()
            if pressed { pressedButtons += 1 } else { releasedButtons += 1 }
            lock.unlock()
            return 0
        }
        @discardableResult
        func sendHighResScroll(vertical: Int16) -> Int32 { 0 }
        @discardableResult
        func sendHighResHScroll(horizontal: Int16) -> Int32 { 0 }
        @discardableResult
        func sendTouchEvent(eventType: UInt8, pointerId: UInt32, x: Float, y: Float, pressure: Float, contactAreaMajor: Float, contactAreaMinor: Float, rotation: UInt16) -> Int32 {
            if eventType == UInt8(FL_TOUCH_EVENT_CANCEL_ALL) {
                lock.lock()
                cancelAllTouches += 1
                lock.unlock()
            }
            return 0
        }
        @discardableResult
        func sendKeyboardEvent(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers, flags: Int8) -> Int32 {
            lock.lock()
            if pressed { pressedKeys += 1 } else { releasedKeys += 1 }
            lock.unlock()
            return 0
        }
        @discardableResult
        func sendUtf8Text(_ text: String) -> Int32 { 0 }
        @discardableResult
        func sendMultiControllerEvent(controllerNumber: Int16, activeGamepadMask: Int16, state: RemoteGamepadState) -> Int32 {
            lock.lock()
            if state.isNeutral { neutralGamepadsSent += 1 } else { activeGamepadsSent += 1 }
            lock.unlock()
            return 0
        }
        func hostFeatureFlags() -> UInt32 { UInt32(FL_FF_PEN_TOUCH_EVENTS) }
    }

    private final class StressStreamingBackend: StreamingCoreBackend, @unchecked Sendable {
        let lock = NSLock()
        var blockNextStartUntilInterrupt = false
        var startEnteredSemaphore: DispatchSemaphore?
        var interruptReleaseSemaphore: DispatchSemaphore?
        var holdBeforeEstablishSemaphore: DispatchSemaphore?

        var interruptCalls = 0
        var stopCalls = 0
        var requestIdrCalls = 0
        var lastToken: UInt64 = 0
        var lastCallbacks: StreamingCoreCallbacks?

        func startConnection(
            token: UInt64,
            params: AppleStreamLaunchParameters,
            callbacks: StreamingCoreCallbacks
        ) -> Int32 {
            lock.lock()
            lastToken = token
            lastCallbacks = callbacks
            let shouldBlock = blockNextStartUntilInterrupt
            let entered = startEnteredSemaphore
            let release = interruptReleaseSemaphore
            let holdEstablish = holdBeforeEstablishSemaphore
            blockNextStartUntilInterrupt = false
            holdBeforeEstablishSemaphore = nil
            lock.unlock()

            if shouldBlock {
                entered?.signal()
                release?.wait()
                return -1
            }

            if let holdEstablish {
                entered?.signal()
                holdEstablish.wait()
            }

            guard callbacks.onAudioInit(token, 0, .stereo48k()) == 0 else { return -1 }
            callbacks.onAudioStart(token)
            guard callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps) == 0 else { return -1 }
            callbacks.onVideoStart(token)
            callbacks.onConnectionStarted(token)
            return 0
        }

        func interruptConnection() {
            lock.lock()
            interruptCalls += 1
            let release = interruptReleaseSemaphore
            lock.unlock()
            release?.signal()
        }

        func stopConnection() {
            lock.lock()
            stopCalls += 1
            lock.unlock()
        }

        func detachCallbacks(token: UInt64) {}

        func requestIdrFrame() {
            lock.lock()
            requestIdrCalls += 1
            lock.unlock()
        }

        func stageName(for stage: Int32) -> String { "stress_\(stage)" }
    }

    // MARK: - 10-round interruption & release stress test (Issue #147 PR 3)

    func testTenRoundMixedInterruptionAndReleaseCycleLeavesZeroLeaksStaleFramesOrStuckKeys() throws {
        let h264Frames = encodeRealH264AnnexB(width: 640, height: 360, count: 3, basePtsMs: 0)
        XCTAssertEqual(h264Frames.count, 3)
        let opusPacket = try makeRealOpusStereoPacket()

        let center = NotificationCenter()
        let backend = StressStreamingBackend()
        let decoder = VideoToolboxDecoder()
        let presenter = AVSampleBufferDisplayLayerPresenter(
            displayLayer: AVSampleBufferDisplayLayer(),
            canPresent: { _ in true }
        )
        let hostLayer = CALayer()
        hostLayer.bounds = CGRect(x: 0, y: 0, width: 640, height: 360)
        presenter.displayLayer.frame = hostLayer.bounds
        hostLayer.addSublayer(presenter.displayLayer)

        let audioRenderer = AVAudioEngineAudioRenderer(
            enableHardwareOutput: false,
            notificationCenter: center,
            bindEngineObserverWithoutHardwareStart: true
        )
        let inputForwarder = TrackingInputForwarder()
        let inputController = AppleInputController(
            coordinateMapper: VideoCoordinateMapper(layout: VideoViewportLayout(
                containerSize: CGSize(width: 640, height: 360),
                videoSize: CGSize(width: 640, height: 360)
            )),
            forwarder: inputForwarder
        )
        let gate = ProcessStreamingSessionGate()

        let player = AppleStreamPlayer(
            backend: backend,
            decoder: decoder,
            presenter: presenter,
            audioRenderer: audioRenderer,
            inputController: inputController,
            sessionGate: gate
        )

        var expectedStopCalls = 0
        var previousToken: UInt64?
        var previousCallbacks: StreamingCoreCallbacks?

        for round in 1...10 {
            let attemptId = UInt64(round)
            let params = AppleStreamLaunchParameters(
                attemptId: attemptId,
                address: "192.168.1.50",
                width: 640,
                height: 360,
                fps: 60,
                bitrateKbps: 5_000,
                codec: .h264,
                remoteInputAesKey: Data(repeating: UInt8(round), count: 16),
                remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: UInt32(round))
            )

            let scenario = (round - 1) % 5

            if scenario == 0 {
                // Scenario A (Rounds 1, 6): Cancel during startup via LiInterruptConnection.
                let entered = DispatchSemaphore(value: 0)
                let release = DispatchSemaphore(value: 0)
                backend.lock.lock()
                backend.blockNextStartUntilInterrupt = true
                backend.startEnteredSemaphore = entered
                backend.interruptReleaseSemaphore = release
                backend.lock.unlock()

                try player.start(with: params)
                XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
                player.stopAndWait()
            } else {
                // Scenarios B/C/D/E establish connection and stream real H.264 + Opus frames.
                expectedStopCalls += 1
                let connected = DispatchSemaphore(value: 0)
                let presented = DispatchSemaphore(value: 0)
                player.setEventHandler { event in
                    switch event {
                    case let .connectionStarted(id, _, _) where id == attemptId:
                        connected.signal()
                    case let .firstFramePresented(id, _, _, _, _) where id == attemptId:
                        presented.signal()
                    default:
                        break
                    }
                }

                try player.start(with: params)
                XCTAssertEqual(connected.wait(timeout: .now() + 2), .success)

                // Inject stale callbacks from previous round to verify zero cross-round pollution.
                if let oldTok = previousToken, let oldCb = previousCallbacks {
                    _ = oldCb.onSubmitDecodeUnit(oldTok, h264Frames[0])
                    oldCb.onAudioDecodeAndPlay(oldTok, opusPacket)
                    oldCb.onConnectionTerminated(oldTok, FL_ML_ERROR_NO_VIDEO_TRAFFIC, false)
                }

                backend.lock.lock()
                let tok = backend.lastToken
                let cb = try XCTUnwrap(backend.lastCallbacks)
                backend.lock.unlock()
                previousToken = tok
                previousCallbacks = cb

                // Push real H.264 frames and Opus audio, wait for on-screen presentation.
                for unit in h264Frames {
                    XCTAssertEqual(cb.onSubmitDecodeUnit(tok, unit), .ok)
                }
                cb.onAudioDecodeAndPlay(tok, opusPacket)
                waitSemaphoreDrivingMainRunLoop(presented, timeout: 3.0)
                XCTAssertEqual(player.lifecycleState, .playing(attemptId: attemptId))

                // Hold mouse, keyboard, and gamepad inputs before triggering interruption/exit.
                player.inputController.handleMouseButton(.left, pressed: true, at: CGPoint(x: 320, y: 180))
                player.inputController.handleKey(keyCode: 0x57, pressed: true)
                player.inputController.handleGamepad(
                    controllerNumber: 0,
                    activeGamepadMask: 0x1,
                    state: RemoteGamepadState(buttonFlags: 0x1000, leftTrigger: 180)
                )
                XCTAssertTrue(player.inputController.hasHeldInputs)

                switch scenario {
                case 1:
                    // Scenario B (Rounds 2, 7): Background -> foreground resume -> fresh IDR -> active exit.
                    let idrBefore = backend.requestIdrCalls
                    player.handleDidEnterBackground()
                    XCTAssertFalse(player.inputController.hasHeldInputs)
                    XCTAssertFalse(player.inputController.isInputEnabled)
                    XCTAssertFalse(decoder.hasActiveSession)
                    XCTAssertFalse(audioRenderer.diagnostics.isRunning)

                    // Frames arriving in background must be discarded safely.
                    XCTAssertEqual(cb.onSubmitDecodeUnit(tok, h264Frames[1]), .ok)
                    cb.onAudioDecodeAndPlay(tok, opusPacket)

                    player.handleWillEnterForeground()
                    XCTAssertEqual(backend.requestIdrCalls, idrBefore + 1)
                    XCTAssertTrue(player.inputController.isInputEnabled)
                    XCTAssertTrue(audioRenderer.diagnostics.isRunning)

                    // New IDR keyframe restores VideoToolbox session cleanly.
                    XCTAssertEqual(cb.onSubmitDecodeUnit(tok, h264Frames[0]), .ok)
                    XCTAssertTrue(decoder.hasActiveSession)
                    player.stopAndWait()

                case 2:
                    // Scenario C (Rounds 3, 8): Audio system interruption + route/config change -> exit.
                    audioRenderer.handleSystemInterruptionBegan()
                    XCTAssertFalse(audioRenderer.diagnostics.isRunning)
                    audioRenderer.handleSystemInterruptionEnded(shouldResume: true)
                    XCTAssertTrue(audioRenderer.diagnostics.isRunning)

                    if let observed = audioRenderer.currentObservedEngineForTesting() {
                        center.post(name: .AVAudioEngineConfigurationChange, object: observed)
                        audioRenderer.drainAudioControlQueueForTesting()
                    }
                    XCTAssertEqual(audioRenderer.diagnostics.activeObserverCount, 1)
                    player.stopAndWait()

                case 3:
                    // Scenario D (Rounds 4, 9): Network / control stream loss interruption.
                    cb.onConnectionTerminated(tok, ECONNRESET, true)
                    player.waitUntilStopped()

                default:
                    // Scenario E (Rounds 5, 10): Concurrent duplicate active stops (idempotent single LiStopConnection).
                    let group = DispatchGroup()
                    for _ in 0..<4 {
                        group.enter()
                        DispatchQueue.global().async {
                            player.stop()
                            group.leave()
                        }
                    }
                    group.wait()
                    player.waitUntilStopped()
                }
            }

            // Strict per-round post-teardown resource cleanliness check (zero leaks / zero stuck state).
            let diag = player.resourceDiagnostics
            XCTAssertTrue(diag.isCleanlyReleased, "Round \(round) leaked resources: \(diag)")
            XCTAssertEqual(diag.completedSessionsCount, UInt64(round))
            XCTAssertEqual(backend.stopCalls, expectedStopCalls, "Round \(round) called stopConnection unexpected number of times")
        }

        // Across all 10 rounds, every pressed mouse button, key, and active gamepad must be matched by a release/neutralize.
        inputForwarder.lock.lock()
        XCTAssertEqual(inputForwarder.pressedButtons, inputForwarder.releasedButtons)
        XCTAssertEqual(inputForwarder.pressedKeys, inputForwarder.releasedKeys)
        XCTAssertEqual(inputForwarder.activeGamepadsSent, inputForwarder.neutralGamepadsSent)
        inputForwarder.lock.unlock()
    }

    /// Verifies that if a stream terminates while the app is in background, returning to foreground
    /// does NOT re-enable input or restart audio on the dead session.
    func testBackgroundTerminationDoesNotResumeAudioOrInputOnForeground() throws {
        let backend = StressStreamingBackend()
        let audioRenderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        let player = AppleStreamPlayer(
            backend: backend,
            audioRenderer: audioRenderer,
            sessionGate: ProcessStreamingSessionGate()
        )

        let connected = expectation(description: "connected")
        player.setEventHandler { event in
            if case .connectionStarted = event { connected.fulfill() }
        }

        let params = AppleStreamLaunchParameters(
            attemptId: 1101,
            address: "192.168.1.50",
            remoteInputAesKey: Data(repeating: 0x66, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 1101)
        )
        try player.start(with: params)
        wait(for: [connected], timeout: 2.0)

        player.handleDidEnterBackground()
        XCTAssertFalse(player.inputController.isInputEnabled)
        XCTAssertFalse(audioRenderer.diagnostics.isRunning)

        // Network drops while in background.
        backend.lock.lock()
        let tok = backend.lastToken
        let cb = try XCTUnwrap(backend.lastCallbacks)
        backend.lock.unlock()

        cb.onConnectionTerminated(tok, ECONNRESET, true)
        player.waitUntilStopped()

        // Returning to foreground after termination must keep player idle with input/audio off.
        let idrBefore = backend.requestIdrCalls
        player.handleWillEnterForeground()
        XCTAssertEqual(backend.requestIdrCalls, idrBefore)
        XCTAssertTrue(player.resourceDiagnostics.isCleanlyReleased)
    }

    /// Verifies that entering background while the session is still `.starting` prevents
    /// `onConnectionStarted`, `onAudioStart`, and `onVideoSetup` from activating input/audio/video
    /// prematurely in background, and cleanly resumes + requests IDR once foreground returns.
    func testBackgroundingDuringStartupPreventsPrematureAudioOrInputUntilForeground() throws {
        let backend = StressStreamingBackend()
        let entered = DispatchSemaphore(value: 0)
        let allowEstablish = DispatchSemaphore(value: 0)
        backend.startEnteredSemaphore = entered
        backend.holdBeforeEstablishSemaphore = allowEstablish

        let audioRenderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        let player = AppleStreamPlayer(
            backend: backend,
            audioRenderer: audioRenderer,
            sessionGate: ProcessStreamingSessionGate()
        )

        let connected = expectation(description: "connected while in background")
        let resumed = expectation(description: "foreground resumed")
        player.setEventHandler { event in
            switch event {
            case .connectionStarted:
                connected.fulfill()
            case .foregroundResumed(_, let requestedIDR, _):
                XCTAssertTrue(requestedIDR)
                resumed.fulfill()
            default:
                break
            }
        }

        let params = AppleStreamLaunchParameters(
            attemptId: 1102,
            address: "192.168.1.50",
            remoteInputAesKey: Data(repeating: 0x77, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 1102)
        )
        try player.start(with: params)
        XCTAssertEqual(entered.wait(timeout: .now() + 2.0), .success)

        // Move app into background before connection finishes establishing.
        player.handleDidEnterBackground()
        XCTAssertTrue(player.resourceDiagnostics.isBackgroundSuspended)

        // Allow connection to establish while still backgrounded.
        allowEstablish.signal()
        wait(for: [connected], timeout: 2.0)

        XCTAssertTrue(player.resourceDiagnostics.isBackgroundSuspended)
        XCTAssertFalse(player.inputController.isInputEnabled)
        XCTAssertFalse(audioRenderer.diagnostics.isRunning)

        // Returning to foreground should resume audio/input and request IDR.
        let idrBefore = backend.requestIdrCalls
        player.handleWillEnterForeground()
        wait(for: [resumed], timeout: 2.0)

        XCTAssertFalse(player.resourceDiagnostics.isBackgroundSuspended)
        XCTAssertTrue(player.inputController.isInputEnabled)
        XCTAssertTrue(audioRenderer.diagnostics.isRunning)
        XCTAssertEqual(backend.requestIdrCalls, idrBefore + 1)

        player.stopAndWait()
        XCTAssertTrue(player.resourceDiagnostics.isCleanlyReleased)
    }

    /// Regression test (PR #170 P1): if `handleWillEnterForeground()` pauses inside
    /// `presenter.resumeFromBackground` while another thread completes `stopAndWait()` (and even
    /// starts a new session B), unblocking the stale resume must NOT call `requestIdrFrame()`,
    /// re-enable input, or touch decoder/audio.
    func testPausedForegroundResumeDoesNotRequestIdrOrTouchMediaAfterStopAndWait() throws {
        final class PausingPresenter: AppleVideoPresenting, @unchecked Sendable {
            let resumeEntered = DispatchSemaphore(value: 0)
            let allowResumeFinish = DispatchSemaphore(value: 0)
            let lock = NSLock()
            var pauseNextResume = false

            func beginSession(token: UInt64) {}
            func enqueue(
                _ frame: DecodedVideoFrame,
                onEnqueued: @escaping @Sendable (Int, Int) -> Void,
                onPresented: @escaping @Sendable (Int, Int) -> Void
            ) -> Bool { true }
            func resetForFormatChange(sessionToken: UInt64, generation: UInt64) {}
            func flushAndClear(sessionToken: UInt64?) {}
            func suspendForBackground(sessionToken: UInt64) {}
            func resumeFromBackground(sessionToken: UInt64) {
                lock.lock()
                let shouldPause = pauseNextResume
                pauseNextResume = false
                lock.unlock()
                if shouldPause {
                    resumeEntered.signal()
                    allowResumeFinish.wait()
                }
            }
        }

        let backend = StressStreamingBackend()
        let presenter = PausingPresenter()
        let audioRenderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        let player = AppleStreamPlayer(
            backend: backend,
            presenter: presenter,
            audioRenderer: audioRenderer,
            sessionGate: ProcessStreamingSessionGate()
        )

        let connected = expectation(description: "connected")
        player.setEventHandler { event in
            if case .connectionStarted = event { connected.fulfill() }
        }

        let params = AppleStreamLaunchParameters(
            attemptId: 1201,
            address: "192.168.1.50",
            remoteInputAesKey: Data(repeating: 0x88, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 1201)
        )
        try player.start(with: params)
        wait(for: [connected], timeout: 2.0)

        player.handleDidEnterBackground()
        XCTAssertTrue(player.resourceDiagnostics.isBackgroundSuspended)

        // Pause foreground resume inside presenter.resumeFromBackground.
        presenter.lock.lock()
        presenter.pauseNextResume = true
        presenter.lock.unlock()

        let resumeThreadDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            player.handleWillEnterForeground()
            resumeThreadDone.signal()
        }
        XCTAssertEqual(presenter.resumeEntered.wait(timeout: .now() + 2.0), .success)

        // Stop on another thread and wait until teardown finishes completely.
        player.stopAndWait()
        XCTAssertTrue(player.resourceDiagnostics.isCleanlyReleased)

        backend.lock.lock()
        let idrAfterStop = backend.requestIdrCalls
        let stopCountAfterStop = backend.stopCalls
        backend.lock.unlock()
        XCTAssertEqual(stopCountAfterStop, 1)

        // Unblock the stale foreground resume and verify zero post-stop side effects.
        presenter.allowResumeFinish.signal()
        XCTAssertEqual(resumeThreadDone.wait(timeout: .now() + 2.0), .success)

        backend.lock.lock()
        let idrAfterUnblock = backend.requestIdrCalls
        backend.lock.unlock()

        XCTAssertEqual(idrAfterUnblock, idrAfterStop, "Stale foreground resume must not request IDR after stopAndWait()")
        XCTAssertFalse(player.inputController.isInputEnabled)
        XCTAssertFalse(audioRenderer.diagnostics.isRunning)
        XCTAssertTrue(player.resourceDiagnostics.isCleanlyReleased)
    }

    /// Regression test (PR #170 P2): after a playing session backgrounds and returns to foreground,
    /// presenting the first post-resume frame must restore UI status from "等待关键帧" back to "播放中"
    /// while keeping `firstFramePresented` emitted only once with the original first-frame latency intact.
    @MainActor
    func testForegroundResumePresentationRestoresPlayingStatusWithoutResettingOriginalFirstFrame() throws {
        let framesInitial = encodeRealH264AnnexB(width: 640, height: 360, count: 2, basePtsMs: 0)
        let framesResumed = encodeRealH264AnnexB(width: 640, height: 360, count: 2, basePtsMs: 100)
        XCTAssertEqual(framesInitial.count, 2)
        XCTAssertEqual(framesResumed.count, 2)

        let backend = StressStreamingBackend()
        let presenter = AVSampleBufferDisplayLayerPresenter(
            displayLayer: AVSampleBufferDisplayLayer(),
            canPresent: { _ in true }
        )
        let hostLayer = CALayer()
        hostLayer.bounds = CGRect(x: 0, y: 0, width: 640, height: 360)
        presenter.displayLayer.frame = hostLayer.bounds
        hostLayer.addSublayer(presenter.displayLayer)

        let audioRenderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        let player = AppleStreamPlayer(
            backend: backend,
            decoder: VideoToolboxDecoder(),
            presenter: presenter,
            audioRenderer: audioRenderer,
            sessionGate: ProcessStreamingSessionGate()
        )
        let model = AppleStreamPlayerTestModel(player: player, presenter: presenter)

        let connectedSem = DispatchSemaphore(value: 0)
        let initialFirstFrameSem = DispatchSemaphore(value: 0)
        let fgResumedSem = DispatchSemaphore(value: 0)
        let fgFirstFrameSem = DispatchSemaphore(value: 0)
        let countLock = NSLock()
        var firstFramePresentedCount = 0
        var foregroundFirstFrameCount = 0

        player.setEventHandler { event in
            DispatchQueue.main.async {
                model.handle(event)
                switch event {
                case .connectionStarted:
                    connectedSem.signal()
                case .firstFramePresented:
                    countLock.lock()
                    firstFramePresentedCount += 1
                    countLock.unlock()
                    initialFirstFrameSem.signal()
                case .foregroundResumed:
                    fgResumedSem.signal()
                case .foregroundFirstFramePresented:
                    countLock.lock()
                    foregroundFirstFrameCount += 1
                    countLock.unlock()
                    fgFirstFrameSem.signal()
                default:
                    break
                }
            }
        }

        // Start via model.connect() so model.attemptId matches the player's attempt.
        model.address = "192.168.1.50"
        model.rikeyHex = String(repeating: "ab", count: 16)
        model.rikeyIdText = "1202"
        model.connect()
        waitSemaphoreDrivingMainRunLoop(connectedSem, timeout: 2.0)

        backend.lock.lock()
        let tok = backend.lastToken
        let cb = try XCTUnwrap(backend.lastCallbacks)
        backend.lock.unlock()

        for unit in framesInitial {
            _ = cb.onSubmitDecodeUnit(tok, unit)
        }
        waitSemaphoreDrivingMainRunLoop(initialFirstFrameSem, timeout: 4.0)

        let originalFirstPresentMs = try XCTUnwrap(model.firstPresentElapsedMs)
        XCTAssertEqual(model.statusText, "播放中")

        // Background -> foreground transitions status to waiting for keyframe.
        model.handleDidEnterBackground()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(model.statusText, "后台已挂起")

        model.handleWillEnterForeground()
        waitSemaphoreDrivingMainRunLoop(fgResumedSem, timeout: 2.0)
        XCTAssertEqual(model.statusText, "前台恢复，等待关键帧...")

        // Present post-resume keyframe -> UI must return to "播放中" without altering original metric.
        for unit in framesResumed {
            _ = cb.onSubmitDecodeUnit(tok, unit)
        }
        waitSemaphoreDrivingMainRunLoop(fgFirstFrameSem, timeout: 4.0)

        XCTAssertEqual(model.statusText, "播放中")
        XCTAssertEqual(model.firstPresentElapsedMs, originalFirstPresentMs)

        countLock.lock()
        XCTAssertEqual(firstFramePresentedCount, 1, "Original firstFramePresented must fire only once per session")
        XCTAssertEqual(foregroundFirstFrameCount, 1)
        countLock.unlock()

        withExtendedLifetime(hostLayer) {
            player.stopAndWait()
        }
        XCTAssertTrue(player.resourceDiagnostics.isCleanlyReleased)
    }

    // MARK: - Helpers

    private func waitSemaphoreDrivingMainRunLoop(_ semaphore: DispatchSemaphore, timeout: TimeInterval) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if semaphore.wait(timeout: .now()) == .success {
                return
            }
            RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.005))
        }
        XCTFail("Timed out waiting for semaphore while driving RunLoop.main")
    }

    private func makeRealOpusStereoPacket() throws -> Data {
        var buffer = [UInt8](repeating: 0, count: 1500)
        let len = buffer.withUnsafeMutableBufferPointer { dst in
            fl_opus_test_encode_stereo_sine(48_000, 240, 440.0, dst.baseAddress, Int32(dst.count))
        }
        XCTAssertGreaterThan(len, 0)
        return Data(buffer.prefix(Int(len)))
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
                memset(y, Int32(60 + i * 25), CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0) * height)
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
