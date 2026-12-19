// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Foundation

/// Process-wide single-session gate enforcing the PR 1 invariant that at most one
/// `engines/client-core` C streaming session is active in a process at any time.
public final class ProcessStreamingSessionGate: @unchecked Sendable {
    public static let shared = ProcessStreamingSessionGate()

    private let lock = NSLock()
    private var activeAttemptId: UInt64?

    public init() {}

    public func tryAcquire(attemptId: UInt64) -> UInt64? {
        lock.lock()
        defer { lock.unlock() }
        if let existing = activeAttemptId {
            return existing
        }
        activeAttemptId = attemptId
        return nil
    }

    public func release(attemptId: UInt64) {
        lock.lock()
        defer { lock.unlock() }
        if activeAttemptId == attemptId {
            activeAttemptId = nil
        }
    }

    public var currentAttemptId: UInt64? {
        lock.lock()
        defer { lock.unlock() }
        return activeAttemptId
    }
}

private final class GlobalSessionTokenGenerator: @unchecked Sendable {
    static let shared = GlobalSessionTokenGenerator()
    private let lock = NSLock()
    private var nextValue: UInt64 = 1

    func next() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        let value = nextValue
        nextValue &+= 1
        if nextValue == 0 { nextValue = 1 }
        return value
    }
}

/// Owns all synchronized session state and asynchronous start/teardown execution independently
/// of `AppleStreamPlayer`'s ARC lifetime.
///
/// Keeping teardown state in a dedicated coordinator ensures that dropping the last strong
/// reference to `AppleStreamPlayer` (triggering `deinit -> stopAndWait()`) never deadlocks
/// waiting on a weak-`self` closure.
private final class PlayerSessionCoordinator: @unchecked Sendable {
    enum SessionPhase {
        case starting
        case established
        case stopping
        case finished
    }

    final class ActiveSession: @unchecked Sendable {
        let token: UInt64
        let params: AppleStreamLaunchParameters
        var phase: SessionPhase = .starting
        var timeline: PlayerTimelineTracker
        var acceptingInput = false
        var stopRequested = false
        var stopReason: PlayerStopReason?
        var coreStopScheduledOrCalled = false
        var failedEventEmitted = false
        var lastStageFailure: PlayerFailure?
        var startReturned = false
        var isBackgroundSuspended = false
        var backgroundEpoch: UInt64 = 0
        var awaitingResumeFirstFrame = false
        let completionGroup = DispatchGroup()

        init(token: UInt64, params: AppleStreamLaunchParameters, startedAtNs: UInt64) {
            self.token = token
            self.params = params
            self.timeline = PlayerTimelineTracker(attemptId: params.attemptId, startedAtNs: startedAtNs)
            self.completionGroup.enter()
        }
    }

    let backend: StreamingCoreBackend
    let decoder: AppleVideoDecoding
    let presenter: AppleVideoPresenting
    let audioRenderer: AppleAudioRendering
    let inputController: AppleInputController
    let clock: MonotonicClock
    let sessionGate: ProcessStreamingSessionGate

    let stateLock = NSLock()
    /// Serializes tokenless media/core lifecycle mutations (background suspend, foreground resume,
    /// IDR requests, decoder/audio teardown, and `backend.stopConnection`) so a stale foreground
    /// resume can never invoke `requestIdrFrame` or touch decoder/audio after teardown or on a
    /// newer session. Lock ordering: ALWAYS `mediaControlLock` -> `stateLock`; NEVER acquired from
    /// C streaming callback threads (which `LiStopConnection` joins).
    let mediaControlLock = NSLock()
    let startQueue = DispatchQueue(label: "com.flashlink.apple-player.start", qos: .userInitiated)
    let stopQueue = DispatchQueue(label: "com.flashlink.apple-player.stop", qos: .userInitiated)
    let eventQueue = DispatchQueue(label: "com.flashlink.apple-player.events", qos: .userInitiated)

    var completedSessionsCount: UInt64 = 0
    var activeSession: ActiveSession?
    var eventHandler: (@Sendable (PlayerEvent) -> Void)?

    init(
        backend: StreamingCoreBackend,
        decoder: AppleVideoDecoding,
        presenter: AppleVideoPresenting,
        audioRenderer: AppleAudioRendering,
        inputController: AppleInputController,
        clock: MonotonicClock,
        sessionGate: ProcessStreamingSessionGate
    ) {
        self.backend = backend
        self.decoder = decoder
        self.presenter = presenter
        self.audioRenderer = audioRenderer
        self.inputController = inputController
        self.clock = clock
        self.sessionGate = sessionGate
    }

    func setEventHandler(_ handler: (@Sendable (PlayerEvent) -> Void)?) {
        stateLock.lock()
        eventHandler = handler
        stateLock.unlock()
    }

    var lifecycleState: PlayerLifecycleState {
        stateLock.lock()
        defer { stateLock.unlock() }
        guard let session = activeSession else { return .idle }
        switch session.phase {
        case .starting:
            return .starting(attemptId: session.params.attemptId)
        case .established:
            if session.timeline.firstFramePresentedAtNs != nil {
                return .playing(attemptId: session.params.attemptId)
            }
            return .waitingFirstFrame(attemptId: session.params.attemptId)
        case .stopping:
            return .stopping(attemptId: session.params.attemptId)
        case .finished:
            return .idle
        }
    }

    var isAcceptingInput: Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return activeSession?.acceptingInput ?? false
    }

    var currentTimeline: PlayerTimelineSnapshot? {
        stateLock.lock()
        defer { stateLock.unlock() }
        return activeSession?.timeline.snapshot()
    }

    func start(with params: AppleStreamLaunchParameters) throws {
        try params.validate()

        stateLock.lock()
        if let existing = activeSession, existing.phase != .finished {
            let activeAttempt = existing.params.attemptId
            stateLock.unlock()
            throw AppleStreamValidationError.sessionAlreadyActive(activeAttemptId: activeAttempt)
        }
        if let existingGlobal = sessionGate.tryAcquire(attemptId: params.attemptId) {
            stateLock.unlock()
            throw AppleStreamValidationError.sessionAlreadyActive(activeAttemptId: existingGlobal)
        }

        let token = GlobalSessionTokenGenerator.shared.next()
        let startedAtNs = clock.nowNanoseconds()
        let session = ActiveSession(token: token, params: params, startedAtNs: startedAtNs)
        activeSession = session
        stateLock.unlock()

        presenter.beginSession(token: token)
        inputController.coordinateMapper.updateVideoSize(CGSize(width: Int(params.width), height: Int(params.height)))
        inputController.setInputEnabled(false)

        let callbacks = makeCoreCallbacks(for: session)
        startQueue.async {
            self.runStartConnection(session: session, callbacks: callbacks)
        }
    }

    func stop() {
        _ = initiateStop(reason: .userClosed, emitFailure: nil)
    }

    func stopAndWait() {
        let group = initiateStop(reason: .userClosed, emitFailure: nil)
        group?.wait()
    }

    func waitUntilStopped() {
        stateLock.lock()
        let group = activeSession?.completionGroup
        stateLock.unlock()
        group?.wait()
    }

    private func enableInputIfCurrent(token: UInt64) {
        inputController.enableIfCurrent {
            stateLock.lock()
            defer { stateLock.unlock() }
            guard let session = activeSession, session.token == token else { return false }
            return session.acceptingInput && !session.stopRequested && !session.isBackgroundSuspended
        }
    }

    func handleDidEnterBackground() {
        inputController.setInputEnabled(false)

        var suspendedTarget: (token: UInt64, attemptId: UInt64, epoch: UInt64)?
        stateLock.lock()
        if let session = activeSession,
           (session.phase == .starting || session.phase == .established),
           !session.stopRequested,
           !session.isBackgroundSuspended {
            session.isBackgroundSuspended = true
            session.acceptingInput = false
            session.awaitingResumeFirstFrame = false
            session.backgroundEpoch &+= 1
            suspendedTarget = (session.token, session.params.attemptId, session.backgroundEpoch)
        }
        stateLock.unlock()

        guard let target = suspendedTarget else { return }

        // Presenter is token-scoped and safe to invoke outside `mediaControlLock` so teardown
        // cannot be deadlocked by a slow or paused UI presenter.
        presenter.suspendForBackground(sessionToken: target.token)

        mediaControlLock.lock()
        stateLock.lock()
        let stillMatchingSuspend = (activeSession?.token == target.token &&
                                    (activeSession?.phase == .starting || activeSession?.phase == .established) &&
                                    activeSession?.stopRequested == false &&
                                    activeSession?.isBackgroundSuspended == true &&
                                    activeSession?.backgroundEpoch == target.epoch)
        stateLock.unlock()

        if stillMatchingSuspend {
            inputController.setInputEnabled(false)
            decoder.suspendForBackground()
            audioRenderer.suspendForBackground()
            emit(.backgroundSuspended(attemptId: target.attemptId, timestampNs: clock.nowNanoseconds()))
        }
        mediaControlLock.unlock()
    }

    func handleWillEnterForeground() {
        var resumeTarget: (token: UInt64, attemptId: UInt64, epoch: UInt64)?
        stateLock.lock()
        if let session = activeSession,
           (session.phase == .starting || session.phase == .established),
           !session.stopRequested,
           session.isBackgroundSuspended {
            session.isBackgroundSuspended = false
            session.backgroundEpoch &+= 1
            resumeTarget = (session.token, session.params.attemptId, session.backgroundEpoch)
        }
        stateLock.unlock()

        guard let target = resumeTarget else { return }

        // Presenter is token-scoped and invoked outside `mediaControlLock` so concurrent stop
        // cannot be blocked if the presenter pauses. Any concurrent teardown or re-backgrounding
        // will be caught under `mediaControlLock` before touching decoder, audio, core, or input.
        presenter.resumeFromBackground(sessionToken: target.token)

        mediaControlLock.lock()
        defer { mediaControlLock.unlock() }
        stateLock.lock()
        guard let session = activeSession,
              session.token == target.token,
              (session.phase == .starting || session.phase == .established),
              !session.stopRequested, !session.isBackgroundSuspended,
              session.backgroundEpoch == target.epoch else {
            stateLock.unlock()
            return
        }
        let established = session.phase == .established
        session.acceptingInput = established
        session.awaitingResumeFirstFrame = established && session.timeline.firstFramePresentedAtNs != nil
        stateLock.unlock()

        // Enqueue the waiting state before resuming decode: an immediate IDR can
        // otherwise publish the new frame first and leave the UI stuck waiting.
        emit(.foregroundResumed(
            attemptId: target.attemptId,
            requestedIDR: established,
            timestampNs: clock.nowNanoseconds()
        ))
        decoder.resumeFromBackground()
        audioRenderer.resumeFromBackground()
        if established && isTokenCurrentAndActive(target.token) {
            backend.requestIdrFrame()
            enableInputIfCurrent(token: target.token)
        }
    }

    var resourceDiagnostics: PlayerResourceDiagnostics {
        let audioDiag = audioRenderer.diagnostics
        let hasDecoderSession = decoder.hasActiveSession
        let heldInputs = inputController.hasHeldInputs
        let inputEnabled = inputController.isInputEnabled
        let gateAttempt = sessionGate.currentAttemptId
        let bridgeStatus = backend.callbackBridgeStatus

        stateLock.lock()
        let state: PlayerLifecycleState
        if let session = activeSession {
            switch session.phase {
            case .starting:
                state = .starting(attemptId: session.params.attemptId)
            case .established:
                state = session.timeline.firstFramePresentedAtNs != nil
                    ? .playing(attemptId: session.params.attemptId)
                    : .waitingFirstFrame(attemptId: session.params.attemptId)
            case .stopping:
                state = .stopping(attemptId: session.params.attemptId)
            case .finished:
                state = .idle
            }
        } else {
            state = .idle
        }
        let bgSuspended = activeSession?.isBackgroundSuspended ?? false
        let completed = completedSessionsCount
        stateLock.unlock()

        return PlayerResourceDiagnostics(
            lifecycleState: state,
            sessionGateAttemptId: gateAttempt,
            hasActiveVideoDecoderSession: hasDecoderSession,
            hasActiveAudioEngine: audioDiag.hasActiveEngine,
            activeAudioObserverCount: audioDiag.activeObserverCount,
            hasHeldInputs: heldInputs,
            isInputEnabled: inputEnabled,
            isBackgroundSuspended: bgSuspended,
            callbackBridgeStatus: bridgeStatus,
            completedSessionsCount: completed
        )
    }

    // MARK: - Connection worker

    private func runStartConnection(session: ActiveSession, callbacks: StreamingCoreCallbacks) {
        let result = backend.startConnection(
            token: session.token,
            params: session.params,
            callbacks: callbacks
        )

        var shouldStopEstablished = false
        var shouldFinalizeStartupExit = false
        var finalizeReason: PlayerStopReason = .userClosed
        var failureToEmit: PlayerFailure?

        var shouldEnableInputAfterStart = false

        stateLock.lock()
        session.startReturned = true

        if result == 0 {
            if session.stopRequested {
                // Stop was requested while LiStartConnection was finishing, and the core
                // actually established the connection. Now that LiStartConnection has returned,
                // it is safe to run serialized LiStopConnection once.
                session.phase = .stopping
                session.acceptingInput = false
                if !session.coreStopScheduledOrCalled {
                    session.coreStopScheduledOrCalled = true
                    shouldStopEstablished = true
                }
            } else if session.phase == .starting {
                session.phase = .established
                if !session.isBackgroundSuspended {
                    session.acceptingInput = true
                    shouldEnableInputAfterStart = true
                }
            }
        } else {
            // LiStartConnection failed or was interrupted; Limelight guarantees we must NOT
            // call LiStopConnection on a failed LiStartConnection.
            session.phase = .stopping
            session.acceptingInput = false
            shouldFinalizeStartupExit = true

            if session.stopRequested {
                finalizeReason = session.stopReason ?? .cancelledDuringStartup
            } else {
                let failure = session.lastStageFailure ?? PlayerFailure(
                    category: .connectionFailed(stage: "start", errorCode: result, isTransportError: false),
                    message: "串流建连失败（返回码 \(result)）。"
                )
                finalizeReason = .failed(failure)
                if !session.failedEventEmitted {
                    session.failedEventEmitted = true
                    failureToEmit = failure
                }
            }
        }
        stateLock.unlock()

        if shouldEnableInputAfterStart {
            enableInputIfCurrent(token: session.token)
        }

        if let failureToEmit {
            emit(.failed(attemptId: session.params.attemptId, failure: failureToEmit, timestampNs: clock.nowNanoseconds()))
        }

        if shouldStopEstablished {
            let reason = currentStopReason(for: session, fallback: .cancelledDuringStartup)
            scheduleEstablishedTeardown(session: session, reason: reason)
        } else if shouldFinalizeStartupExit {
            finalizeSessionResources(session: session, reason: finalizeReason, callCoreStop: false)
        }
    }

    // MARK: - Stop & teardown coordination

    @discardableResult
    private func initiateStop(reason: PlayerStopReason, emitFailure: PlayerFailure?) -> DispatchGroup? {
        var group: DispatchGroup?
        var shouldInterrupt = false
        var shouldScheduleTeardown = false
        var effectiveReason = reason
        var failureToEmit: PlayerFailure?
        var attemptId: UInt64 = 0
        var tokenToDetach: UInt64?

        stateLock.lock()
        guard let session = activeSession, session.phase != .finished else {
            stateLock.unlock()
            return nil
        }

        group = session.completionGroup
        attemptId = session.params.attemptId
        session.acceptingInput = false

        if let emitFailure, !session.failedEventEmitted {
            session.failedEventEmitted = true
            failureToEmit = emitFailure
        }

        if session.stopRequested {
            // Already stopping — idempotent and serialized; never call LiStopConnection twice.
            stateLock.unlock()
            if let failureToEmit {
                emit(.failed(attemptId: attemptId, failure: failureToEmit, timestampNs: clock.nowNanoseconds()))
            }
            return group
        }

        session.stopRequested = true
        if case .userClosed = reason, session.phase == .starting {
            effectiveReason = .cancelledDuringStartup
        }
        session.stopReason = effectiveReason
        tokenToDetach = session.token

        switch session.phase {
        case .starting:
            // Must interrupt LiStartConnection and wait for it to return before starting another session.
            shouldInterrupt = true
        case .established:
            if !session.startReturned {
                // onConnectionStarted fired just before LiStartConnection returned; wait for
                // runStartConnection to return before calling LiStopConnection so start/stop
                // never execute concurrently.
                shouldInterrupt = true
            } else {
                session.phase = .stopping
                if !session.coreStopScheduledOrCalled {
                    session.coreStopScheduledOrCalled = true
                    shouldScheduleTeardown = true
                }
            }
        case .stopping, .finished:
            break
        }
        stateLock.unlock()

        if let tokenToDetach {
            // Stop accepting input and release all held keys/buttons/touches immediately on stop.
            inputController.setInputEnabled(false)
            // Detach immediately so stale C callbacks are dropped during teardown.
            backend.detachCallbacks(token: tokenToDetach)
        }

        if let failureToEmit {
            emit(.failed(attemptId: attemptId, failure: failureToEmit, timestampNs: clock.nowNanoseconds()))
        }

        if shouldInterrupt {
            backend.interruptConnection()
        } else if shouldScheduleTeardown {
            scheduleEstablishedTeardown(session: session, reason: effectiveReason)
        }

        return group
    }

    private func scheduleEstablishedTeardown(session: ActiveSession, reason: PlayerStopReason) {
        // Strong capture of `self` (the coordinator, NOT AppleStreamPlayer) guarantees teardown
        // always finishes and releases `completionGroup` and `sessionGate` even during player deinit.
        stopQueue.async {
            self.finalizeSessionResources(session: session, reason: reason, callCoreStop: true)
        }
    }

    private func finalizeSessionResources(
        session: ActiveSession,
        reason: PlayerStopReason,
        callCoreStop: Bool
    ) {
        inputController.setInputEnabled(false)
        backend.detachCallbacks(token: session.token)

        mediaControlLock.lock()
        inputController.setInputEnabled(false)
        decoder.shutdown()
        audioRenderer.cleanup()
        presenter.flushAndClear(sessionToken: session.token)

        if callCoreStop {
            backend.stopConnection()
        }

        // Re-flush after core stop in case any media frame raced right before detach.
        inputController.setInputEnabled(false)
        decoder.shutdown()
        audioRenderer.cleanup()
        presenter.flushAndClear(sessionToken: session.token)
        mediaControlLock.unlock()

        var snapshot: PlayerTimelineSnapshot?
        var shouldNotify = false

        stateLock.lock()
        if session.phase != .finished {
            session.phase = .finished
            session.acceptingInput = false
            session.isBackgroundSuspended = false
            session.awaitingResumeFirstFrame = false
            completedSessionsCount &+= 1
            snapshot = session.timeline.snapshot()
            if activeSession === session {
                activeSession = nil
            }
            shouldNotify = true
        }
        stateLock.unlock()

        if shouldNotify, let snapshot {
            sessionGate.release(attemptId: session.params.attemptId)
            emit(.stopped(
                attemptId: session.params.attemptId,
                reason: reason,
                timeline: snapshot,
                timestampNs: clock.nowNanoseconds()
            ))
            session.completionGroup.leave()
        }
    }

    private func currentStopReason(for session: ActiveSession, fallback: PlayerStopReason) -> PlayerStopReason {
        stateLock.lock()
        defer { stateLock.unlock() }
        return session.stopReason ?? fallback
    }

    // MARK: - Core & decoder callbacks

    private func makeCoreCallbacks(for session: ActiveSession) -> StreamingCoreCallbacks {
        let token = session.token
        let attemptId = session.params.attemptId

        return StreamingCoreCallbacks(
            onStageStarting: { [weak self] cbToken, stage, stageName in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                let isNet = ConnectionFailureClassifier.isNetworkStage(stage)
                self.emit(.stageStarting(
                    attemptId: attemptId,
                    stage: stage,
                    stageName: stageName,
                    isNetworkStage: isNet,
                    timestampNs: self.clock.nowNanoseconds()
                ))
            },
            onStageComplete: { _, _ in },
            onStageFailed: { [weak self] cbToken, stage, stageName, errorCode in
                guard let self else { return }
                let failure = ConnectionFailureClassifier.classifyStageFailure(
                    stage: stage,
                    stageName: stageName,
                    errorCode: errorCode
                )
                self.stateLock.lock()
                if let current = self.activeSession, current.token == cbToken, !current.stopRequested {
                    current.lastStageFailure = failure
                }
                self.stateLock.unlock()
            },
            onConnectionStarted: { [weak self] cbToken in
                guard let self else { return }
                let now = self.clock.nowNanoseconds()
                var elapsedMs: Double?
                var enabledInput = false
                self.stateLock.lock()
                if let current = self.activeSession, current.token == cbToken, !current.stopRequested {
                    if current.phase == .starting {
                        current.phase = .established
                        if !current.isBackgroundSuspended {
                            current.acceptingInput = true
                            enabledInput = true
                        }
                    }
                    elapsedMs = current.timeline.markConnectionEstablished(at: now)
                }
                self.stateLock.unlock()

                if enabledInput {
                    self.enableInputIfCurrent(token: cbToken)
                }

                if let elapsedMs {
                    self.emit(.connectionStarted(attemptId: attemptId, elapsedMs: elapsedMs, timestampNs: now))
                }
            },
            onConnectionTerminated: { [weak self] cbToken, errorCode, controlStreamLost in
                guard let self else { return }
                var receivedAnyVideo = false
                var firstFramePresented = false

                self.stateLock.lock()
                guard let current = self.activeSession, current.token == cbToken, !current.stopRequested else {
                    self.stateLock.unlock()
                    return
                }
                receivedAnyVideo = current.timeline.receivedVideoUnits > 0
                firstFramePresented = current.timeline.firstFramePresentedAtNs != nil
                self.stateLock.unlock()

                let failure = ConnectionFailureClassifier.classifyTermination(
                    errorCode: errorCode,
                    controlStreamLost: controlStreamLost,
                    receivedAnyVideoUnit: receivedAnyVideo,
                    firstFramePresented: firstFramePresented
                )

                if case .remoteGracefulTermination = failure.category {
                    _ = self.initiateStop(reason: .remoteClosed, emitFailure: nil)
                } else {
                    _ = self.initiateStop(reason: .failed(failure), emitFailure: failure)
                }
            },
            onLogMessage: { [weak self] cbToken, message in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                let trimmed = message.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !trimmed.isEmpty else { return }
                self.emit(.diagnosticLog(
                    attemptId: attemptId,
                    message: trimmed,
                    timestampNs: self.clock.nowNanoseconds()
                ))
            },
            onVideoSetup: { [weak self] cbToken, videoFormat, width, height, _ in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return -1 }
                guard let codec = AppleVideoCodec(limelightVideoFormat: videoFormat) else {
                    let failure = PlayerFailure(
                        category: .firstFrameDecodeFailed(osStatus: nil),
                        message: "不支持的视频编码格式（0x\(String(videoFormat, radix: 16))）。"
                    )
                    self.recordStageFailureIfActive(cbToken: cbToken, failure: failure)
                    return -1
                }

                let decoderCallbacks = VideoDecoderCallbacks(
                    onFrameDecoded: { [weak self] frame in
                        self?.handleDecodedFrame(token: token, attemptId: attemptId, frame: frame)
                    },
                    onFormatChanged: { [weak self] sessionToken, generation, newWidth, newHeight in
                        guard let self, self.isTokenCurrentAndActive(token), sessionToken == token else { return }
                        self.inputController.coordinateMapper.updateVideoSize(CGSize(width: newWidth, height: newHeight))
                        self.presenter.resetForFormatChange(sessionToken: sessionToken, generation: generation)
                        self.emit(.videoSizeChanged(
                            attemptId: attemptId,
                            width: newWidth,
                            height: newHeight,
                            timestampNs: self.clock.nowNanoseconds()
                        ))
                    },
                    onDecodeFailure: { [weak self] isFirstFrame, osStatus, message in
                        self?.handleLocalDecodeFailure(
                            token: token,
                            isFirstFrame: isFirstFrame,
                            osStatus: osStatus,
                            message: message
                        )
                    },
                    onFrameDropped: { [weak self] in
                        guard let self else { return }
                        self.stateLock.lock()
                        if let current = self.activeSession, current.token == token, !current.stopRequested {
                            current.timeline.recordFrameDropped()
                        }
                        self.stateLock.unlock()
                    }
                )

                let ok = self.decoder.configure(
                    sessionToken: token,
                    codec: codec,
                    initialWidth: Int(width),
                    initialHeight: Int(height),
                    callbacks: decoderCallbacks
                )
                if ok && self.isSessionBackgroundSuspended(cbToken) {
                    self.decoder.suspendForBackground()
                }
                return ok ? 0 : -1
            },
            onVideoStart: { _ in },
            onVideoStop: { [weak self] cbToken in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                self.decoder.shutdown()
            },
            onVideoCleanup: { [weak self] cbToken in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                self.decoder.shutdown()
                self.presenter.flushAndClear(sessionToken: cbToken)
            },
            onSubmitDecodeUnit: { [weak self] cbToken, unit in
                guard let self else { return .ok }
                self.stateLock.lock()
                guard let current = self.activeSession, current.token == cbToken, !current.stopRequested else {
                    self.stateLock.unlock()
                    return .ok
                }
                current.timeline.recordVideoUnitReceived()
                self.stateLock.unlock()

                return self.decoder.submit(unit)
            },
            onAudioInit: { [weak self] cbToken, _, opusConfig in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return -1 }
                let ok = self.audioRenderer.initialize(config: opusConfig)
                if ok && self.isSessionBackgroundSuspended(cbToken) {
                    self.audioRenderer.suspendForBackground()
                }
                return ok ? 0 : -1
            },
            onAudioStart: { [weak self] cbToken in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                // Always record playback intent in the renderer even if currently backgrounded;
                // `AVAudioEngineAudioRenderer` keeps hardware paused until foreground resumes.
                self.audioRenderer.start()
            },
            onAudioStop: { [weak self] cbToken in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                self.audioRenderer.stop()
            },
            onAudioCleanup: { [weak self] cbToken in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                self.audioRenderer.cleanup()
            },
            onAudioDecodeAndPlay: { [weak self] cbToken, packet in
                guard let self, self.isTokenCurrentAndActive(cbToken) else { return }
                self.audioRenderer.decodeAndPlay(packet: packet)
            }
        )
    }

    private func handleDecodedFrame(token: UInt64, attemptId: UInt64, frame: DecodedVideoFrame) {
        let decodeNow = clock.nowNanoseconds()
        var firstDecodeElapsedMs: Double?

        stateLock.lock()
        guard let current = activeSession, current.token == token, !current.stopRequested else {
            stateLock.unlock()
            return
        }
        firstDecodeElapsedMs = current.timeline.recordFrameDecoded(
            at: decodeNow,
            hardwareAccelerated: frame.hardwareAccelerated
        )
        stateLock.unlock()

        if let firstDecodeElapsedMs {
            emit(.firstFrameDecoded(
                attemptId: attemptId,
                width: frame.width,
                height: frame.height,
                hardwareAccelerated: frame.hardwareAccelerated,
                elapsedMs: firstDecodeElapsedMs,
                timestampNs: decodeNow
            ))
        }

        let enqueued = presenter.enqueue(
            frame,
            onEnqueued: { [weak self] enqueuedWidth, enqueuedHeight in
                guard let self else { return }
                let enqueueNow = self.clock.nowNanoseconds()
                var firstEnqueueElapsedMs: Double?

                self.stateLock.lock()
                if let active = self.activeSession, active.token == token, !active.stopRequested {
                    firstEnqueueElapsedMs = active.timeline.recordFrameEnqueued(at: enqueueNow)
                }
                self.stateLock.unlock()

                if let firstEnqueueElapsedMs {
                    self.emit(.firstFrameEnqueued(
                        attemptId: attemptId,
                        width: enqueuedWidth,
                        height: enqueuedHeight,
                        elapsedMs: firstEnqueueElapsedMs,
                        timestampNs: enqueueNow
                    ))
                }
            },
            onPresented: { [weak self] presentedWidth, presentedHeight in
                guard let self else { return }
                let presentNow = self.clock.nowNanoseconds()
                var firstPresentElapsedMs: Double?
                var resumedFirstFrame = false

                self.stateLock.lock()
                if let active = self.activeSession,
                   active.token == token,
                   !active.stopRequested,
                   !active.isBackgroundSuspended {
                    firstPresentElapsedMs = active.timeline.recordFramePresented(at: presentNow)
                    if firstPresentElapsedMs != nil {
                        active.awaitingResumeFirstFrame = false
                    } else if active.awaitingResumeFirstFrame {
                        active.awaitingResumeFirstFrame = false
                        resumedFirstFrame = true
                    }
                }
                self.stateLock.unlock()

                if let firstPresentElapsedMs {
                    self.emit(.firstFramePresented(
                        attemptId: attemptId,
                        width: presentedWidth,
                        height: presentedHeight,
                        elapsedMs: firstPresentElapsedMs,
                        timestampNs: presentNow
                    ))
                } else if resumedFirstFrame {
                    self.emit(.foregroundFirstFramePresented(
                        attemptId: attemptId,
                        width: presentedWidth,
                        height: presentedHeight,
                        timestampNs: presentNow
                    ))
                }
            }
        )

        if !enqueued {
            stateLock.lock()
            if let active = activeSession, active.token == token, !active.stopRequested {
                active.timeline.recordFrameDropped()
            }
            stateLock.unlock()
        }
    }

    private func handleLocalDecodeFailure(
        token: UInt64,
        isFirstFrame: Bool,
        osStatus: OSStatus,
        message: String
    ) {
        guard isTokenCurrentAndActive(token) else { return }
        let category: PlayerFailureCategory = isFirstFrame
            ? .firstFrameDecodeFailed(osStatus: osStatus)
            : .localDecodeFailed(osStatus: osStatus)
        let failure = PlayerFailure(category: category, message: message)
        _ = initiateStop(reason: .failed(failure), emitFailure: failure)
    }

    private func isTokenCurrentAndActive(_ token: UInt64) -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        guard let current = activeSession else { return false }
        return current.token == token && !current.stopRequested && current.phase != .finished
    }

    private func isSessionBackgroundSuspended(_ token: UInt64) -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        guard let current = activeSession, current.token == token else { return false }
        return current.isBackgroundSuspended
    }

    private func recordStageFailureIfActive(cbToken: UInt64, failure: PlayerFailure) {
        stateLock.lock()
        if let current = activeSession, current.token == cbToken, !current.stopRequested {
            current.lastStageFailure = failure
        }
        self.stateLock.unlock()
    }

    private func emit(_ event: PlayerEvent) {
        stateLock.lock()
        let handler = eventHandler
        stateLock.unlock()
        guard let handler else { return }
        eventQueue.async {
            handler(event)
        }
    }
}

/// Shared Apple native streaming player controller for iOS, iPadOS, and macOS.
///
/// Lifecycle guarantees (Issue #147):
/// 1. At most one active C streaming session in the process at a time.
/// 2. Every emitted event carries the #146 `attemptId`; late callbacks from older sessions are ignored.
/// 3. Tracks distinct milestones: connection established, first frame decoded, first frame enqueued,
///    and first frame presented. Business-level "first frame" corresponds strictly to presentation.
/// 4. Cancelling during startup invokes `LiInterruptConnection` and waits for `LiStartConnection`
///    to return before allowing a subsequent session to start.
/// 5. Stopping an established stream is serialized so `LiStopConnection` is called at most once,
///    and user-initiated stop / player deinit never deadlocks or depends on remote termination.
/// 6. Clearly distinguishes connection setup failure, missing video packets (`-100`/`-101`),
///    local decode failure, stream interruption, and user close.
public final class AppleStreamPlayer: @unchecked Sendable {
    private let coordinator: PlayerSessionCoordinator

    public init(
        backend: StreamingCoreBackend = ClientCoreStreamingBackend(),
        decoder: AppleVideoDecoding = VideoToolboxDecoder(),
        presenter: AppleVideoPresenting = AVSampleBufferDisplayLayerPresenter(),
        audioRenderer: AppleAudioRendering = AVAudioEngineAudioRenderer(),
        inputController: AppleInputController = AppleInputController(),
        clock: MonotonicClock = SystemMonotonicClock(),
        sessionGate: ProcessStreamingSessionGate = .shared
    ) {
        self.coordinator = PlayerSessionCoordinator(
            backend: backend,
            decoder: decoder,
            presenter: presenter,
            audioRenderer: audioRenderer,
            inputController: inputController,
            clock: clock,
            sessionGate: sessionGate
        )
    }

    deinit {
        coordinator.setEventHandler(nil)
        coordinator.stopAndWait()
    }

    public var inputController: AppleInputController {
        coordinator.inputController
    }

    public func setAudioMuted(_ muted: Bool) {
        coordinator.audioRenderer.setMuted(muted)
    }

    public var isAudioMuted: Bool {
        coordinator.audioRenderer.isMuted
    }

    public func setAudioVolume(_ volume: Float) {
        coordinator.audioRenderer.setVolume(volume)
    }

    public var audioVolume: Float {
        coordinator.audioRenderer.volume
    }

    public var audioDiagnostics: AudioDiagnosticsSnapshot {
        coordinator.audioRenderer.diagnostics
    }

    /// Releases any held keys, mouse buttons, touches, or non-neutral gamepad states when
    /// the host view loses focus or becomes inactive.
    public func handleFocusLost() {
        coordinator.inputController.releaseAllInputs(disableAfterRelease: false)
    }

    /// Suspends input, video decoding/presentation, and audio playback when the app enters background,
    /// clearing on-screen imagery so returning to foreground never flashes stale frames.
    public func handleDidEnterBackground() {
        coordinator.handleDidEnterBackground()
    }

    /// Resumes media pipelines, requests a fresh IDR keyframe, and re-enables input when returning
    /// to foreground — unless the session terminated while in background.
    public func handleWillEnterForeground() {
        coordinator.handleWillEnterForeground()
    }

    public var resourceDiagnostics: PlayerResourceDiagnostics {
        coordinator.resourceDiagnostics
    }

    public func setEventHandler(_ handler: (@Sendable (PlayerEvent) -> Void)?) {
        coordinator.setEventHandler(handler)
    }

    public var lifecycleState: PlayerLifecycleState {
        coordinator.lifecycleState
    }

    /// True only while an established session is active and not stopping.
    public var isAcceptingInput: Bool {
        coordinator.isAcceptingInput
    }

    public var currentTimeline: PlayerTimelineSnapshot? {
        coordinator.currentTimeline
    }

    /// Starts a new streaming attempt. Throws `sessionAlreadyActive` if another session is
    /// currently running, starting, or still winding down.
    public func start(with params: AppleStreamLaunchParameters) throws {
        try coordinator.start(with: params)
    }

    /// Requests an asynchronous user-initiated stop (or cancellation during startup).
    /// Safe to call multiple times; never relies on a remote termination callback.
    public func stop() {
        coordinator.stop()
    }

    /// Stops the active session (if any) and blocks until `LiStartConnection` (if in flight),
    /// serialized `LiStopConnection`, decoder shutdown, and presenter flush have all completed.
    public func stopAndWait() {
        coordinator.stopAndWait()
    }

    /// Waits for the currently active session (if any) to reach `.idle` without requesting a stop.
    public func waitUntilStopped() {
        coordinator.waitUntilStopped()
    }
}
