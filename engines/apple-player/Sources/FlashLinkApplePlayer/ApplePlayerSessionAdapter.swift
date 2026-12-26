// SPDX-License-Identifier: GPL-3.0-only

import Foundation

/// Errors thrown when admitting a playback attempt through `ApplePlayerSessionAdapter`.
public enum ApplePlayerSessionError: Error, Sendable, Equatable, CustomStringConvertible {
    case alreadyBound(activePlayerAttemptId: UInt64)
    case linkNotAdmitted(AppleSessionAction)
    case mismatchedLaunchAttemptId(expected: UInt64, actual: UInt64)

    public var description: String {
        switch self {
        case let .alreadyBound(activeId):
            return "another playback attempt (#\(activeId)) is still bound to this adapter"
        case let .linkNotAdmitted(action):
            return "Rust session core rejected playback admission (\(action))"
        case let .mismatchedLaunchAttemptId(expected, actual):
            return "launch parameters attemptId (\(actual)) does not match bound token (\(expected))"
        }
    }
}

/// Lifecycle updates emitted by `ApplePlayerSessionAdapter` as `AppleStreamPlayer`
/// drives Rust's unified `lifecycle::Session` (#146).
public enum ApplePlayerSessionUpdate: Sendable, Equatable {
    case playerConnected(attempt: Int64, snapshot: AppleSessionSnapshot?)
    /// Emitted ONLY when `firstFramePresented` commits the route in Rust.
    case routeCommitted(attempt: Int64, snapshot: AppleSessionSnapshot?)
    /// Provisional action returned when `.failed` or a player recovery timeout is recorded;
    /// callers must wait for `.attemptFinished` before switching routes or arming retries.
    case playerFailureRecorded(
        attempt: Int64,
        event: AppleSessionPlayerEvent,
        action: AppleSessionAction,
        failure: PlayerFailure,
        snapshot: AppleSessionSnapshot?
    )
    case recoveryExpiredInPlayer(attempt: Int64, snapshot: AppleSessionSnapshot?)
    /// Final post-teardown result after `AppleStreamPlayer` emitted `.stopped` and Rust
    /// acknowledged `finished(...)`.
    case attemptFinished(
        attempt: Int64,
        action: AppleSessionAction,
        reason: PlayerStopReason,
        snapshot: AppleSessionSnapshot?
    )
}

private final class AdapterAttemptTokenGenerator: @unchecked Sendable {
    static let shared = AdapterAttemptTokenGenerator()
    private let lock = NSLock()
    private var nextToken: UInt64 = 1

    func next() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        let value = nextToken
        nextToken &+= 1
        if nextToken == 0 { nextToken = 1 }
        return value
    }
}

/// Bridges `AppleStreamPlayer` (Issue #147) to the unified Rust `lifecycle::Session` (Issue #146).
///
/// Enforces every Apple/Rust session contract documented in `MACOS.md`:
/// - Allocates a unique non-zero `UInt64` `attemptId` per admitted Rust `(requestId, generation)`
///   and discards any stale or mismatched player events.
/// - Maps `.connectionStarted` -> `Connected`, and ONLY `.firstFramePresented` -> `FirstFrame`
///   (`.firstFrameDecoded`, `.firstFrameEnqueued`, and `.foregroundFirstFramePresented` remain
///   diagnostic milestones and never commit routes or reset recovery budgets).
/// - Routes local decode failures and non-transport setup refusals to `PlayerError` (suppressing
///   network retry/relay fallback), network/video-delivery/control-loss failures to `NetworkError`,
///   and user close / startup cancellation / remote graceful termination to `UserClosed`.
/// - Calls `session.finished(...)` only after `AppleStreamPlayer` finishes teardown and emits `.stopped`.
public final class ApplePlayerSessionAdapter: @unchecked Sendable {
    private struct ActiveBinding {
        let playerAttemptId: UInt64
        let session: AppleClientSession
        let attempt: Int64
        let relayAvailable: Bool
        let immediateRelay: Bool
        var recordedTerminalEvent = false
        var lastFailureWasNetwork = false
        var suppressResume = false
    }

    public let player: AppleStreamPlayer
    private let clock: MonotonicClock
    private let lock = NSLock()

    private var activeBinding: ActiveBinding?
    private var updateHandler: (@Sendable (ApplePlayerSessionUpdate) -> Void)?
    private var playerEventObserver: (@Sendable (PlayerEvent) -> Void)?

    public init(
        player: AppleStreamPlayer,
        clock: MonotonicClock = SystemMonotonicClock()
    ) {
        self.player = player
        self.clock = clock
        self.player.setEventHandler { [weak self] event in
            self?.handlePlayerEvent(event)
        }
    }

    deinit {
        player.setEventHandler(nil)
    }

    public func setUpdateHandler(_ handler: (@Sendable (ApplePlayerSessionUpdate) -> Void)?) {
        lock.lock()
        updateHandler = handler
        lock.unlock()
    }

    /// Optional pass-through observer for raw `PlayerEvent`s belonging to the currently bound attempt.
    public func setPlayerEventObserver(_ observer: (@Sendable (PlayerEvent) -> Void)?) {
        lock.lock()
        playerEventObserver = observer
        lock.unlock()
    }

    public var boundAttempt: (playerAttemptId: UInt64, requestId: Int64, attempt: Int64)? {
        lock.lock()
        defer { lock.unlock() }
        guard let binding = activeBinding else { return nil }
        return (binding.playerAttemptId, binding.session.requestId, binding.attempt)
    }

    /// Admits a verified link in Rust and starts `AppleStreamPlayer` under a unique non-zero
    /// `playerAttemptId` bound to `(session.requestId, attempt)`.
    @discardableResult
    public func startPlayback(
        session: AppleClientSession,
        attempt: Int64,
        route: AppleSessionPlaybackRoute,
        selectedPath: String,
        relayAvailable: Bool = false,
        immediateRelay: Bool = false,
        nowMs: Int64? = nil,
        makeLaunchParameters: (UInt64) -> AppleStreamLaunchParameters
    ) throws -> UInt64 {
        let admitNowMs = nowMs ?? Self.nanosToMillis(clock.nowNanoseconds())

        lock.lock()
        if let existing = activeBinding {
            let activeId = existing.playerAttemptId
            lock.unlock()
            throw ApplePlayerSessionError.alreadyBound(activePlayerAttemptId: activeId)
        }
        let playerAttemptId = AdapterAttemptTokenGenerator.shared.next()
        let binding = ActiveBinding(
            playerAttemptId: playerAttemptId,
            session: session,
            attempt: attempt,
            relayAvailable: relayAvailable,
            immediateRelay: immediateRelay
        )
        activeBinding = binding
        lock.unlock()

        let params = makeLaunchParameters(playerAttemptId)
        guard params.attemptId == playerAttemptId else {
            clearBindingIfMatching(playerAttemptId)
            throw ApplePlayerSessionError.mismatchedLaunchAttemptId(
                expected: playerAttemptId,
                actual: params.attemptId
            )
        }

        let admission = session.openLink(
            attempt: attempt,
            route: route,
            selected: selectedPath,
            nowMs: admitNowMs
        )
        guard admission == .accepted else {
            clearBindingIfMatching(playerAttemptId)
            throw ApplePlayerSessionError.linkNotAdmitted(admission)
        }

        _ = session.markPlayerOpened()
        player.setEventHandler { [weak self] event in
            self?.handlePlayerEvent(event)
        }

        do {
            try player.start(with: params)
        } catch {
            clearBindingIfMatching(playerAttemptId)
            let failNowMs = Self.nanosToMillis(clock.nowNanoseconds())
            _ = session.recordEvent(attempt: attempt, kind: .playerError, nowMs: failNowMs, relayAvailable: false)
            _ = session.finished(attempt: attempt, nowMs: failNowMs, resume: false, immediateRelay: false)
            throw error
        }

        return playerAttemptId
    }

    /// Requests asynchronous player stop and suppresses automatic recovery / fallback when `.stopped` arrives.
    public func stopActivePlayback() {
        lock.lock()
        activeBinding?.suppressResume = true
        lock.unlock()
        player.stop()
    }

    /// Stops the active player synchronously and suppresses automatic recovery / fallback.
    public func stopActivePlaybackAndWait() {
        lock.lock()
        activeBinding?.suppressResume = true
        lock.unlock()
        player.stopAndWait()
    }

    /// Notifies Rust that the recovery budget timer expired while waiting for first frame in the player.
    /// Triggers `player.stop()` when Rust returns `.expired`.
    @discardableResult
    public func notifyPlayerRecoveryTimeout(nowMs: Int64? = nil) -> AppleSessionAction {
        lock.lock()
        guard let binding = activeBinding else {
            lock.unlock()
            return .ignored
        }
        let handler = updateHandler
        lock.unlock()

        let effectiveNowMs = nowMs ?? Self.nanosToMillis(clock.nowNanoseconds())
        let action = binding.session.recordEvent(
            attempt: binding.attempt,
            kind: .expirePlayer,
            nowMs: effectiveNowMs,
            relayAvailable: false
        )
        if action == .expired {
            lock.lock()
            if activeBinding?.playerAttemptId == binding.playerAttemptId {
                activeBinding?.recordedTerminalEvent = true
                activeBinding?.lastFailureWasNetwork = false
            }
            lock.unlock()
            let snap = binding.session.snapshot(attempt: binding.attempt)
            handler?(.recoveryExpiredInPlayer(attempt: binding.attempt, snapshot: snap))
            player.stop()
        }
        return action
    }

    /// Maps an `AppleStreamPlayer` failure into the unified `#146` player event taxonomy,
    /// aligned with Windows (`tools/win-player/connection_events.hpp`) and Android (`FlashLinkGame.java`).
    public static func classifyFailure(_ failure: PlayerFailure) -> AppleSessionPlayerEvent {
        switch failure.category {
        case .remoteGracefulTermination:
            return .userClosed
        case .firstFrameDecodeFailed, .localDecodeFailed:
            return .playerError
        case let .connectionFailed(_, _, isTransportError):
            return isTransportError ? .networkError : .playerError
        case .noVideoTraffic, .noCompleteVideoFrame:
            return .networkError
        case let .streamInterrupted(errorCode, controlStreamLost):
            if controlStreamLost &&
                (errorCode == -1 || ConnectionFailureClassifier.isPosixTransportError(errorCode)) {
                return .networkError
            }
            return .playerError
        }
    }

    // MARK: - Player event dispatch

    private func handlePlayerEvent(_ event: PlayerEvent) {
        lock.lock()
        guard let binding = activeBinding, binding.playerAttemptId == event.attemptId else {
            lock.unlock()
            return
        }
        let updateObserver = updateHandler
        let rawObserver = playerEventObserver
        lock.unlock()

        rawObserver?(event)

        switch event {
        case let .connectionStarted(_, _, timestampNs):
            let nowMs = Self.nanosToMillis(timestampNs)
            let action = binding.session.recordEvent(
                attempt: binding.attempt,
                kind: .connected,
                nowMs: nowMs,
                relayAvailable: false
            )
            if action == .accepted {
                let snap = binding.session.snapshot(attempt: binding.attempt)
                updateObserver?(.playerConnected(attempt: binding.attempt, snapshot: snap))
            }

        case let .firstFramePresented(_, _, _, _, timestampNs):
            // Only confirmed on-screen presentation commits the route in Rust (#146 / #147).
            let nowMs = Self.nanosToMillis(timestampNs)
            let action = binding.session.recordEvent(
                attempt: binding.attempt,
                kind: .firstFrame,
                nowMs: nowMs,
                relayAvailable: false
            )
            let snap = binding.session.snapshot(attempt: binding.attempt)
            if action == .accepted {
                updateObserver?(.routeCommitted(attempt: binding.attempt, snapshot: snap))
            } else if action == .expired {
                lock.lock()
                if activeBinding?.playerAttemptId == binding.playerAttemptId {
                    activeBinding?.recordedTerminalEvent = true
                    activeBinding?.lastFailureWasNetwork = false
                }
                lock.unlock()
                updateObserver?(.recoveryExpiredInPlayer(attempt: binding.attempt, snapshot: snap))
                player.stop()
            }

        case let .failed(_, failure, timestampNs):
            let eventKind = Self.classifyFailure(failure)
            let isNetwork = (eventKind == .networkError)
            let nowMs = Self.nanosToMillis(timestampNs)

            lock.lock()
            if activeBinding?.playerAttemptId == binding.playerAttemptId {
                activeBinding?.recordedTerminalEvent = true
                activeBinding?.lastFailureWasNetwork = isNetwork
            }
            lock.unlock()

            let action = binding.session.recordEvent(
                attempt: binding.attempt,
                kind: eventKind,
                nowMs: nowMs,
                relayAvailable: isNetwork && binding.relayAvailable
            )
            let snap = binding.session.snapshot(attempt: binding.attempt)
            updateObserver?(.playerFailureRecorded(
                attempt: binding.attempt,
                event: eventKind,
                action: action,
                failure: failure,
                snapshot: snap
            ))

        case let .stopped(_, reason, _, timestampNs):
            let nowMs = Self.nanosToMillis(timestampNs)

            lock.lock()
            let finalBinding: ActiveBinding?
            if activeBinding?.playerAttemptId == binding.playerAttemptId {
                finalBinding = activeBinding
                activeBinding = nil
            } else {
                finalBinding = nil
            }
            lock.unlock()

            guard let finalBinding else { return }

            let resume: Bool
            switch reason {
            case .userClosed, .cancelledDuringStartup, .remoteClosed:
                if !finalBinding.recordedTerminalEvent {
                    _ = finalBinding.session.recordEvent(
                        attempt: finalBinding.attempt,
                        kind: .userClosed,
                        nowMs: nowMs,
                        relayAvailable: false
                    )
                }
                resume = false

            case let .failed(failure):
                let isNetwork: Bool
                if finalBinding.recordedTerminalEvent {
                    isNetwork = finalBinding.lastFailureWasNetwork
                } else {
                    let eventKind = Self.classifyFailure(failure)
                    isNetwork = (eventKind == .networkError)
                    _ = finalBinding.session.recordEvent(
                        attempt: finalBinding.attempt,
                        kind: eventKind,
                        nowMs: nowMs,
                        relayAvailable: isNetwork && finalBinding.relayAvailable
                    )
                }
                resume = isNetwork && !finalBinding.suppressResume
            }

            let action = finalBinding.session.finished(
                attempt: finalBinding.attempt,
                nowMs: nowMs,
                resume: resume,
                immediateRelay: resume && finalBinding.immediateRelay
            )
            let snap = finalBinding.session.snapshot(attempt: finalBinding.attempt)
            updateObserver?(.attemptFinished(
                attempt: finalBinding.attempt,
                action: action,
                reason: reason,
                snapshot: snap
            ))

        case .stageStarting,
             .firstFrameDecoded,
             .firstFrameEnqueued,
             .videoSizeChanged,
             .backgroundSuspended,
             .foregroundResumed,
             .foregroundFirstFramePresented,
             .diagnosticLog:
            // Diagnostic and resume milestones never emit FirstFrame or mutate Rust session phase.
            break
        }
    }

    private func clearBindingIfMatching(_ playerAttemptId: UInt64) {
        lock.lock()
        if activeBinding?.playerAttemptId == playerAttemptId {
            activeBinding = nil
        }
        lock.unlock()
    }

    private static func nanosToMillis(_ nanos: UInt64) -> Int64 {
        let ms = nanos / 1_000_000
        return Int64(min(ms, UInt64(Int64.max)))
    }
}
