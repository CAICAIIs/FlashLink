// SPDX-License-Identifier: GPL-3.0-only

import AVFoundation
import CFlashLinkClientCore
import Foundation

/// Negotiated Opus multistream configuration delivered by `AudioRendererInit`.
public struct OpusAudioConfig: Sendable, Equatable {
    public let sampleRate: Int
    public let channelCount: Int
    public let streams: Int
    public let coupledStreams: Int
    public let samplesPerFrame: Int
    public let mapping: [UInt8]

    public init(
        sampleRate: Int,
        channelCount: Int,
        streams: Int,
        coupledStreams: Int,
        samplesPerFrame: Int,
        mapping: [UInt8]
    ) {
        self.sampleRate = sampleRate
        self.channelCount = channelCount
        self.streams = streams
        self.coupledStreams = coupledStreams
        self.samplesPerFrame = max(120, samplesPerFrame)
        var padded = Array(mapping.prefix(Int(FL_AUDIO_MAX_CHANNELS)))
        if padded.count < Int(FL_AUDIO_MAX_CHANNELS) {
            padded.append(contentsOf: repeatElement(0, count: Int(FL_AUDIO_MAX_CHANNELS) - padded.count))
        }
        self.mapping = padded
    }

    public static func stereo48k(samplesPerFrame: Int = 240) -> OpusAudioConfig {
        OpusAudioConfig(
            sampleRate: 48_000,
            channelCount: 2,
            streams: 1,
            coupledStreams: 1,
            samplesPerFrame: samplesPerFrame,
            mapping: [0, 1]
        )
    }

    init(cConfig: FLOpusConfig) {
        let mapBytes = withUnsafeBytes(of: cConfig.mapping) { Array($0) }
        self.init(
            sampleRate: Int(cConfig.sample_rate),
            channelCount: Int(cConfig.channel_count),
            streams: Int(cConfig.streams),
            coupledStreams: Int(cConfig.coupled_streams),
            samplesPerFrame: Int(cConfig.samples_per_frame),
            mapping: mapBytes
        )
    }

    func toCConfig() -> FLOpusConfig {
        var cfg = FLOpusConfig()
        cfg.sample_rate = Int32(sampleRate)
        cfg.channel_count = Int32(channelCount)
        cfg.streams = Int32(streams)
        cfg.coupled_streams = Int32(coupledStreams)
        cfg.samples_per_frame = Int32(samplesPerFrame)
        withUnsafeMutableBytes(of: &cfg.mapping) { dst in
            let count = min(dst.count, mapping.count)
            for idx in 0..<count {
                dst[idx] = mapping[idx]
            }
        }
        return cfg
    }
}

public struct AudioDiagnosticsSnapshot: Sendable, Equatable {
    public let sampleRate: Int
    public let channelCount: Int
    public let decodedPackets: UInt64
    /// PCM frames pulled from the ring, including muted frames but excluding underrun padding.
    /// A render pull does not establish audibility at the device.
    public let renderedFrames: UInt64
    public let decodeErrors: UInt64
    public let underrunInterruptions: UInt64
    public let overflowDrops: UInt64
    public let systemInterruptions: UInt64
    public let routeChanges: UInt64
    public let isMuted: Bool
    public let volume: Float
    public let isRunning: Bool
    public let activeObserverCount: Int
    public let hasActiveEngine: Bool

    public static let idle = AudioDiagnosticsSnapshot(
        sampleRate: 0,
        channelCount: 0,
        decodedPackets: 0,
        renderedFrames: 0,
        decodeErrors: 0,
        underrunInterruptions: 0,
        overflowDrops: 0,
        systemInterruptions: 0,
        routeChanges: 0,
        isMuted: false,
        volume: 1.0,
        isRunning: false,
        activeObserverCount: 0,
        hasActiveEngine: false
    )
}

/// Wait-free, lock-free SPSC Float32 PCM ring buffer backed by C11 atomics (`FLAudioRingBufferRef`).
///
/// The CoreAudio real-time render block (`AVAudioSourceNode`) calls `read(into:frameCount:)`
/// with zero mutex locks and zero heap allocations, so it never stalls on the decode thread.
public final class AudioPCMBuffer: @unchecked Sendable {
    private let ring: FLAudioRingBufferRef
    private let channelCount: Int

    public init(sampleRate: Int, channelCount: Int, capacityMs: Int = 120, maxLatencyMs: Int = 60) {
        let clampedCh = max(1, min(Int(FL_AUDIO_MAX_CHANNELS), channelCount))
        self.channelCount = clampedCh
        self.ring = fl_audio_ring_create(
            UInt32(max(8000, sampleRate)),
            UInt32(clampedCh),
            UInt32(max(20, capacityMs)),
            UInt32(max(10, maxLatencyMs))
        )!
    }

    deinit {
        fl_audio_ring_destroy(ring)
    }

    public var queuedFrames: Int {
        Int(fl_audio_ring_queued_frames(ring))
    }

    public var renderedFrames: UInt64 {
        fl_audio_ring_rendered_frames(ring)
    }

    public var underrunInterruptions: UInt64 {
        fl_audio_ring_underrun_interruptions(ring)
    }

    public var overflowDrops: UInt64 {
        fl_audio_ring_overflow_drops(ring)
    }

    public func clear(consumerStopped: Bool = true) {
        fl_audio_ring_clear(ring, consumerStopped)
    }

    /// Writes interleaved Float32 samples into the SPSC ring buffer, applying gain/mute.
    /// Drops excess packets beyond `maxLatencyMs` so audio stays locked to live video.
    @discardableResult
    public func writeInterleaved(
        _ samples: UnsafeBufferPointer<Float>,
        frameCount: Int,
        gain: Float,
        midWriteHook: (@convention(c) (UnsafeMutableRawPointer?) -> Void)? = nil,
        hookContext: UnsafeMutableRawPointer? = nil
    ) -> Bool {
        guard frameCount > 0, samples.count >= frameCount * channelCount, let base = samples.baseAddress else {
            return false
        }
        return fl_audio_ring_write_interleaved(
            ring,
            base,
            UInt32(frameCount),
            gain,
            midWriteHook,
            hookContext
        )
    }

    /// Real-time-safe (lock-free, allocation-free) pull into a CoreAudio `AudioBufferList`.
    public func read(into bufferList: UnsafeMutablePointer<AudioBufferList>, frameCount: Int) {
        let abl = UnsafeMutableAudioBufferListPointer(bufferList)
        guard !abl.isEmpty, frameCount > 0 else { return }

        if abl.count == 1 && channelCount > 1 {
            guard let raw = abl[0].mData else { return }
            fl_audio_ring_read_interleaved(ring, raw.assumingMemoryBound(to: Float.self), UInt32(frameCount))
            return
        }

        // Non-interleaved (standard AVAudioEngine Float32 format: one buffer per channel).
        // Stack-allocated pointer tuple avoids heap allocation on the real-time audio thread.
        var ptrs: (
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?,
            UnsafeMutablePointer<Float>?
        ) = (nil, nil, nil, nil, nil, nil, nil, nil)

        let outCount = min(abl.count, Int(FL_AUDIO_MAX_CHANNELS))
        withUnsafeMutableBytes(of: &ptrs) { rawBuf in
            let typed = rawBuf.bindMemory(to: UnsafeMutablePointer<Float>?.self)
            for idx in 0..<outCount {
                typed[idx] = abl[idx].mData?.assumingMemoryBound(to: Float.self)
            }
            fl_audio_ring_read_planar(ring, typed.baseAddress, UInt32(outCount), UInt32(frameCount))
        }
    }

    /// Reads interleaved Float32 samples into a plain Swift array using the exact same SPSC read path.
    public func readInterleaved(frameCount: Int) -> [Float] {
        var out = [Float](repeating: 0, count: max(0, frameCount) * channelCount)
        guard frameCount > 0 else { return out }
        out.withUnsafeMutableBufferPointer { dst in
            if let base = dst.baseAddress {
                fl_audio_ring_read_interleaved(ring, base, UInt32(frameCount))
            }
        }
        return out
    }
}

/// Decodes Opus multistream packets into interleaved Float32 PCM using bundled `libopus`.
public final class OpusAudioDecoder: @unchecked Sendable {
    private let lock = NSLock()
    private var decoder: FLOpusDecoderRef?
    private var config: OpusAudioConfig?
    private var pcmScratch: [Float] = []

    public init() {}

    deinit {
        cleanup()
    }

    public func initialize(config: OpusAudioConfig) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        destroyLocked()

        var cConfig = config.toCConfig()
        var err: Int32 = 0
        guard let created = fl_opus_decoder_create(&cConfig, &err), err == 0 else {
            return false
        }
        decoder = created
        self.config = config
        let maxFrames = max(5760, config.samplesPerFrame * 4)
        pcmScratch = [Float](repeating: 0, count: maxFrames * config.channelCount)
        return true
    }

    @discardableResult
    public func decode(
        packet: Data?,
        consumer: (UnsafeBufferPointer<Float>, Int) -> Void
    ) -> Int {
        lock.lock()
        defer { lock.unlock() }

        guard let decoder, let config else { return -1 }
        let maxFrames = Int32(pcmScratch.count / max(1, config.channelCount))
        guard maxFrames > 0 else { return -1 }

        let decodedFrames: Int32 = pcmScratch.withUnsafeMutableBufferPointer { dst in
            guard let dstPtr = dst.baseAddress else { return -1 }
            if let packet, !packet.isEmpty {
                return packet.withUnsafeBytes { raw in
                    let srcPtr = raw.bindMemory(to: UInt8.self).baseAddress
                    return fl_opus_decoder_decode_float(decoder, srcPtr, Int32(packet.count), dstPtr, maxFrames, false)
                }
            } else {
                return fl_opus_decoder_decode_float(decoder, nil, 0, dstPtr, Int32(config.samplesPerFrame), false)
            }
        }

        guard decodedFrames > 0 else { return Int(decodedFrames) }
        pcmScratch.withUnsafeBufferPointer { buf in
            consumer(buf, Int(decodedFrames))
        }
        return Int(decodedFrames)
    }

    public func cleanup() {
        lock.lock()
        destroyLocked()
        lock.unlock()
    }

    private func destroyLocked() {
        if let decoder {
            fl_opus_decoder_destroy(decoder)
            self.decoder = nil
        }
        config = nil
        pcmScratch.removeAll(keepingCapacity: false)
    }
}

/// Audio renderer abstraction injected into `AppleStreamPlayer`.
public protocol AppleAudioRendering: AnyObject, Sendable {
    func initialize(config: OpusAudioConfig) -> Bool
    func start()
    func stop()
    func suspendForBackground()
    func resumeFromBackground()
    func cleanup()
    func decodeAndPlay(packet: Data?)

    func setMuted(_ muted: Bool)
    var isMuted: Bool { get }
    func setVolume(_ volume: Float)
    var volume: Float { get }
    var diagnostics: AudioDiagnosticsSnapshot { get }
}

public extension AppleAudioRendering {
    func suspendForBackground() { stop() }
    func resumeFromBackground() { start() }
}

/// Production Apple native audio renderer backed by `libopus` + `AVAudioEngine` (`AVAudioSourceNode`).
///
/// Concurrency & lifecycle guarantees:
/// - Real-time `AVAudioSourceNode` render callbacks pull from a lock-free SPSC `AudioPCMBuffer`.
/// - All `AVAudioEngine` lifecycle mutations (build, rebuild, start, stop, detach, observer binding)
///   are serialized on `audioControlQueue` — NEVER destroyed synchronously inside
///   `AVAudioEngineConfigurationChange` notification callbacks.
/// - `engineConfigObserver` is unbound and rebound to each newly created `AVAudioEngine` instance,
///   with `engineGeneration` guarding against stale queued notifications.
public final class AVAudioEngineAudioRenderer: AppleAudioRendering, @unchecked Sendable {
    private let audioControlQueue = DispatchQueue(label: "com.flashlink.apple-player.audio-control", qos: .userInitiated)
    private let controlQueueKey = DispatchSpecificKey<Void>()
    private var playbackRequested = false  // Only accessed on audioControlQueue.
    private var systemResumeBlocked = false  // True when system interruption ended with shouldResume == false.
    private let stateLock = NSLock()
    private let notificationCenter: NotificationCenter
    private let opusDecoder = OpusAudioDecoder()

    // Protected by stateLock for fast reads from decode thread and diagnostics.
    private var ringBuffer: AudioPCMBuffer?
    private var config: OpusAudioConfig?
    private var muted = false
    private var gain: Float = 1.0
    private var running = false
    private var interrupted = false
    private var backgroundSuspended = false
    private var decodedPackets: UInt64 = 0
    private var finalRenderedFrames: UInt64 = 0
    private var decodeErrors: UInt64 = 0
    private var systemInterruptions: UInt64 = 0
    private var routeChanges: UInt64 = 0

    // Owned exclusively by `audioControlQueue`.
    private var engine: AVAudioEngine?
    private var sourceNode: AVAudioSourceNode?
    private var engineGeneration: UInt64 = 0
    private var sessionGeneration: UInt64 = 0
    private var sessionObservers: [NSObjectProtocol] = []
    private var engineConfigObserver: NSObjectProtocol?

    // When false, decodes Opus into the PCM ring buffer without starting hardware output.
    public let enableHardwareOutput: Bool

    /// Optional test hook: creates and binds an `AVAudioEngine` observer even when hardware output
    /// is disabled so notification rebinding across consecutive rebuilds can be tested on headless CI.
    public let bindEngineObserverWithoutHardwareStart: Bool

    public init(
        enableHardwareOutput: Bool = true,
        notificationCenter: NotificationCenter = .default,
        bindEngineObserverWithoutHardwareStart: Bool = false
    ) {
        self.enableHardwareOutput = enableHardwareOutput
        self.notificationCenter = notificationCenter
        self.bindEngineObserverWithoutHardwareStart = bindEngineObserverWithoutHardwareStart
        audioControlQueue.setSpecific(key: controlQueueKey, value: ())
    }

    deinit {
        // A queued route-change handler may release the last strong reference here.
        if DispatchQueue.getSpecific(key: controlQueueKey) != nil {
            teardownOnControlQueue()
        } else {
            cleanup()
        }
    }

    public func initialize(config: OpusAudioConfig) -> Bool {
        audioControlQueue.sync {
            teardownOnControlQueue()

            guard config.sampleRate > 0,
                  config.channelCount > 0,
                  config.channelCount <= Int(FL_AUDIO_MAX_CHANNELS) else {
                return false
            }
            guard opusDecoder.initialize(config: config) else {
                return false
            }

            let newRing = AudioPCMBuffer(sampleRate: config.sampleRate, channelCount: config.channelCount)
            sessionGeneration &+= 1
            let currentSessionGen = sessionGeneration

            stateLock.lock()
            self.config = config
            self.ringBuffer = newRing
            self.decodedPackets = 0
            self.finalRenderedFrames = 0
            self.decodeErrors = 0
            self.systemInterruptions = 0
            self.routeChanges = 0
            self.interrupted = false
            self.backgroundSuspended = false
            self.running = false
            stateLock.unlock()

            if enableHardwareOutput {
                configureAudioSessionIfNeeded(sampleRate: config.sampleRate)
                installSessionObserversOnControlQueue(sessionGen: currentSessionGen)
                _ = buildAndBindEngineOnControlQueue(config: config, buffer: newRing)
            } else if bindEngineObserverWithoutHardwareStart {
                _ = buildAndBindEngineOnControlQueue(config: config, buffer: newRing)
            }
            return true
        }
    }

    public func start() {
        audioControlQueue.sync {
            stateLock.lock()
            let hasConfig = (config != nil)
            if hasConfig {
                playbackRequested = true
                systemResumeBlocked = false
            }
            let canStart = hasConfig && playbackRequested && !interrupted && !systemResumeBlocked && !backgroundSuspended
            stateLock.unlock()
            guard canStart else { return }

            if enableHardwareOutput {
                startEngineOnControlQueue()
            } else {
                stateLock.lock()
                running = true
                stateLock.unlock()
            }
        }
    }

    public func stop() {
        audioControlQueue.sync {
            playbackRequested = false
            systemResumeBlocked = false
            if let engine, engine.isRunning {
                engine.pause()
            }
            stateLock.lock()
            ringBuffer?.clear(consumerStopped: true)
            running = false
            stateLock.unlock()
        }
    }

    public func suspendForBackground() {
        audioControlQueue.sync {
            stateLock.lock()
            guard config != nil else {
                stateLock.unlock()
                return
            }
            backgroundSuspended = true
            running = false
            let buffer = ringBuffer
            stateLock.unlock()

            if let engine, engine.isRunning {
                engine.pause()
            }
            buffer?.clear(consumerStopped: true)
        }
    }

    public func resumeFromBackground() {
        audioControlQueue.sync {
            stateLock.lock()
            guard let currentConfig = config, let buffer = ringBuffer else {
                stateLock.unlock()
                return
            }
            backgroundSuspended = false
            let canStart = playbackRequested && !interrupted && !systemResumeBlocked
            stateLock.unlock()

            guard canStart else { return }
            buffer.clear(consumerStopped: true)

            if enableHardwareOutput {
                configureAudioSessionIfNeeded(sampleRate: currentConfig.sampleRate)
                if engine == nil {
                    _ = buildAndBindEngineOnControlQueue(config: currentConfig, buffer: buffer)
                }
                startEngineOnControlQueue()
            } else {
                stateLock.lock()
                running = true
                stateLock.unlock()
            }
        }
    }

    public func cleanup() {
        audioControlQueue.sync {
            teardownOnControlQueue()
        }
    }

    public func decodeAndPlay(packet: Data?) {
        stateLock.lock()
        let buffer = ringBuffer
        let isMutedNow = muted
        let gainNow = isMutedNow ? 0.0 : gain
        let isActive = running && !interrupted && !backgroundSuspended
        stateLock.unlock()

        guard isActive, let buffer else { return }

        let frames = opusDecoder.decode(packet: packet) { samples, frameCount in
            _ = buffer.writeInterleaved(samples, frameCount: frameCount, gain: gainNow)
        }

        stateLock.lock()
        if frames > 0 {
            decodedPackets &+= 1
        } else {
            decodeErrors &+= 1
        }
        stateLock.unlock()
    }

    public func setMuted(_ muted: Bool) {
        stateLock.lock()
        self.muted = muted
        stateLock.unlock()
    }

    public var isMuted: Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return muted
    }

    public func setVolume(_ volume: Float) {
        let clamped = max(0.0, min(1.0, volume))
        stateLock.lock()
        self.gain = clamped
        stateLock.unlock()
    }

    public var volume: Float {
        stateLock.lock()
        defer { stateLock.unlock() }
        return gain
    }

    public var diagnostics: AudioDiagnosticsSnapshot {
        let (observerCount, hasEngine): (Int, Bool) = audioControlQueue.sync {
            (sessionObservers.count + (engineConfigObserver != nil ? 1 : 0), engine != nil)
        }
        stateLock.lock()
        defer { stateLock.unlock() }
        return AudioDiagnosticsSnapshot(
            sampleRate: config?.sampleRate ?? 0,
            channelCount: config?.channelCount ?? 0,
            decodedPackets: decodedPackets,
            renderedFrames: ringBuffer?.renderedFrames ?? finalRenderedFrames,
            decodeErrors: decodeErrors,
            underrunInterruptions: ringBuffer?.underrunInterruptions ?? 0,
            overflowDrops: ringBuffer?.overflowDrops ?? 0,
            systemInterruptions: systemInterruptions,
            routeChanges: routeChanges,
            isMuted: muted,
            volume: gain,
            isRunning: running,
            activeObserverCount: observerCount,
            hasActiveEngine: hasEngine
        )
    }

    // MARK: - Interruption & route change recovery

    public func handleSystemInterruptionBegan() {
        audioControlQueue.sync {
            handleSystemInterruptionBeganOnControlQueue()
        }
    }

    public func handleSystemInterruptionEnded(shouldResume: Bool = true) {
        audioControlQueue.sync {
            handleSystemInterruptionEndedOnControlQueue(shouldResume: shouldResume)
        }
    }

    public func handleAudioRouteChanged() {
        audioControlQueue.sync {
            rebuildEngineAfterRouteChangeOnControlQueue(expectedEngineGeneration: nil)
        }
    }

    // MARK: - Testing helpers

    public func pullDecodedInterleavedPCMForTesting(frameCount: Int) -> [Float] {
        stateLock.lock()
        let buffer = ringBuffer
        stateLock.unlock()
        return buffer?.readInterleaved(frameCount: frameCount) ?? []
    }

    /// Returns the currently observed `AVAudioEngine` instance for notification-rebinding tests.
    public func currentObservedEngineForTesting() -> AVAudioEngine? {
        audioControlQueue.sync { engine }
    }

    /// Waits for all asynchronously queued audio control work (e.g. notification-triggered rebuilds) to drain.
    public func drainAudioControlQueueForTesting() {
        audioControlQueue.sync {}
    }

    // MARK: - Control queue implementation

    private func handleSystemInterruptionBeganOnControlQueue() {
        stateLock.lock()
        guard config != nil else {
            stateLock.unlock()
            return
        }
        systemInterruptions &+= 1
        interrupted = true
        systemResumeBlocked = false
        running = false
        let buffer = ringBuffer
        stateLock.unlock()

        if let engine, engine.isRunning {
            engine.pause()
        }
        buffer?.clear(consumerStopped: true)
    }

    private func handleSystemInterruptionEndedOnControlQueue(shouldResume: Bool) {
        stateLock.lock()
        guard interrupted, let currentConfig = config, let buffer = ringBuffer else {
            stateLock.unlock()
            return
        }
        interrupted = false
        systemResumeBlocked = !shouldResume
        let canStart = playbackRequested && !systemResumeBlocked && !backgroundSuspended
        stateLock.unlock()

        guard canStart else { return }
        buffer.clear(consumerStopped: true)

        if enableHardwareOutput {
            configureAudioSessionIfNeeded(sampleRate: currentConfig.sampleRate)
            if engine == nil {
                _ = buildAndBindEngineOnControlQueue(config: currentConfig, buffer: buffer)
            }
            startEngineOnControlQueue()
        } else {
            stateLock.lock()
            running = true
            stateLock.unlock()
        }
    }

    private func rebuildEngineAfterRouteChangeOnControlQueue(expectedEngineGeneration: UInt64?) {
        if let expectedEngineGeneration, expectedEngineGeneration != engineGeneration {
            // Stale notification from an older or torn-down engine; ignore safely.
            return
        }

        stateLock.lock()
        guard let currentConfig = config, let buffer = ringBuffer else {
            stateLock.unlock()
            return
        }
        let wasRunning = running && playbackRequested && !interrupted && !systemResumeBlocked && !backgroundSuspended
        routeChanges &+= 1
        stateLock.unlock()

        if enableHardwareOutput || bindEngineObserverWithoutHardwareStart {
            stopAndDetachEngineOnControlQueue()
            buffer.clear(consumerStopped: true)
            if enableHardwareOutput && wasRunning {
                configureAudioSessionIfNeeded(sampleRate: currentConfig.sampleRate)
            }
            if buildAndBindEngineOnControlQueue(config: currentConfig, buffer: buffer) {
                if enableHardwareOutput && wasRunning {
                    startEngineOnControlQueue()
                } else if !enableHardwareOutput && wasRunning {
                    stateLock.lock()
                    running = true
                    stateLock.unlock()
                }
            }
        } else {
            buffer.clear(consumerStopped: false)
        }
    }

    private func buildAndBindEngineOnControlQueue(config: OpusAudioConfig, buffer: AudioPCMBuffer) -> Bool {
        guard let format = AVAudioFormat(
            standardFormatWithSampleRate: Double(config.sampleRate),
            channels: AVAudioChannelCount(config.channelCount)
        ) else {
            return false
        }

        unbindEngineObserverOnControlQueue()

        let newEngine = AVAudioEngine()
        let node = AVAudioSourceNode(format: format) { _, _, frameCount, audioBufferList -> OSStatus in
            // Lock-free SPSC read: never acquires any mutex or allocates memory.
            buffer.read(into: audioBufferList, frameCount: Int(frameCount))
            return noErr
        }

        newEngine.attach(node)
        newEngine.connect(node, to: newEngine.mainMixerNode, format: format)
        if enableHardwareOutput {
            newEngine.prepare()
        }

        engineGeneration &+= 1
        let observedGeneration = engineGeneration
        self.engine = newEngine
        self.sourceNode = node

        // Bind configuration-change observer to THIS new AVAudioEngine instance.
        // The callback ONLY dispatches asynchronously onto `audioControlQueue` and NEVER
        // stops, detaches, or releases the engine synchronously inside the notification.
        engineConfigObserver = notificationCenter.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: newEngine,
            queue: nil
        ) { [weak self, audioControlQueue] _ in
            audioControlQueue.async { [weak self] in
                self?.rebuildEngineAfterRouteChangeOnControlQueue(expectedEngineGeneration: observedGeneration)
            }
        }
        return true
    }

    private func startEngineOnControlQueue() {
        guard let engine else {
            stateLock.lock()
            running = false
            stateLock.unlock()
            return
        }
        if engine.isRunning {
            stateLock.lock()
            running = true
            stateLock.unlock()
            return
        }
        do {
            try engine.start()
            stateLock.lock()
            running = true
            stateLock.unlock()
        } catch {
            stateLock.lock()
            running = false
            stateLock.unlock()
        }
    }

    private func unbindEngineObserverOnControlQueue() {
        if let obs = engineConfigObserver {
            notificationCenter.removeObserver(obs)
            engineConfigObserver = nil
        }
    }

    private func stopAndDetachEngineOnControlQueue() {
        unbindEngineObserverOnControlQueue()
        engineGeneration &+= 1
        if let engine {
            if engine.isRunning {
                engine.stop()
            }
            if let sourceNode {
                engine.detach(sourceNode)
            }
            engine.reset()
        }
        sourceNode = nil
        engine = nil

        stateLock.lock()
        running = false
        stateLock.unlock()
    }

    private func teardownOnControlQueue() {
        playbackRequested = false
        systemResumeBlocked = false
        sessionGeneration &+= 1
        for observer in sessionObservers {
            notificationCenter.removeObserver(observer)
        }
        sessionObservers.removeAll()
        stopAndDetachEngineOnControlQueue()

        stateLock.lock()
        // Keep the final count for the stopped event, including after repeated cleanup.
        if let ringBuffer {
            finalRenderedFrames = ringBuffer.renderedFrames
            ringBuffer.clear(consumerStopped: true)
        }
        ringBuffer = nil
        config = nil
        interrupted = false
        backgroundSuspended = false
        running = false
        stateLock.unlock()

        opusDecoder.cleanup()
    }

    private func configureAudioSessionIfNeeded(sampleRate: Int) {
        #if os(iOS)
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
            try session.setPreferredSampleRate(Double(sampleRate))
            try session.setPreferredIOBufferDuration(0.005)
            try session.setActive(true)
        } catch {
            // Non-fatal: continue even if audio session activation is deferred by the system.
        }
        #else
        _ = sampleRate
        #endif
    }

    private func installSessionObserversOnControlQueue(sessionGen: UInt64) {
        #if os(iOS)
        let interruptObs = notificationCenter.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: nil
        ) { [weak self, audioControlQueue] notification in
            guard let rawType = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: rawType) else {
                return
            }
            let rawOpt = notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            audioControlQueue.async { [weak self] in
                guard let self, self.sessionGeneration == sessionGen else { return }
                switch type {
                case .began:
                    self.handleSystemInterruptionBeganOnControlQueue()
                case .ended:
                    let options = AVAudioSession.InterruptionOptions(rawValue: rawOpt)
                    self.handleSystemInterruptionEndedOnControlQueue(
                        shouldResume: options.contains(.shouldResume)
                    )
                @unknown default:
                    break
                }
            }
        }
        sessionObservers.append(interruptObs)

        let routeObs = notificationCenter.addObserver(
            forName: AVAudioSession.routeChangeNotification,
            object: AVAudioSession.sharedInstance(),
            queue: nil
        ) { [weak self, audioControlQueue] notification in
            guard let rawReason = notification.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
                  let reason = AVAudioSession.RouteChangeReason(rawValue: rawReason) else {
                return
            }
            switch reason {
            case .newDeviceAvailable, .oldDeviceUnavailable, .categoryChange, .override, .routeConfigurationChange:
                audioControlQueue.async { [weak self] in
                    guard let self, self.sessionGeneration == sessionGen else { return }
                    self.rebuildEngineAfterRouteChangeOnControlQueue(expectedEngineGeneration: nil)
                }
            default:
                break
            }
        }
        sessionObservers.append(routeObs)
        #else
        _ = sessionGen
        #endif
    }
}
