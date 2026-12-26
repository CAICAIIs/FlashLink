// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import CoreMedia
import CoreVideo
import Darwin
import FlashLinkApplePlayer
import Foundation
import XCTest

private final class LockedBox<Value>: @unchecked Sendable {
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

final class AppleClientCoreSessionTests: XCTestCase {
    // MARK: - Deterministic test doubles

    private final class FakeClock: MonotonicClock, @unchecked Sendable {
        private let lock = NSLock()
        private var currentNs: UInt64

        init(startMs: UInt64 = 0) {
            self.currentNs = startMs * 1_000_000
        }

        func nowNanoseconds() -> UInt64 {
            lock.lock()
            defer { lock.unlock() }
            return currentNs
        }

        var nowMs: Int64 {
            Int64(nowNanoseconds() / 1_000_000)
        }

        func set(ms: UInt64) {
            lock.lock()
            currentNs = ms * 1_000_000
            lock.unlock()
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
        var lastToken: UInt64 = 0
        var lastCallbacks: StreamingCoreCallbacks?
        var stopCalls = 0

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

        func interruptConnection() {}
        func stopConnection() {
            lock.lock()
            stopCalls += 1
            lock.unlock()
        }
        func detachCallbacks(token: UInt64) {}
        func requestIdrFrame() {}
        func stageName(for stage: Int32) -> String { "stage_\(stage)" }
    }

    private final class MockDecoder: AppleVideoDecoding, @unchecked Sendable {
        let lock = NSLock()
        var callbacks: VideoDecoderCallbacks?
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
            return handler?(unit, cb) ?? .ok
        }

        func shutdown() {}
    }

    private final class MockPresenter: AppleVideoPresenting, @unchecked Sendable {
        let lock = NSLock()
        var autoPresent = true
        var pendingPresent: (@Sendable () -> Void)?

        func beginSession(token: UInt64) {
            lock.lock()
            pendingPresent = nil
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
                pendingPresent = { onPresented(frame.width, frame.height) }
            }
            lock.unlock()
            if immediate {
                onPresented(frame.width, frame.height)
            }
            return true
        }

        func triggerPresent() {
            lock.lock()
            let cb = pendingPresent
            pendingPresent = nil
            lock.unlock()
            cb?()
        }

        func resetForFormatChange(sessionToken: UInt64, generation: UInt64) {}
        func flushAndClear(sessionToken: UInt64?) {
            lock.lock()
            pendingPresent = nil
            lock.unlock()
        }
    }

    private static func makeDecodedFrame(sessionToken: UInt64 = 1) -> DecodedVideoFrame {
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(kCFAllocatorDefault, 1920, 1080, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, nil, &pb)
        return DecodedVideoFrame(
            pixelBuffer: pb!,
            presentationTimeStamp: CMTime(value: 0, timescale: 1000),
            width: 1920,
            height: 1080,
            sessionToken: sessionToken,
            formatGeneration: 1,
            isKeyFrame: true,
            hardwareAccelerated: true
        )
    }

    private func makeParams(attemptId: UInt64, address: String = "192.168.1.42") -> AppleStreamLaunchParameters {
        AppleStreamLaunchParameters(
            attemptId: attemptId,
            address: address,
            remoteInputAesKey: Data(repeating: 0x33, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: UInt32(truncatingIfNeeded: attemptId))
        )
    }

    // MARK: - Unified Rust client core tests

    func testRustClientCoreABIVersionsAndSharedHelpers() throws {
        XCTAssertEqual(AppleRustClientCore.abiVersion, 1)
        XCTAssertEqual(AppleRustClientCore.sessionABIVersion, 1)
        XCTAssertTrue(fl_core_abi_self_check())

        let der = Data("flashlink-apple-certificate-der".utf8)
        let fingerprint = try XCTUnwrap(AppleRustClientCore.certificateFingerprint(der: der))
        XCTAssertEqual(fingerprint.count, 64)
        XCTAssertTrue(AppleRustClientCore.verifyCertificate(expectedHostId: fingerprint, der: der))
        XCTAssertFalse(AppleRustClientCore.verifyCertificate(expectedHostId: fingerprint, der: Data("tampered".utf8)))

        let confirmation = try XCTUnwrap(AppleRustClientCore.confirmationCode(hostId: fingerprint, pin: "7391"))
        XCTAssertTrue(confirmation.hasSuffix(" 7391"))
        XCTAssertEqual(confirmation.count, 19)
        XCTAssertNil(AppleRustClientCore.confirmationCode(hostId: fingerprint, pin: "123"))

        let packet = Data("FLASHLINK_HOST/1 nonce99 47989 \(fingerprint) Studio Windows\n".utf8)
        let host = try XCTUnwrap(
            AppleRustClientCore.parseDiscovery(packet: packet, nonce: "nonce99", sourceIPv4Address: "192.168.10.25")
        )
        XCTAssertEqual(host.id, fingerprint)
        XCTAssertEqual(host.name, "Studio Windows")
        XCTAssertEqual(host.address, "192.168.10.25")
        XCTAssertEqual(host.port, 47989)
        XCTAssertEqual(host.endpoint, "192.168.10.25:47989")

        XCTAssertNil(
            AppleRustClientCore.parseDiscovery(
                packet: packet,
                nonce: "wrong-nonce",
                sourceIPv4Address: "192.168.10.25"
            )
        )
        XCTAssertNil(
            AppleRustClientCore.parseDiscovery(
                packet: packet,
                nonce: "nonce99",
                sourceIPv4Address: "192.168.10.25",
                expectedHostId: String(repeating: "0", count: 64)
            )
        )

        XCTAssertEqual(AppleRustClientCore.peerStatus(sameDevice: true, paired: true), .ok)
        XCTAssertEqual(AppleRustClientCore.peerStatus(sameDevice: true, paired: false), .revoked)
        XCTAssertEqual(AppleRustClientCore.peerStatus(sameDevice: false, paired: true), .identityError)
        XCTAssertEqual(AppleRustClientCore.verifyPeer(expectedUUID: "host-a", actualUUID: "host-a", paired: true), .ok)
        XCTAssertEqual(AppleRustClientCore.verifyPeer(expectedUUID: "host-a", actualUUID: "host-b", paired: true), .identityError)
        XCTAssertEqual(AppleRustClientCore.verifyPeer(expectedUUID: "host-a", actualUUID: "host-a", paired: false), .revoked)

        let apps = [
            AppleHostApp(id: 7, name: "Big Picture"),
            AppleHostApp(id: 99, name: "Desktop"),
        ]
        XCTAssertEqual(AppleRustClientCore.selectDesktop(runningAppId: 0, apps: apps), .launch(appId: 99))
        XCTAssertEqual(AppleRustClientCore.selectDesktop(runningAppId: 99, apps: apps), .resume(appId: 99))
        XCTAssertEqual(AppleRustClientCore.selectDesktop(runningAppId: 7, apps: apps), .busy)
        XCTAssertEqual(AppleRustClientCore.selectDesktop(runningAppId: 0, apps: [AppleHostApp(id: 7, name: "Game")]), .missing)

        XCTAssertEqual(AppleRustClientCore.normalizePairCode(" ab23-cd45 "), "AB23CD45")
        XCTAssertEqual(AppleRustClientCore.formatPairCode("ab23 cd45"), "AB23-CD45")
        XCTAssertNil(AppleRustClientCore.normalizePairCode("0000-1111"))

        XCTAssertEqual(
            AppleRustClientCore.bridgeProbeDecision(savedUUID: nil, actualUUID: "u1", paired: true),
            .restore
        )
        XCTAssertEqual(
            AppleRustClientCore.bridgeProbeDecision(savedUUID: nil, actualUUID: "u1", paired: false),
            .authorize
        )
        XCTAssertEqual(
            AppleRustClientCore.bridgeProbeDecision(savedUUID: "u1", actualUUID: "u2", paired: true),
            .identityError
        )
        XCTAssertEqual(
            AppleRustClientCore.bridgeProbeDecision(savedUUID: "u1", actualUUID: "u1", paired: false),
            .revoked
        )
        XCTAssertEqual(
            AppleRustClientCore.bridgeProbeDecision(savedUUID: nil, actualUUID: nil, paired: false, failureKind: .identity),
            .identityError
        )

        XCTAssertEqual(AppleRustClientCore.registrationRetryDelayMs(justPaired: true, httpStatus: 404, elapsedMs: 500), 400)
        XCTAssertEqual(AppleRustClientCore.registrationRetryDelayMs(justPaired: true, httpStatus: 404, elapsedMs: 2_500), 1_500)
        XCTAssertNil(AppleRustClientCore.registrationRetryDelayMs(justPaired: true, httpStatus: 404, elapsedMs: 30_000))
        XCTAssertNil(AppleRustClientCore.registrationRetryDelayMs(justPaired: false, httpStatus: 404, elapsedMs: 500))

        XCTAssertLessThan(
            AppleRustClientCore.addressPriority(onLink: true, recent: true, manual: false, privateIPv4: true),
            AppleRustClientCore.addressPriority(onLink: false, recent: true, manual: false, privateIPv4: false)
        )
        XCTAssertLessThan(
            AppleRustClientCore.addressPriority(onLink: false, recent: true, manual: false, privateIPv4: false),
            AppleRustClientCore.addressPriority(onLink: false, recent: true, manual: false, privateIPv4: true)
        )
        XCTAssertTrue(AppleRustClientCore.tryAddresses(bridgeOnly: false, relayOnly: false))
        XCTAssertFalse(AppleRustClientCore.tryAddresses(bridgeOnly: true, relayOnly: false))
        XCTAssertFalse(AppleRustClientCore.tryAddresses(bridgeOnly: false, relayOnly: true))
        XCTAssertEqual(AppleRustClientCore.retryDelayMs(step: 0, remainingMs: 15_000, immediate: false), 750)
        XCTAssertEqual(AppleRustClientCore.retryDelayMs(step: 0, remainingMs: 15_000, immediate: true), 0)
        XCTAssertNil(AppleRustClientCore.retryDelayMs(step: 0, remainingMs: 750, immediate: false))
    }

    func testSingleSeatAndOneTimeWanPairCodeLifecycle() throws {
        XCTAssertEqual(AppleClientSession.currentSeatPhase, .idle)

        // Malformed pair code must not claim the seat.
        XCTAssertThrowsError(try AppleClientSession.beginPairCode(rawCode: "INVALID0")) { error in
            XCTAssertEqual(error as? AppleClientBeginError, .invalidPairCode)
        }
        XCTAssertEqual(AppleClientSession.currentSeatPhase, .idle)

        // 1. Pre-commit failure forces entering a new code and blocks manual retry.
        do {
            let session = try AppleClientSession.beginPairCode(rawCode: "ab23-cd45")
            defer { session.releaseSeat() }
            XCTAssertEqual(AppleClientSession.currentSeatPhase, .launching)

            // Process-wide single seat rejects concurrent second session.
            XCTAssertThrowsError(try AppleClientSession(host: "192.168.1.50")) { error in
                XCTAssertEqual(error as? AppleClientBeginError, .busy)
            }

            guard case let .prepared(a1) = session.prepare(previousAttempt: 0, mode: .connect, nowMs: 10) else {
                return XCTFail("expected initial prepare")
            }
            XCTAssertEqual(session.redeemPairCode(attempt: a1), "AB23CD45")
            XCTAssertNil(session.redeemPairCode(attempt: a1), "one-time pair code must be redeemed at most once")
            XCTAssertTrue(session.authorizing(attempt: a1))
            XCTAssertEqual(
                session.preparationFailed(attempt: a1, nowMs: 100, kind: .pairingTimeout),
                .stop
            )

            let snap = try XCTUnwrap(session.snapshot(attempt: a1))
            XCTAssertEqual(snap.phase, .finished)
            XCTAssertEqual(snap.failure, .pairingTimeout)
            XCTAssertTrue(snap.needsPairCode)
            XCTAssertFalse(snap.canRetry)
            XCTAssertEqual(session.prepare(previousAttempt: a1, mode: .retry, nowMs: 110), .ignored)
        }

        XCTAssertEqual(AppleClientSession.currentSeatPhase, .idle)

        // 2. Post-commit persists paired host ID/name and unlocks normal retry.
        do {
            let session = try AppleClientSession.beginPairCode(rawCode: "ef67-gh89")
            defer { session.releaseSeat() }

            guard case let .prepared(b1) = session.prepare(previousAttempt: 0, mode: .connect, nowMs: 200) else {
                return XCTFail("expected prepare")
            }
            XCTAssertEqual(session.redeemPairCode(attempt: b1), "EF67GH89")
            XCTAssertTrue(session.authorizing(attempt: b1))

            let hostId = String(repeating: "f", count: 64)
            XCTAssertTrue(session.commitPairing(attempt: b1, hostId: hostId, hostName: "Living Room PC"))
            XCTAssertEqual(session.committedHostId(), hostId)
            XCTAssertEqual(session.committedHostName(), "Living Room PC")

            XCTAssertEqual(session.preparationFailed(attempt: b1, nowMs: 250, kind: .transport), .stop)
            let snap = try XCTUnwrap(session.snapshot(attempt: b1))
            XCTAssertFalse(snap.needsPairCode)
            XCTAssertTrue(snap.canRetry)

            guard case let .prepared(b2) = session.prepare(previousAttempt: b1, mode: .retry, nowMs: 260) else {
                return XCTFail("expected manual retry after pairing commit")
            }
            XCTAssertGreaterThan(b2, b1)
            XCTAssertEqual(session.cancel(attempt: b2, nowMs: 270), .stop)
        }

        XCTAssertEqual(AppleClientSession.currentSeatPhase, .idle)
    }

    // MARK: - AppleStreamPlayer <-> Rust lifecycle::Session adapter tests

    func testPlayerAdapterCommitsRouteOnlyOnFirstFramePresented() throws {
        let clock = FakeClock(startMs: 100)
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        presenter.autoPresent = false
        let player = AppleStreamPlayer(
            backend: backend,
            decoder: decoder,
            presenter: presenter,
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            clock: clock,
            sessionGate: ProcessStreamingSessionGate()
        )
        let adapter = ApplePlayerSessionAdapter(player: player, clock: clock)
        let session = try AppleClientSession(host: "192.168.1.42")
        defer { session.releaseSeat() }

        guard case let .prepared(attempt) = session.prepare(previousAttempt: 0, mode: .connect, nowMs: clock.nowMs) else {
            return XCTFail("expected prepare")
        }

        let connectedExp = expectation(description: "rust connected")
        let enqueuedExp = expectation(description: "frame enqueued")
        let committedExp = expectation(description: "rust route committed")
        let finishedExp = expectation(description: "rust attempt finished")
        let finalAction = LockedBox<AppleSessionAction?>(nil)

        adapter.setPlayerEventObserver { event in
            if case .firstFrameEnqueued = event {
                enqueuedExp.fulfill()
            }
        }
        adapter.setUpdateHandler { update in
            switch update {
            case .playerConnected:
                connectedExp.fulfill()
            case .routeCommitted:
                committedExp.fulfill()
            case let .attemptFinished(_, action, _, _):
                finalAction.withLock { $0 = action }
                finishedExp.fulfill()
            default:
                break
            }
        }

        _ = try adapter.startPlayback(
            session: session,
            attempt: attempt,
            route: .publicAddress,
            selectedPath: "public",
            nowMs: clock.nowMs
        ) { token in
            self.makeParams(attemptId: token)
        }
        wait(for: [connectedExp], timeout: 2.0)

        let waitingSnap = try XCTUnwrap(session.snapshot(attempt: attempt))
        XCTAssertEqual(waitingSnap.phase, .waitingForFrame)
        XCTAssertEqual(waitingSnap.link, AppleSessionLink(path: .publicAddress, carrier: .native))

        decoder.submitHandler = { _, cb in
            clock.advance(ms: 20)
            cb?.onFrameDecoded(Self.makeDecodedFrame())
            return .ok
        }

        backend.lock.lock()
        let tok = backend.lastToken
        let cb = backend.lastCallbacks
        backend.lock.unlock()

        _ = cb?.onSubmitDecodeUnit(tok, EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: Data([0x00])))
        wait(for: [enqueuedExp], timeout: 2.0)

        // Decoded and enqueued ONLY: Rust MUST stay in .waitingForFrame (never commit early!).
        XCTAssertEqual(session.snapshot(attempt: attempt)?.phase, .waitingForFrame)

        // On-screen presentation commits the route in Rust.
        clock.advance(ms: 10)
        presenter.triggerPresent()
        wait(for: [committedExp], timeout: 2.0)
        XCTAssertEqual(session.snapshot(attempt: attempt)?.phase, .playing)

        // Background suspend + foreground resume must NOT double-commit or alter phase.
        player.handleDidEnterBackground()
        player.handleWillEnterForeground()
        XCTAssertEqual(session.snapshot(attempt: attempt)?.phase, .playing)

        adapter.stopActivePlaybackAndWait()
        wait(for: [finishedExp], timeout: 2.0)
        XCTAssertEqual(finalAction.withLock { $0 }, .stop)
        let doneSnap = try XCTUnwrap(session.snapshot(attempt: attempt))
        XCTAssertEqual(doneSnap.phase, .finished)
        XCTAssertNil(doneSnap.failure)
    }

    func testPlayerAdapterLocalDecodeFailureSuppressesNetworkFallback() throws {
        let clock = FakeClock(startMs: 50)
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let player = AppleStreamPlayer(
            backend: backend,
            decoder: decoder,
            presenter: MockPresenter(),
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            clock: clock,
            sessionGate: ProcessStreamingSessionGate()
        )
        let adapter = ApplePlayerSessionAdapter(player: player, clock: clock)
        let session = try AppleClientSession(host: "203.0.113.10")
        defer { session.releaseSeat() }

        guard case let .prepared(attempt) = session.prepare(previousAttempt: 0, mode: .connect, nowMs: clock.nowMs) else {
            return XCTFail("expected prepare")
        }

        let connectedExp = expectation(description: "connected")
        let finishedExp = expectation(description: "finished")
        let observed = LockedBox<(event: AppleSessionPlayerEvent?, finalAction: AppleSessionAction?)>((nil, nil))

        adapter.setUpdateHandler { update in
            switch update {
            case .playerConnected:
                connectedExp.fulfill()
            case let .playerFailureRecorded(_, event, _, _, _):
                observed.withLock { $0.event = event }
            case let .attemptFinished(_, action, _, _):
                observed.withLock { $0.finalAction = action }
                finishedExp.fulfill()
            default:
                break
            }
        }

        decoder.submitHandler = { _, cb in
            cb?.onDecodeFailure(true, -12909, "mock VideoToolbox failure")
            return .needIDR
        }

        _ = try adapter.startPlayback(
            session: session,
            attempt: attempt,
            route: .publicAddress,
            selectedPath: "public",
            relayAvailable: true,
            nowMs: clock.nowMs
        ) { token in
            self.makeParams(attemptId: token, address: "203.0.113.10")
        }
        wait(for: [connectedExp], timeout: 2.0)

        backend.lock.lock()
        let tok = backend.lastToken
        let cb = backend.lastCallbacks
        backend.lock.unlock()

        _ = cb?.onSubmitDecodeUnit(tok, EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: Data([0x01])))
        wait(for: [finishedExp], timeout: 2.0)
        player.waitUntilStopped()

        let result = observed.withLock { $0 }
        XCTAssertEqual(result.event, .playerError)
        XCTAssertEqual(result.finalAction, .stop, "Local decode failure must NEVER trigger bridge/relay fallback")

        let snap = try XCTUnwrap(session.snapshot(attempt: attempt))
        XCTAssertEqual(snap.phase, .finished)
        XCTAssertEqual(snap.failure, .player)
        XCTAssertTrue(snap.canRetry)
    }

    func testPlayerAdapterFallbackChainAndPostFrameRecoveryBudget() throws {
        let clock = FakeClock(startMs: 0)
        let backend = MockStreamingBackend()
        let decoder = MockDecoder()
        let presenter = MockPresenter()
        let player = AppleStreamPlayer(
            backend: backend,
            decoder: decoder,
            presenter: presenter,
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            clock: clock,
            sessionGate: ProcessStreamingSessionGate()
        )
        let adapter = ApplePlayerSessionAdapter(player: player, clock: clock)
        let session = try AppleClientSession(host: "203.0.113.10")
        defer { session.releaseSeat() }

        // Attempt 1: Public direct fails with NO_VIDEO_TRAFFIC before first frame -> TRY_BRIDGE after stop.
        guard case let .prepared(a1) = session.prepare(previousAttempt: 0, mode: .connect, nowMs: clock.nowMs) else {
            return XCTFail("expected a1")
        }

        let connected1 = expectation(description: "a1 connected")
        let finished1 = expectation(description: "a1 finished")
        let action1 = LockedBox<AppleSessionAction?>(nil)
        adapter.setUpdateHandler { update in
            switch update {
            case .playerConnected: connected1.fulfill()
            case let .attemptFinished(_, action, _, _):
                action1.withLock { $0 = action }
                finished1.fulfill()
            default: break
            }
        }

        _ = try adapter.startPlayback(
            session: session,
            attempt: a1,
            route: .publicAddress,
            selectedPath: "public",
            relayAvailable: false,
            nowMs: clock.nowMs
        ) { self.makeParams(attemptId: $0, address: "203.0.113.10") }
        wait(for: [connected1], timeout: 2.0)

        clock.advance(ms: 20)
        backend.lock.lock()
        let tok1 = backend.lastToken
        let cb1 = backend.lastCallbacks
        backend.lock.unlock()
        cb1?.onConnectionTerminated(tok1, FL_ML_ERROR_NO_VIDEO_TRAFFIC, false)
        wait(for: [finished1], timeout: 2.0)
        player.waitUntilStopped()
        XCTAssertEqual(action1.withLock { $0 }, .tryBridge)
        XCTAssertEqual(session.snapshot(attempt: a1)?.phase, .switching(.bridge))

        // Attempt 2: Bridge ICE plays first frame, then loses control stream -> 65s recovery window.
        clock.set(ms: 100)
        guard case let .prepared(a2) = session.prepare(previousAttempt: a1, mode: .retryDue, nowMs: clock.nowMs) else {
            return XCTFail("expected a2")
        }
        XCTAssertFalse(session.authorizing(attempt: a2), "Fallback attempt must never re-enter authorization")

        let connected2 = expectation(description: "a2 connected")
        let committed2 = expectation(description: "a2 committed")
        let finished2 = expectation(description: "a2 finished")
        let action2 = LockedBox<AppleSessionAction?>(nil)
        adapter.setUpdateHandler { update in
            switch update {
            case .playerConnected: connected2.fulfill()
            case .routeCommitted: committed2.fulfill()
            case let .attemptFinished(_, action, _, _):
                action2.withLock { $0 = action }
                finished2.fulfill()
            default: break
            }
        }
        decoder.submitHandler = { _, cb in
            cb?.onFrameDecoded(Self.makeDecodedFrame())
            return .ok
        }

        _ = try adapter.startPlayback(
            session: session,
            attempt: a2,
            route: .bridge,
            selectedPath: "ice_direct",
            relayAvailable: true,
            immediateRelay: true,
            nowMs: clock.nowMs
        ) { self.makeParams(attemptId: $0, address: "127.0.0.1") }
        wait(for: [connected2], timeout: 2.0)

        // Late stale callbacks from attempt 1 must never disturb attempt 2 or Rust state.
        cb1?.onConnectionTerminated(tok1, FL_ML_ERROR_NO_VIDEO_TRAFFIC, true)
        XCTAssertEqual(session.snapshot(attempt: a2)?.phase, .waitingForFrame)

        backend.lock.lock()
        let tok2 = backend.lastToken
        let cb2 = backend.lastCallbacks
        backend.lock.unlock()

        _ = cb2?.onSubmitDecodeUnit(tok2, EncodedVideoUnit(frameNumber: 1, isKeyFrame: true, presentationTimeMs: 0, annexBData: Data([0x00])))
        wait(for: [committed2], timeout: 2.0)
        XCTAssertEqual(session.snapshot(attempt: a2)?.phase, .playing)
        XCTAssertEqual(session.snapshot(attempt: a2)?.link, AppleSessionLink(path: .iceDirect, carrier: .quicV2))

        // Control stream lost at t = 1_000 ms -> 65_000 ms bridge recovery deadline = 66_000 ms.
        clock.set(ms: 1_000)
        cb2?.onConnectionTerminated(tok2, ECONNRESET, true)
        wait(for: [finished2], timeout: 2.0)
        player.waitUntilStopped()

        XCTAssertEqual(action2.withLock { $0 }, .recover(deadlineMs: 66_000))
        let backoffSnap = try XCTUnwrap(session.snapshot(attempt: a2))
        XCTAssertEqual(backoffSnap.phase, .backoff)
        XCTAssertEqual(backoffSnap.deadlineMs, 66_000)
        XCTAssertEqual(backoffSnap.retryDelayMs(at: 1_000), 0)
        XCTAssertNil(backoffSnap.link)

        // Attempt 3: Recovery expires inside player before first frame arrives -> stops player and finishes expired.
        guard case let .prepared(a3) = session.prepare(previousAttempt: a2, mode: .retryDue, nowMs: 1_000) else {
            return XCTFail("expected a3")
        }
        let connected3 = expectation(description: "a3 connected")
        let expired3 = expectation(description: "a3 expired in player")
        let finished3 = expectation(description: "a3 finished")
        let action3 = LockedBox<AppleSessionAction?>(nil)
        adapter.setUpdateHandler { update in
            switch update {
            case .playerConnected: connected3.fulfill()
            case .recoveryExpiredInPlayer: expired3.fulfill()
            case let .attemptFinished(_, action, _, _):
                action3.withLock { $0 = action }
                finished3.fulfill()
            default: break
            }
        }
        _ = try adapter.startPlayback(
            session: session,
            attempt: a3,
            route: .bridge,
            selectedPath: "personal_turn",
            nowMs: 1_000
        ) { self.makeParams(attemptId: $0, address: "127.0.0.1") }
        wait(for: [connected3], timeout: 2.0)

        clock.set(ms: 66_000)
        XCTAssertEqual(adapter.notifyPlayerRecoveryTimeout(nowMs: 66_000), .expired)
        wait(for: [expired3, finished3], timeout: 2.0)
        player.waitUntilStopped()
        XCTAssertEqual(action3.withLock { $0 }, .expired)
        XCTAssertEqual(session.snapshot(attempt: a3)?.failure, .expired)
    }

    func testFailureClassificationMatchesWindowsAndAndroidRules() {
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .remoteGracefulTermination, message: "")),
            .userClosed
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .firstFrameDecodeFailed(osStatus: -12909), message: "")),
            .playerError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .localDecodeFailed(osStatus: -12911), message: "")),
            .playerError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .connectionFailed(stage: "RTSP", errorCode: ECONNREFUSED, isTransportError: true), message: "")),
            .networkError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .connectionFailed(stage: "RTSP", errorCode: 401, isTransportError: false), message: "")),
            .playerError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .noVideoTraffic(errorCode: FL_ML_ERROR_NO_VIDEO_TRAFFIC), message: "")),
            .networkError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .noCompleteVideoFrame(errorCode: FL_ML_ERROR_NO_VIDEO_FRAME), message: "")),
            .networkError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .streamInterrupted(errorCode: ECONNRESET, controlStreamLost: true), message: "")),
            .networkError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .streamInterrupted(errorCode: -1, controlStreamLost: true), message: "")),
            .networkError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .streamInterrupted(errorCode: ENOMEM, controlStreamLost: true), message: "")),
            .playerError
        )
        XCTAssertEqual(
            ApplePlayerSessionAdapter.classifyFailure(PlayerFailure(category: .streamInterrupted(errorCode: FL_ML_ERROR_UNEXPECTED_EARLY_TERM, controlStreamLost: false), message: "")),
            .playerError
        )
    }
}
