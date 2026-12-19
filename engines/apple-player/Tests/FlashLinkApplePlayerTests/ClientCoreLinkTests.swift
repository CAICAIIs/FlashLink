// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
@testable import FlashLinkApplePlayer
import Foundation
import XCTest

final class ClientCoreLinkTests: XCTestCase {
    func testClientCoreBridgeABISelfCheckAndStageNames() {
        XCTAssertTrue(fl_core_abi_self_check())

        let rtspStage = String(cString: fl_core_get_stage_name(FL_STAGE_RTSP_HANDSHAKE))
        XCTAssertFalse(rtspStage.isEmpty)
        XCTAssertTrue(rtspStage.lowercased().contains("rtsp"))

        let videoStage = String(cString: fl_core_get_stage_name(FL_STAGE_VIDEO_STREAM_START))
        XCTAssertFalse(videoStage.isEmpty)
        XCTAssertNotEqual(videoStage, "unknown")
    }

    func testDefaultAppVersionMatchesSunshineEncryptionDetection() {
        let key = Data(repeating: 0x11, count: 16)
        let iv = AppleStreamLaunchParameters.makeAesIv(rikeyId: 1)
        let params = AppleStreamLaunchParameters(
            attemptId: 1,
            address: "192.168.1.50",
            remoteInputAesKey: key,
            remoteInputAesIv: iv
        )
        XCTAssertEqual(params.appVersion, "7.1.431.-1")
        let parts = params.appVersion.split(separator: ".").compactMap { Int($0) }
        XCTAssertEqual(parts.count, 4)
        XCTAssertLessThan(parts[3], 0, "4th version quad must be negative for Sunshine video encryption negotiation")
    }

    func testLaunchParametersHexKeyAndIvEncoding() throws {
        let key = try XCTUnwrap(AppleStreamLaunchParameters.decodeHex16("00112233445566778899aabbccddeeff"))
        XCTAssertEqual(key.count, 16)
        XCTAssertEqual(key.first, 0x00)
        XCTAssertEqual(key.last, 0xFF)

        XCTAssertNil(AppleStreamLaunchParameters.decodeHex16("short"))
        XCTAssertNil(AppleStreamLaunchParameters.decodeHex16("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"))

        let iv = AppleStreamLaunchParameters.makeAesIv(rikeyId: 0x12345678)
        XCTAssertEqual(iv.count, 16)
        XCTAssertEqual([UInt8](iv.prefix(4)), [0x12, 0x34, 0x56, 0x78])
        XCTAssertEqual([UInt8](iv.dropFirst(4)), [UInt8](repeating: 0, count: 12))

        let valid = AppleStreamLaunchParameters(
            attemptId: 42,
            address: "192.168.1.50",
            remoteInputAesKey: key,
            remoteInputAesIv: iv
        )
        XCTAssertNoThrow(try valid.validate())
        XCTAssertEqual(valid.packetSize, 1392)
        XCTAssertEqual(valid.streamingMode, .auto)

        let loopback = AppleStreamLaunchParameters(
            attemptId: 43,
            address: "127.0.0.1",
            remoteInputAesKey: key,
            remoteInputAesIv: iv
        )
        XCTAssertEqual(loopback.packetSize, 1024)
        XCTAssertEqual(loopback.streamingMode, .remote)
    }

    func testLaunchParametersValidationRejectsInvalidInputs() {
        let validKey = Data(repeating: 0xAB, count: 16)
        let validIv = Data(repeating: 0x00, count: 16)

        var bad = AppleStreamLaunchParameters(attemptId: 0, address: "10.0.0.2", remoteInputAesKey: validKey, remoteInputAesIv: validIv)
        XCTAssertThrowsError(try bad.validate())

        bad.attemptId = 1
        bad.address = "   "
        XCTAssertThrowsError(try bad.validate())

        bad.address = "10.0.0.2"
        bad.remoteInputAesKey = Data([1, 2, 3])
        XCTAssertThrowsError(try bad.validate())
    }

    /// Regression test for P1-3: detaching callbacks concurrently after `snapshot_bridge()`
    /// must keep the in-flight callback context alive until the callback returns, and release it
    /// immediately afterward with zero UAF and zero leaks.
    func testInFlightBridgeCallbackSurvivesConcurrentDetach() {
        final class Tracker: @unchecked Sendable {
            let lock = NSLock()
            var callbackInvoked = false
            var observedStage: Int32 = -1
            var deinitCount = 0
        }

        final class ProbeContext: @unchecked Sendable {
            let tracker: Tracker
            init(tracker: Tracker) { self.tracker = tracker }
            deinit {
                tracker.lock.lock()
                tracker.deinitCount += 1
                tracker.lock.unlock()
            }
        }

        final class Barrier: @unchecked Sendable {
            let snapshotTaken = DispatchSemaphore(value: 0)
            let allowResume = DispatchSemaphore(value: 0)
        }

        let tracker = Tracker()
        let barrier = Barrier()
        let token: UInt64 = 9001

        do {
            let ctxObj = ProbeContext(tracker: tracker)
            var callbacks = FLCoreCallbacks()
            callbacks.context = Unmanaged.passRetained(ctxObj).toOpaque()
            callbacks.retain_context = { ptr in
                guard let ptr else { return }
                _ = Unmanaged<ProbeContext>.fromOpaque(ptr).retain()
            }
            callbacks.release_context = { ptr in
                guard let ptr else { return }
                Unmanaged<ProbeContext>.fromOpaque(ptr).release()
            }
            callbacks.stage_starting = { ptr, _, stage in
                guard let ptr else { return }
                let box = Unmanaged<ProbeContext>.fromOpaque(ptr).takeUnretainedValue()
                box.tracker.lock.lock()
                box.tracker.callbackInvoked = true
                box.tracker.observedStage = stage
                box.tracker.lock.unlock()
            }
            fl_core_test_register_callbacks(token, &callbacks)
        }

        let workerDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            let hookCtx = Unmanaged.passUnretained(barrier).toOpaque()
            fl_core_test_dispatch_stage_starting_with_hook(
                FL_STAGE_RTSP_HANDSHAKE,
                { raw in
                    guard let raw else { return }
                    let b = Unmanaged<Barrier>.fromOpaque(raw).takeUnretainedValue()
                    b.snapshotTaken.signal()
                    b.allowResume.wait()
                },
                hookCtx
            )
            workerDone.signal()
        }

        // Wait until the worker holds a post-snapshot reference outside g_bridge_mutex.
        XCTAssertEqual(barrier.snapshotTaken.wait(timeout: .now() + 2), .success)

        // Concurrently detach callbacks while the in-flight callback is suspended at the barrier.
        fl_core_detach_callbacks(token)

        // Context must STILL be alive because the in-flight snapshot retained it.
        tracker.lock.lock()
        XCTAssertEqual(tracker.deinitCount, 0)
        tracker.lock.unlock()

        // Resume the in-flight callback; it must safely access ProbeContext and then release it.
        barrier.allowResume.signal()
        XCTAssertEqual(workerDone.wait(timeout: .now() + 2), .success)

        tracker.lock.lock()
        XCTAssertTrue(tracker.callbackInvoked)
        XCTAssertEqual(tracker.observedStage, FL_STAGE_RTSP_HANDSHAKE)
        XCTAssertEqual(tracker.deinitCount, 1)
        tracker.lock.unlock()
    }

    /// Regression test (PR #170 P2): verifies C callback bridge diagnostics distinguish unobserved
    /// mock backends from real C-bridge backends, observe active slot -> empty slot with in-flight
    /// callback == 1 -> verified zero after callback exits, and isolate per-backend token ownership.
    func testCallbackBridgeDiagnosticsDistinguishesUnobservedInFlightAndVerifiedZero() {
        final class Barrier: @unchecked Sendable {
            let snapshotTaken = DispatchSemaphore(value: 0)
            let allowResume = DispatchSemaphore(value: 0)
        }

        // 1. Mock backend without C bridge reports `.unobserved`.
        final class UnobservedMockBackend: StreamingCoreBackend, @unchecked Sendable {
            func startConnection(token: UInt64, params: AppleStreamLaunchParameters, callbacks: StreamingCoreCallbacks) -> Int32 { -1 }
            func interruptConnection() {}
            func stopConnection() {}
            func detachCallbacks(token: UInt64) {}
            func requestIdrFrame() {}
            func stageName(for stage: Int32) -> String { "mock" }
        }
        let mockPlayer = AppleStreamPlayer(
            backend: UnobservedMockBackend(),
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            sessionGate: ProcessStreamingSessionGate()
        )
        XCTAssertEqual(mockPlayer.resourceDiagnostics.callbackBridgeStatus, .unobserved)
        XCTAssertFalse(mockPlayer.resourceDiagnostics.callbackBridgeStatus.isVerifiedZero)

        // 2. Real ClientCoreStreamingBackend A holds slot and an in-flight snapshot across detach.
        let backendA = ClientCoreStreamingBackend()
        let backendB = ClientCoreStreamingBackend()
        let playerA = AppleStreamPlayer(
            backend: backendA,
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            sessionGate: ProcessStreamingSessionGate()
        )

        let tokenA: UInt64 = 99_001
        let tokenB: UInt64 = 99_002
        let barrier = Barrier()
        let emptyCallbacks = StreamingCoreCallbacks(
            onStageStarting: { _, _, _ in },
            onStageComplete: { _, _ in },
            onStageFailed: { _, _, _, _ in },
            onConnectionStarted: { _ in },
            onConnectionTerminated: { _, _, _ in },
            onLogMessage: { _, _ in },
            onVideoSetup: { _, _, _, _, _ in 0 },
            onVideoStart: { _ in },
            onVideoStop: { _ in },
            onVideoCleanup: { _ in },
            onSubmitDecodeUnit: { _, _ in .ok }
        )

        backendA.registerCallbacksForTesting(token: tokenA, callbacks: emptyCallbacks) {
            // Reading before C publishes the slot cannot certify zero or lose ownership.
            XCTAssertFalse(backendA.callbackBridgeStatus.isVerifiedZero)
        }
        XCTAssertTrue(fl_core_has_active_callback_slot())
        XCTAssertEqual(
            playerA.resourceDiagnostics.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: true, inFlightCallbackCount: 0)
        )
        XCTAssertFalse(playerA.resourceDiagnostics.isCleanlyReleased)

        let workerDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            let hookCtx = Unmanaged.passUnretained(barrier).toOpaque()
            fl_core_test_dispatch_stage_starting_with_hook(
                FL_STAGE_RTSP_HANDSHAKE,
                { raw in
                    guard let raw else { return }
                    let b = Unmanaged<Barrier>.fromOpaque(raw).takeUnretainedValue()
                    b.snapshotTaken.signal()
                    b.allowResume.wait()
                },
                hookCtx
            )
            workerDone.signal()
        }

        XCTAssertEqual(barrier.snapshotTaken.wait(timeout: .now() + 2), .success)

        // Detach A while callback snapshot is paused in flight.
        backendA.detachCallbacks(token: tokenA)
        XCTAssertFalse(fl_core_has_active_callback_slot())
        XCTAssertEqual(fl_core_in_flight_callback_count(), 1)
        XCTAssertEqual(
            playerA.resourceDiagnostics.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: false, inFlightCallbackCount: 1)
        )
        XCTAssertFalse(playerA.resourceDiagnostics.isCleanlyReleased)

        // Register an unrelated session on backend B: A's diagnostics must NOT inherit B's active
        // slot, and B's diagnostics must NOT inherit A's in-flight callback.
        backendB.registerCallbacksForTesting(token: tokenB, callbacks: emptyCallbacks)
        XCTAssertEqual(
            backendA.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: false, inFlightCallbackCount: 1)
        )
        XCTAssertEqual(
            backendB.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: true, inFlightCallbackCount: 0)
        )

        // Release A's paused callback -> A must now verify zero & cleanly released.
        barrier.allowResume.signal()
        XCTAssertEqual(workerDone.wait(timeout: .now() + 2), .success)
        XCTAssertEqual(
            playerA.resourceDiagnostics.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: false, inFlightCallbackCount: 0)
        )
        XCTAssertTrue(playerA.resourceDiagnostics.callbackBridgeStatus.isVerifiedZero)
        XCTAssertTrue(playerA.resourceDiagnostics.isCleanlyReleased)

        // Clean up B and assert process-wide globals are zero.
        backendB.detachCallbacks(token: tokenB)
        XCTAssertEqual(
            backendB.callbackBridgeStatus,
            .observed(hasActiveCallbackSlot: false, inFlightCallbackCount: 0)
        )
        XCTAssertFalse(fl_core_has_active_callback_slot())
        XCTAssertEqual(fl_core_in_flight_callback_count(), 0)
    }
}
