// SPDX-License-Identifier: GPL-3.0-only

import AVFoundation
import CFlashLinkClientCore
import FlashLinkApplePlayer
import Foundation
import XCTest

final class AudioPipelineTests: XCTestCase {
    private func makeRealOpusStereoPacket(sampleRate: Int32 = 48_000, frameSize: Int32 = 240, frequencyHz: Float = 440.0) throws -> Data {
        var buffer = [UInt8](repeating: 0, count: 1500)
        let encodedLen = buffer.withUnsafeMutableBufferPointer { dst in
            fl_opus_test_encode_stereo_sine(sampleRate, frameSize, frequencyHz, dst.baseAddress, Int32(dst.count))
        }
        XCTAssertGreaterThan(encodedLen, 0, "libopus test encoder failed with code \(encodedLen)")
        return Data(buffer.prefix(Int(encodedLen)))
    }

    func testRealOpusStereoDecodeMuteVolumeAndPLC() throws {
        let packet = try makeRealOpusStereoPacket(sampleRate: 48_000, frameSize: 240, frequencyHz: 440.0)
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k(samplesPerFrame: 240)))
        renderer.start()

        renderer.decodeAndPlay(packet: packet)
        renderer.decodeAndPlay(packet: packet)
        XCTAssertEqual(renderer.diagnostics.renderedFrames, 0)
        let fullPCM = renderer.pullDecodedInterleavedPCMForTesting(frameCount: 480)
        XCTAssertEqual(renderer.diagnostics.renderedFrames, 480)
        let peakFull = fullPCM.map { abs($0) }.max() ?? 0
        XCTAssertGreaterThan(peakFull, 0.05, "Expected audible decoded stereo sine wave")

        renderer.setMuted(true)
        renderer.decodeAndPlay(packet: packet)
        let mutedPCM = renderer.pullDecodedInterleavedPCMForTesting(frameCount: 240)
        let peakMuted = mutedPCM.map { abs($0) }.max() ?? 0
        XCTAssertEqual(peakMuted, 0.0, accuracy: 0.0001)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 3)
        XCTAssertEqual(renderer.diagnostics.renderedFrames, 720)

        renderer.setMuted(false)
        renderer.setVolume(0.5)
        renderer.decodeAndPlay(packet: packet)
        let halfPCM = renderer.pullDecodedInterleavedPCMForTesting(frameCount: 240)
        let peakHalf = halfPCM.map { abs($0) }.max() ?? 0
        XCTAssertGreaterThan(peakHalf, 0.02)
        XCTAssertLessThan(peakHalf, peakFull * 0.85)

        renderer.decodeAndPlay(packet: nil)
        XCTAssertEqual(renderer.diagnostics.decodeErrors, 0)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 5)

        renderer.cleanup()
        renderer.cleanup()
        XCTAssertFalse(renderer.diagnostics.isRunning)
        XCTAssertEqual(renderer.diagnostics.renderedFrames, 960)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        XCTAssertEqual(renderer.diagnostics.renderedFrames, 0)
        renderer.cleanup()
    }

    func testRingBufferCapsLatencyAndTracksUnderrunInterruptions() {
        let buffer = AudioPCMBuffer(sampleRate: 48_000, channelCount: 2, capacityMs: 120, maxLatencyMs: 60)
        let frameCount = 240 // 5ms @ 48kHz
        let tone = [Float](repeating: 0.25, count: frameCount * 2)

        var accepted = 0
        for _ in 0..<15 {
            let ok = tone.withUnsafeBufferPointer { buf in
                buffer.writeInterleaved(buf, frameCount: frameCount, gain: 1.0)
            }
            if ok { accepted += 1 }
        }
        XCTAssertEqual(accepted, 12)
        XCTAssertEqual(buffer.overflowDrops, 3)

        _ = buffer.readInterleaved(frameCount: 12 * frameCount)
        XCTAssertEqual(buffer.queuedFrames, 0)

        let silence1 = buffer.readInterleaved(frameCount: frameCount)
        let silence2 = buffer.readInterleaved(frameCount: frameCount)
        XCTAssertEqual(silence1.map { abs($0) }.max() ?? 1, 0, accuracy: 0.0001)
        XCTAssertEqual(silence2.map { abs($0) }.max() ?? 1, 0, accuracy: 0.0001)
        XCTAssertEqual(buffer.underrunInterruptions, 1)
        XCTAssertEqual(buffer.renderedFrames, 12 * 240)
    }

    func testClearingQueuedAudioDoesNotCountAsRendered() {
        let buffer = AudioPCMBuffer(sampleRate: 48_000, channelCount: 2)
        let samples = [Float](repeating: 0.3, count: 240 * 2)
        for stopped in [true, false] {
            XCTAssertTrue(samples.withUnsafeBufferPointer {
                buffer.writeInterleaved($0, frameCount: 240, gain: 1.0)
            })
            buffer.clear(consumerStopped: stopped)
            _ = buffer.readInterleaved(frameCount: 240)
            XCTAssertEqual(buffer.renderedFrames, 0)
        }
    }

    /// Regression test for P2-3: partial underruns (writing 240 frames, reading 256 frames) must
    /// count as an underrun interruption, coalesce while continuously underrunning, reset after a
    /// full read, and count again on the next partial underrun.
    func testPartialUnderrunCountsAndResetsAfterFullRead() {
        let buffer = AudioPCMBuffer(sampleRate: 48_000, channelCount: 2, capacityMs: 120, maxLatencyMs: 60)
        let write240 = [Float](repeating: 0.4, count: 240 * 2)

        // 3 consecutive partial underruns (each pads 16 frames of silence) -> counts as 1 contiguous interruption.
        for _ in 0..<3 {
            _ = write240.withUnsafeBufferPointer { buffer.writeInterleaved($0, frameCount: 240, gain: 1.0) }
            let out = buffer.readInterleaved(frameCount: 256)
            XCTAssertEqual(out[0], 0.4, accuracy: 0.0001)
            XCTAssertEqual(out[240 * 2], 0.0, accuracy: 0.0001)
        }
        XCTAssertEqual(buffer.underrunInterruptions, 1)

        XCTAssertEqual(buffer.renderedFrames, 3 * 240)

        // Fulfill a full 256-frame read to exit underrun state.
        let write512 = [Float](repeating: 0.6, count: 512 * 2)
        _ = write512.withUnsafeBufferPointer { buffer.writeInterleaved($0, frameCount: 512, gain: 1.0) }
        let full = buffer.readInterleaved(frameCount: 256)
        XCTAssertEqual(full[255 * 2], 0.6, accuracy: 0.0001)
        _ = buffer.readInterleaved(frameCount: 256)
        XCTAssertEqual(buffer.underrunInterruptions, 1)

        // Next partial underrun starts a second interruption event.
        _ = write240.withUnsafeBufferPointer { buffer.writeInterleaved($0, frameCount: 240, gain: 1.0) }
        _ = buffer.readInterleaved(frameCount: 256)
        XCTAssertEqual(buffer.underrunInterruptions, 2)
    }

    /// Regression test for P2-4: real-time audio pull via `AudioBufferList` must remain wait-free
    /// and finish well within one 5ms audio quantum even if the writer thread is suspended mid-write.
    func testRealTimeAudioReadDoesNotBlockWhileWriterPausedMidWrite() {
        final class WriteBarrier: @unchecked Sendable {
            let writerEntered = DispatchSemaphore(value: 0)
            let allowWriterFinish = DispatchSemaphore(value: 0)
        }

        let buffer = AudioPCMBuffer(sampleRate: 48_000, channelCount: 2, capacityMs: 120, maxLatencyMs: 60)
        let firstBatch = [Float](repeating: 0.3, count: 240 * 2)
        let secondBatch = [Float](repeating: 0.7, count: 240 * 2)
        XCTAssertTrue(firstBatch.withUnsafeBufferPointer { buffer.writeInterleaved($0, frameCount: 240, gain: 1.0) })

        let barrier = WriteBarrier()
        let writerDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            let ctx = Unmanaged.passUnretained(barrier).toOpaque()
            _ = secondBatch.withUnsafeBufferPointer { ptr in
                buffer.writeInterleaved(
                    ptr,
                    frameCount: 240,
                    gain: 1.0,
                    midWriteHook: { raw in
                        guard let raw else { return }
                        let b = Unmanaged<WriteBarrier>.fromOpaque(raw).takeUnretainedValue()
                        b.writerEntered.signal()
                        b.allowWriterFinish.wait()
                    },
                    hookContext: ctx
                )
            }
            writerDone.signal()
        }

        XCTAssertEqual(barrier.writerEntered.wait(timeout: .now() + 2), .success)

        // Perform a planar CoreAudio AudioBufferList pull while the writer is paused mid-write.
        var leftOut = [Float](repeating: 0, count: 240)
        var rightOut = [Float](repeating: 0, count: 240)
        let startNs = DispatchTime.now().uptimeNanoseconds

        leftOut.withUnsafeMutableBufferPointer { lPtr in
            rightOut.withUnsafeMutableBufferPointer { rPtr in
                let abl = AudioBufferList.allocate(maximumBuffers: 2)
                defer { free(abl.unsafeMutablePointer) }
                abl[0] = AudioBuffer(
                    mNumberChannels: 1,
                    mDataByteSize: UInt32(240 * MemoryLayout<Float>.size),
                    mData: UnsafeMutableRawPointer(lPtr.baseAddress)
                )
                abl[1] = AudioBuffer(
                    mNumberChannels: 1,
                    mDataByteSize: UInt32(240 * MemoryLayout<Float>.size),
                    mData: UnsafeMutableRawPointer(rPtr.baseAddress)
                )
                buffer.read(into: abl.unsafeMutablePointer, frameCount: 240)
            }
        }

        let elapsedMs = Double(DispatchTime.now().uptimeNanoseconds &- startNs) / 1_000_000.0
        XCTAssertLessThan(elapsedMs, 5.0, "Real-time audio read blocked for \(elapsedMs) ms while writer was paused")
        XCTAssertEqual(leftOut[0], 0.3, accuracy: 0.0001)
        XCTAssertEqual(rightOut[239], 0.3, accuracy: 0.0001)
        XCTAssertEqual(buffer.renderedFrames, 240)

        barrier.allowWriterFinish.signal()
        XCTAssertEqual(writerDone.wait(timeout: .now() + 2), .success)

        let batch2 = buffer.readInterleaved(frameCount: 240)
        XCTAssertEqual(batch2[0], 0.7, accuracy: 0.0001)
    }

    /// Regression test for P1-1 & P2-1: configuration change notifications must rebuild asynchronously
    /// on the dedicated control queue (never destroying the engine inside the notification callback),
    /// rebind the observer to each new `AVAudioEngine` instance across consecutive changes, and ignore
    /// stale notifications from replaced engines.
    func testConfigurationChangeNotificationRebuildsAsynchronouslyAndRebindsAcrossTwoChanges() throws {
        let center = NotificationCenter()
        let renderer = AVAudioEngineAudioRenderer(
            enableHardwareOutput: false,
            notificationCenter: center,
            bindEngineObserverWithoutHardwareStart: true
        )
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        renderer.start()

        let engine1 = try XCTUnwrap(renderer.currentObservedEngineForTesting())
        XCTAssertEqual(renderer.diagnostics.activeObserverCount, 1)

        // First configuration change on engine1 -> rebuilds asynchronously to engine2 and rebinds observer.
        center.post(name: .AVAudioEngineConfigurationChange, object: engine1)
        renderer.drainAudioControlQueueForTesting()

        let engine2 = try XCTUnwrap(renderer.currentObservedEngineForTesting())
        XCTAssertTrue(engine2 !== engine1, "Expected a rebuilt AVAudioEngine instance after first config change")
        XCTAssertEqual(renderer.diagnostics.routeChanges, 1)
        XCTAssertEqual(renderer.diagnostics.activeObserverCount, 1)
        XCTAssertTrue(renderer.diagnostics.isRunning)

        // Stale notification targeting already-replaced engine1 must be ignored.
        center.post(name: .AVAudioEngineConfigurationChange, object: engine1)
        renderer.drainAudioControlQueueForTesting()
        XCTAssertEqual(renderer.diagnostics.routeChanges, 1)

        // Second configuration change on newly rebound engine2 must also be caught and rebuilt to engine3.
        center.post(name: .AVAudioEngineConfigurationChange, object: engine2)
        renderer.drainAudioControlQueueForTesting()

        let engine3 = try XCTUnwrap(renderer.currentObservedEngineForTesting())
        XCTAssertTrue(engine3 !== engine2, "Expected second config change to trigger rebuild on rebound observer")
        XCTAssertEqual(renderer.diagnostics.routeChanges, 2)
        XCTAssertEqual(renderer.diagnostics.activeObserverCount, 1)

        renderer.cleanup()
        XCTAssertEqual(renderer.diagnostics.activeObserverCount, 0)
        XCTAssertFalse(renderer.diagnostics.hasActiveEngine)
    }

    func testInterruptionCannotOverrideStopOrStartBeforeSystemResume() throws {
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        renderer.handleSystemInterruptionBegan()
        renderer.start()
        XCTAssertFalse(renderer.diagnostics.isRunning)
        renderer.handleSystemInterruptionEnded(shouldResume: false)
        XCTAssertFalse(renderer.diagnostics.isRunning)

        renderer.start()
        XCTAssertTrue(renderer.diagnostics.isRunning)
        renderer.handleSystemInterruptionBegan()
        renderer.stop()
        renderer.handleSystemInterruptionEnded(shouldResume: true)
        renderer.decodeAndPlay(packet: try makeRealOpusStereoPacket())
        XCTAssertFalse(renderer.diagnostics.isRunning)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 0)
    }

    func testSystemInterruptionAndRouteChangeRecovery() throws {
        let packet = try makeRealOpusStereoPacket()
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        renderer.start()
        XCTAssertTrue(renderer.diagnostics.isRunning)

        renderer.handleSystemInterruptionBegan()
        XCTAssertFalse(renderer.diagnostics.isRunning)
        XCTAssertEqual(renderer.diagnostics.systemInterruptions, 1)

        renderer.decodeAndPlay(packet: packet)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 0)

        renderer.handleSystemInterruptionEnded(shouldResume: true)
        XCTAssertTrue(renderer.diagnostics.isRunning)
        renderer.decodeAndPlay(packet: packet)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 1)

        renderer.handleAudioRouteChanged()
        XCTAssertEqual(renderer.diagnostics.routeChanges, 1)
        renderer.decodeAndPlay(packet: packet)
        XCTAssertEqual(renderer.diagnostics.decodedPackets, 2)

        renderer.cleanup()
    }

    func testPlayerIntegratesAudioLifecycleAndStopsAudioOnTeardown() throws {
        let packet = try makeRealOpusStereoPacket()

        final class AudioMockBackend: StreamingCoreBackend, @unchecked Sendable {
            let lock = NSLock()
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
                lock.unlock()

                let audioRes = callbacks.onAudioInit(token, 0, .stereo48k())
                guard audioRes == 0 else { return -1 }
                callbacks.onAudioStart(token)
                _ = callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
                callbacks.onConnectionStarted(token)
                return 0
            }

            func interruptConnection() {}
            func stopConnection() {}
            func detachCallbacks(token: UInt64) {}
            func requestIdrFrame() {}
            func stageName(for stage: Int32) -> String { "stage_\(stage)" }
        }

        let backend = AudioMockBackend()
        let audioRenderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        let player = AppleStreamPlayer(
            backend: backend,
            audioRenderer: audioRenderer,
            sessionGate: ProcessStreamingSessionGate()
        )

        let connected = expectation(description: "connected with audio")
        player.setEventHandler { event in
            if case .connectionStarted = event {
                connected.fulfill()
            }
        }

        let params = AppleStreamLaunchParameters(
            attemptId: 801,
            address: "192.168.1.99",
            remoteInputAesKey: Data(repeating: 0x44, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 801)
        )
        try player.start(with: params)
        wait(for: [connected], timeout: 2.0)

        backend.lock.lock()
        let token = backend.lastToken
        let callbacks = try XCTUnwrap(backend.lastCallbacks)
        backend.lock.unlock()

        callbacks.onAudioDecodeAndPlay(token, packet)
        callbacks.onAudioDecodeAndPlay(token, packet)
        XCTAssertEqual(player.audioDiagnostics.decodedPackets, 2)
        XCTAssertTrue(player.audioDiagnostics.isRunning)

        player.stopAndWait()
        XCTAssertFalse(player.audioDiagnostics.isRunning)

        callbacks.onAudioDecodeAndPlay(token, packet)
        XCTAssertEqual(player.audioDiagnostics.decodedPackets, 2)
    }

    /// Regression test (PR #170 P2): returning to foreground must NOT override a system
    /// interruption end that explicitly instructed `shouldResume == false`.
    func testForegroundResumeDoesNotOverrideSystemInterruptionShouldNotResume() throws {
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        renderer.start()
        XCTAssertTrue(renderer.diagnostics.isRunning)

        renderer.handleSystemInterruptionBegan()
        XCTAssertFalse(renderer.diagnostics.isRunning)

        renderer.suspendForBackground()
        renderer.handleSystemInterruptionEnded(shouldResume: false)
        XCTAssertFalse(renderer.diagnostics.isRunning)

        renderer.resumeFromBackground()
        XCTAssertFalse(
            renderer.diagnostics.isRunning,
            "Foreground resume must respect system shouldResume=false"
        )

        renderer.cleanup()
    }

    /// Regression test (PR #170 P2): after an explicit `stop()`, backgrounding and returning to
    /// foreground must NOT restart audio even though configuration is still intact.
    func testForegroundResumeDoesNotRestartAfterExplicitStop() throws {
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))
        renderer.start()
        XCTAssertTrue(renderer.diagnostics.isRunning)

        renderer.stop()
        XCTAssertFalse(renderer.diagnostics.isRunning)

        renderer.suspendForBackground()
        renderer.resumeFromBackground()
        XCTAssertFalse(
            renderer.diagnostics.isRunning,
            "Foreground resume must not restart audio after an explicit stop()"
        )

        renderer.cleanup()
    }

    /// Regression test (PR #170 P2): calling `start()` while backgrounded must record playback
    /// intent without running in background, and start cleanly once foreground returns.
    func testBackgroundStartRecordsIntentAndResumesAudioOnForeground() throws {
        let renderer = AVAudioEngineAudioRenderer(enableHardwareOutput: false)
        XCTAssertTrue(renderer.initialize(config: .stereo48k()))

        renderer.suspendForBackground()
        renderer.start()
        XCTAssertFalse(
            renderer.diagnostics.isRunning,
            "Audio must remain paused while backgrounded even after start() records intent"
        )

        renderer.resumeFromBackground()
        XCTAssertTrue(
            renderer.diagnostics.isRunning,
            "Audio must resume on foreground once start() was called in background"
        )

        renderer.cleanup()
    }
}
