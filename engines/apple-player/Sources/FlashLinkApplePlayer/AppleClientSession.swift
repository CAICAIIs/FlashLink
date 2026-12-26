// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import Foundation

/// Process-wide single-seat phase reported by C ABI v1 (`fl_client_phase`).
public enum AppleClientSeatPhase: Sendable, Equatable {
    case idle
    case launching
    case player
    case unavailable
}

/// Errors thrown when acquiring the process-wide FlashLink client seat.
public enum AppleClientBeginError: Error, Sendable, Equatable, CustomStringConvertible {
    case invalidHost
    case busy
    case unavailable
    case invalidPairCode

    public var description: String {
        switch self {
        case .invalidHost:
            return "invalid target host address"
        case .busy:
            return "another FlashLink client session already holds the local seat"
        case .unavailable:
            return "FlashLink client core seat is unavailable"
        case .invalidPairCode:
            return "invalid 8-character WAN pairing code"
        }
    }
}

public enum AppleSessionPrepareMode: Int32, Sendable, Equatable {
    case connect = 1
    case retry = 2
    case retryDue = 3
    case reprepare = 4
}

public enum AppleSessionPlaybackRoute: Int32, Sendable, Equatable {
    case direct = 1
    case publicAddress = 2
    case bridge = 3
    case once = 4
}

public enum AppleSessionFallback: Int32, Sendable, Equatable {
    case none = 0
    case address = 1
    case bridge = 2
    case relay = 3
}

public enum AppleSessionPhase: Sendable, Equatable {
    case idle
    case preparing
    case authorizing
    case starting
    case waitingForFrame
    case playing
    case stopping
    case releasing
    case switching(AppleSessionFallback)
    case backoff
    case finished
}

public enum AppleSessionLinkPath: Sendable, Equatable {
    case lan
    case ip
    case publicAddress
    case directUdp
    case iceDirect
    case ipv4
    case ipv6
    case personalTurn
    case unknown
}

public enum AppleSessionCarrier: Sendable, Equatable {
    case native
    case bridgeV1
    case quicV2
}

public struct AppleSessionLink: Sendable, Equatable {
    public let path: AppleSessionLinkPath
    public let carrier: AppleSessionCarrier

    public init(path: AppleSessionLinkPath, carrier: AppleSessionCarrier) {
        self.path = path
        self.carrier = carrier
    }
}

public enum AppleSessionFailureKind: Sendable, Equatable {
    case cancelled
    case expired
    case pairingTimeout
    case identity
    case revoked
    case missingPairing
    case desktopMissing
    case busy
    case setup
    case protocolError
    case player
    case network
    case channel
}

public enum AppleSessionPlayerEvent: Int32, Sendable, Equatable {
    case connected = 1
    case firstFrame = 2
    case networkError = 3
    case playerError = 4
    case userClosed = 5
    case expirePlayer = 6
    case expireRecovery = 7
}

public enum AppleSessionPrepareResult: Sendable, Equatable {
    case prepared(generation: Int64)
    case expired
    case ignored
}

public enum AppleSessionAction: Sendable, Equatable {
    case ignored
    case accepted
    case expired
    case stop
    case tryAddress
    case tryBridge
    case tryRelay
    case recover(deadlineMs: Int64)
}

/// Sanitized, immutable snapshot of one session generation from Rust `lifecycle::Session`.
/// Never contains device names, pairing codes, credentials, or raw platform error text.
public struct AppleSessionSnapshot: Sendable, Equatable {
    public let sessionId: UInt64
    public let attemptGeneration: Int64
    public let phase: AppleSessionPhase
    public let link: AppleSessionLink?
    public let failure: AppleSessionFailureKind?
    public let retryCount: Int32
    public let deadlineMs: Int64
    public let retryAtMs: Int64
    public let canRetry: Bool
    public let canCancel: Bool
    public let needsPairCode: Bool

    /// Milliseconds remaining until the scheduled retry time, or `nil` when no retry is armed.
    public func retryDelayMs(at nowMs: Int64) -> Int64? {
        guard retryAtMs >= 0 else { return nil }
        return max(0, retryAtMs - nowMs)
    }

    init(raw: FlClientSessionSnapshot) {
        self.sessionId = raw.session_id
        self.attemptGeneration = Int64(clamping: raw.attempt_generation)
        self.phase = Self.decodePhase(raw.phase, switchingTo: raw.switching_to)
        self.link = Self.decodeLink(path: raw.path, carrier: raw.carrier)
        self.failure = Self.decodeFailure(raw.failure)
        self.retryCount = raw.retry_count
        self.deadlineMs = raw.deadline_ms
        self.retryAtMs = raw.retry_at_ms
        self.canRetry = raw.can_retry != 0
        self.canCancel = raw.can_cancel != 0
        self.needsPairCode = raw.needs_pair_code != 0
    }

    private static func decodePhase(_ phase: Int32, switchingTo: Int32) -> AppleSessionPhase {
        switch phase {
        case FL_CLIENT_SESSION_PHASE_IDLE:
            return .idle
        case FL_CLIENT_SESSION_PHASE_PREPARING:
            return .preparing
        case FL_CLIENT_SESSION_PHASE_AUTHORIZING:
            return .authorizing
        case FL_CLIENT_SESSION_PHASE_STARTING:
            return .starting
        case FL_CLIENT_SESSION_PHASE_WAITING_FOR_FRAME:
            return .waitingForFrame
        case FL_CLIENT_SESSION_PHASE_PLAYING:
            return .playing
        case FL_CLIENT_SESSION_PHASE_STOPPING:
            return .stopping
        case FL_CLIENT_SESSION_PHASE_RELEASING:
            return .releasing
        case FL_CLIENT_SESSION_PHASE_SWITCHING:
            return .switching(AppleSessionFallback(rawValue: switchingTo) ?? .none)
        case FL_CLIENT_SESSION_PHASE_BACKOFF:
            return .backoff
        case FL_CLIENT_SESSION_PHASE_FINISHED:
            return .finished
        default:
            return .idle
        }
    }

    private static func decodeLink(path: Int32, carrier: Int32) -> AppleSessionLink? {
        guard path != FL_CLIENT_PATH_NONE, carrier != FL_CLIENT_CARRIER_NONE else {
            return nil
        }
        let decodedPath: AppleSessionLinkPath
        switch path {
        case FL_CLIENT_PATH_LAN: decodedPath = .lan
        case FL_CLIENT_PATH_IP: decodedPath = .ip
        case FL_CLIENT_PATH_PUBLIC: decodedPath = .publicAddress
        case FL_CLIENT_PATH_DIRECT_UDP: decodedPath = .directUdp
        case FL_CLIENT_PATH_ICE_DIRECT: decodedPath = .iceDirect
        case FL_CLIENT_PATH_IPV4: decodedPath = .ipv4
        case FL_CLIENT_PATH_IPV6: decodedPath = .ipv6
        case FL_CLIENT_PATH_PERSONAL_TURN: decodedPath = .personalTurn
        default: decodedPath = .unknown
        }
        let decodedCarrier: AppleSessionCarrier
        switch carrier {
        case FL_CLIENT_CARRIER_NATIVE: decodedCarrier = .native
        case FL_CLIENT_CARRIER_BRIDGE_V1: decodedCarrier = .bridgeV1
        case FL_CLIENT_CARRIER_QUIC_V2: decodedCarrier = .quicV2
        default: return nil
        }
        return AppleSessionLink(path: decodedPath, carrier: decodedCarrier)
    }

    private static func decodeFailure(_ code: Int32) -> AppleSessionFailureKind? {
        switch code {
        case FL_CLIENT_FAILURE_NONE: return nil
        case FL_CLIENT_FAILURE_CANCELLED: return .cancelled
        case FL_CLIENT_FAILURE_EXPIRED: return .expired
        case FL_CLIENT_FAILURE_PAIRING_TIMEOUT: return .pairingTimeout
        case FL_CLIENT_FAILURE_IDENTITY: return .identity
        case FL_CLIENT_FAILURE_REVOKED: return .revoked
        case FL_CLIENT_FAILURE_MISSING_PAIRING: return .missingPairing
        case FL_CLIENT_FAILURE_DESKTOP_MISSING: return .desktopMissing
        case FL_CLIENT_FAILURE_BUSY: return .busy
        case FL_CLIENT_FAILURE_SETUP: return .setup
        case FL_CLIENT_FAILURE_PROTOCOL: return .protocolError
        case FL_CLIENT_FAILURE_PLAYER: return .player
        case FL_CLIENT_FAILURE_NETWORK: return .network
        case FL_CLIENT_FAILURE_CHANNEL: return .channel
        default: return .setup
        }
    }
}

/// Owns one process-wide FlashLink client seat and its Rust `lifecycle::Session` +
/// one-time WAN pair code state machine (`crates/client`, Issue #146).
///
/// Releasing or deallocating `AppleClientSession` automatically returns the local seat so
/// subsequent sessions can start cleanly.
public final class AppleClientSession: @unchecked Sendable {
    public let requestId: Int64
    public let normalizedTarget: String

    private let lock = NSLock()
    private var seatReleased = false

    public static var currentSeatPhase: AppleClientSeatPhase {
        switch fl_client_phase() {
        case 0: return .idle
        case 1: return .launching
        case 2: return .player
        default: return .unavailable
        }
    }

    /// Acquires the single local seat for `host` (IPv4, IPv6, hostname, or optional `:port`).
    public init(host: String) throws {
        let id: Int64 = withUTF8Bytes(host) { ptr, len in
            fl_client_begin(ptr, len)
        }
        switch id {
        case 1...:
            self.requestId = id
        case -1:
            throw AppleClientBeginError.invalidHost
        case -2:
            throw AppleClientBeginError.busy
        default:
            throw AppleClientBeginError.unavailable
        }

        var buf = [UInt8](repeating: 0, count: 1024)
        let written = buf.withUnsafeMutableBufferPointer { out in
            fl_client_target(id, out.baseAddress, out.count)
        }
        if written > 0 {
            self.normalizedTarget = String(decoding: buf.prefix(Int(written)), as: UTF8.self)
        } else {
            self.normalizedTarget = host
        }
    }

    /// Acquires the single local seat and stages a one-time 8-character WAN pairing code before
    /// the first preparation attempt. Rejects malformed codes without disturbing an idle seat.
    public static func beginPairCode(
        rawCode: String,
        placeholderHost: String = "wan-pair.flashlink.local"
    ) throws -> AppleClientSession {
        guard AppleRustClientCore.normalizePairCode(rawCode) != nil else {
            throw AppleClientBeginError.invalidPairCode
        }
        let session = try AppleClientSession(host: placeholderHost)
        guard session.stagePairCode(rawCode) else {
            _ = session.releaseSeat(failed: true)
            throw AppleClientBeginError.invalidPairCode
        }
        return session
    }

    deinit {
        _ = releaseSeat(failed: false)
    }

    /// Marks the native player UI as foregrounded on the v1 seat (`fl_client_event(..., 1)`).
    @discardableResult
    public func markPlayerOpened() -> Bool {
        fl_client_event(requestId, 1) == 1
    }

    /// Releases the process-wide local seat (`2` returned or `3` failed). Idempotent.
    @discardableResult
    public func releaseSeat(failed: Bool = false) -> Bool {
        lock.lock()
        if seatReleased {
            lock.unlock()
            return false
        }
        seatReleased = true
        lock.unlock()
        return fl_client_event(requestId, failed ? 3 : 2) == 1
    }

    // MARK: - One-time WAN pairing code

    @discardableResult
    public func stagePairCode(_ rawCode: String) -> Bool {
        let ok: Int32 = withUTF8Bytes(rawCode) { ptr, len in
            fl_client_session_stage_pair_code(requestId, ptr, len)
        }
        return ok == 1
    }

    /// Consumes the staged one-time pair code at most once during `Preparing`.
    public func redeemPairCode(attempt: Int64) -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_PAIR_CODE_LEN))
        let written = out.withUnsafeMutableBufferPointer { buf in
            fl_client_session_redeem_pair_code(requestId, attempt, buf.baseAddress, buf.count)
        }
        guard written == FL_CLIENT_PAIR_CODE_LEN else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    /// Commits a verified paired host identity (64 lowercase hex chars), dropping any staged code.
    @discardableResult
    public func commitPairing(attempt: Int64, hostId: String, hostName: String? = nil) -> Bool {
        let ok: Int32 = withUTF8Bytes(hostId) { idPtr, idLen in
            withOptionalUTF8Bytes(hostName) { namePtr, nameLen in
                fl_client_session_commit_pairing(requestId, attempt, idPtr, idLen, namePtr, nameLen)
            }
        }
        return ok == 1
    }

    public func committedHostId() -> String? {
        var out = [UInt8](repeating: 0, count: Int(FL_CLIENT_FINGERPRINT_HEX_LEN))
        let written = out.withUnsafeMutableBufferPointer { buf in
            fl_client_session_committed_host_id(requestId, buf.baseAddress, buf.count)
        }
        guard written == FL_CLIENT_FINGERPRINT_HEX_LEN else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    public func committedHostName() -> String? {
        var out = [UInt8](repeating: 0, count: 1024)
        let written = out.withUnsafeMutableBufferPointer { buf in
            fl_client_session_committed_host_name(requestId, buf.baseAddress, buf.count)
        }
        guard written > 0 else { return nil }
        return String(decoding: out.prefix(Int(written)), as: UTF8.self)
    }

    // MARK: - Lifecycle state machine

    public func prepare(
        previousAttempt: Int64 = 0,
        mode: AppleSessionPrepareMode,
        nowMs: Int64
    ) -> AppleSessionPrepareResult {
        let result = fl_client_session_prepare(requestId, previousAttempt, mode.rawValue, nowMs)
        if result > 0 {
            return .prepared(generation: result)
        }
        if result == Int64(FL_CLIENT_ACTION_EXPIRED) {
            return .expired
        }
        return .ignored
    }

    @discardableResult
    public func authorizing(attempt: Int64) -> Bool {
        fl_client_session_authorizing(requestId, attempt) == 1
    }

    public func openLink(
        attempt: Int64,
        route: AppleSessionPlaybackRoute,
        selected: String,
        nowMs: Int64
    ) -> AppleSessionAction {
        let raw: Int64 = withUTF8Bytes(selected) { ptr, len in
            fl_client_session_open_link(requestId, attempt, route.rawValue, nowMs, ptr, len)
        }
        return Self.decodeAction(raw)
    }

    public func preparationFailed(
        attempt: Int64,
        nowMs: Int64,
        kind: ApplePreparationFailureKind,
        alternative: AppleSessionFallback = .none
    ) -> AppleSessionAction {
        let raw = fl_client_session_preparation_failed(
            requestId,
            attempt,
            nowMs,
            kind.rawValue,
            alternative.rawValue
        )
        return Self.decodeAction(raw)
    }

    public func recordEvent(
        attempt: Int64,
        kind: AppleSessionPlayerEvent,
        nowMs: Int64,
        relayAvailable: Bool = false
    ) -> AppleSessionAction {
        let raw = fl_client_session_event(
            requestId,
            attempt,
            kind.rawValue,
            nowMs,
            relayAvailable ? 1 : 0
        )
        return Self.decodeAction(raw)
    }

    public func isPlayerActive(attempt: Int64) -> Bool {
        fl_client_session_active(requestId, attempt) == 1
    }

    public func finished(
        attempt: Int64,
        nowMs: Int64,
        resume: Bool,
        immediateRelay: Bool = false
    ) -> AppleSessionAction {
        let raw = fl_client_session_finished(
            requestId,
            attempt,
            nowMs,
            resume ? 1 : 0,
            immediateRelay ? 1 : 0
        )
        return Self.decodeAction(raw)
    }

    @discardableResult
    public func cancel(attempt: Int64, nowMs: Int64) -> AppleSessionAction {
        let raw = fl_client_session_cancel(requestId, attempt, nowMs)
        return Self.decodeAction(raw)
    }

    public func snapshot(attempt: Int64) -> AppleSessionSnapshot? {
        var raw = FlClientSessionSnapshot()
        guard fl_client_session_snapshot(requestId, attempt, &raw) == 1 else {
            return nil
        }
        return AppleSessionSnapshot(raw: raw)
    }

    private static func decodeAction(_ raw: Int64) -> AppleSessionAction {
        if raw > 0 {
            return .recover(deadlineMs: raw)
        }
        if raw == Int64(FL_CLIENT_ACTION_ACCEPTED) {
            return .accepted
        }
        if raw == Int64(FL_CLIENT_ACTION_EXPIRED) {
            return .expired
        }
        if raw == Int64(FL_CLIENT_ACTION_STOP) {
            return .stop
        }
        if raw == Int64(FL_CLIENT_ACTION_TRY_BRIDGE) {
            return .tryBridge
        }
        if raw == Int64(FL_CLIENT_ACTION_TRY_RELAY) {
            return .tryRelay
        }
        if raw == Int64(FL_CLIENT_ACTION_TRY_ADDRESS) {
            return .tryAddress
        }
        return .ignored
    }
}
