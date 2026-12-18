// SPDX-License-Identifier: GPL-3.0-only

import Foundation

/// Monotonic nanosecond clock abstraction so lifecycle timing can be tested deterministically.
public protocol MonotonicClock: Sendable {
    func nowNanoseconds() -> UInt64
}

public struct SystemMonotonicClock: MonotonicClock {
    public init() {}

    public func nowNanoseconds() -> UInt64 {
        DispatchTime.now().uptimeNanoseconds
    }
}

/// Immutable snapshot of startup milestones and frame counters:
/// 1. connectionEstablishedAtNs  (建流完成)
/// 2. firstFrameDecodedAtNs      (首帧解码成功)
/// 3. firstFrameEnqueuedAtNs     (首帧入队显示层，不代表已上屏)
/// 4. firstFramePresentedAtNs    (首帧确认上屏呈现 — 业务层首帧以此为准)
public struct PlayerTimelineSnapshot: Sendable, Equatable {
    public let attemptId: UInt64
    public let startedAtNs: UInt64
    public let connectionEstablishedAtNs: UInt64?
    public let firstFrameDecodedAtNs: UInt64?
    public let firstFrameEnqueuedAtNs: UInt64?
    public let firstFramePresentedAtNs: UInt64?
    public let receivedVideoUnits: UInt64
    public let decodedFrames: UInt64
    public let enqueuedFrames: UInt64
    public let presentedFrames: UInt64
    public let droppedFrames: UInt64
    public let usingHardwareDecoder: Bool?

    public var connectionElapsedMs: Double? {
        connectionEstablishedAtNs.map { Double($0 &- startedAtNs) / 1_000_000.0 }
    }

    public var firstFrameDecodeElapsedMs: Double? {
        firstFrameDecodedAtNs.map { Double($0 &- startedAtNs) / 1_000_000.0 }
    }

    public var firstFrameEnqueueElapsedMs: Double? {
        firstFrameEnqueuedAtNs.map { Double($0 &- startedAtNs) / 1_000_000.0 }
    }

    public var firstFramePresentElapsedMs: Double? {
        firstFramePresentedAtNs.map { Double($0 &- startedAtNs) / 1_000_000.0 }
    }

    /// Distinguishes "no video packets arrived" from "packets arrived but local decoding failed".
    public var hasReceivedAnyVideoUnit: Bool {
        receivedVideoUnits > 0
    }
}

/// Mutable timeline tracker owned inside the player's synchronized state.
struct PlayerTimelineTracker {
    let attemptId: UInt64
    let startedAtNs: UInt64
    private(set) var connectionEstablishedAtNs: UInt64?
    private(set) var firstFrameDecodedAtNs: UInt64?
    private(set) var firstFrameEnqueuedAtNs: UInt64?
    private(set) var firstFramePresentedAtNs: UInt64?
    private(set) var receivedVideoUnits: UInt64 = 0
    private(set) var decodedFrames: UInt64 = 0
    private(set) var enqueuedFrames: UInt64 = 0
    private(set) var presentedFrames: UInt64 = 0
    private(set) var droppedFrames: UInt64 = 0
    private(set) var usingHardwareDecoder: Bool?

    init(attemptId: UInt64, startedAtNs: UInt64) {
        self.attemptId = attemptId
        self.startedAtNs = startedAtNs
    }

    mutating func markConnectionEstablished(at timestampNs: UInt64) -> Double? {
        guard connectionEstablishedAtNs == nil else { return nil }
        connectionEstablishedAtNs = timestampNs
        return Double(timestampNs &- startedAtNs) / 1_000_000.0
    }

    mutating func recordVideoUnitReceived() {
        receivedVideoUnits &+= 1
    }

    mutating func recordFrameDecoded(at timestampNs: UInt64, hardwareAccelerated: Bool?) -> Double? {
        decodedFrames &+= 1
        usingHardwareDecoder = hardwareAccelerated
        guard firstFrameDecodedAtNs == nil else { return nil }
        firstFrameDecodedAtNs = timestampNs
        return Double(timestampNs &- startedAtNs) / 1_000_000.0
    }

    mutating func recordFrameEnqueued(at timestampNs: UInt64) -> Double? {
        enqueuedFrames &+= 1
        guard firstFrameEnqueuedAtNs == nil else { return nil }
        firstFrameEnqueuedAtNs = timestampNs
        return Double(timestampNs &- startedAtNs) / 1_000_000.0
    }

    mutating func recordFramePresented(at timestampNs: UInt64) -> Double? {
        presentedFrames &+= 1
        guard firstFramePresentedAtNs == nil else { return nil }
        firstFramePresentedAtNs = timestampNs
        return Double(timestampNs &- startedAtNs) / 1_000_000.0
    }

    mutating func recordFrameDropped() {
        droppedFrames &+= 1
    }

    func snapshot() -> PlayerTimelineSnapshot {
        PlayerTimelineSnapshot(
            attemptId: attemptId,
            startedAtNs: startedAtNs,
            connectionEstablishedAtNs: connectionEstablishedAtNs,
            firstFrameDecodedAtNs: firstFrameDecodedAtNs,
            firstFrameEnqueuedAtNs: firstFrameEnqueuedAtNs,
            firstFramePresentedAtNs: firstFramePresentedAtNs,
            receivedVideoUnits: receivedVideoUnits,
            decodedFrames: decodedFrames,
            enqueuedFrames: enqueuedFrames,
            presentedFrames: presentedFrames,
            droppedFrames: droppedFrames,
            usingHardwareDecoder: usingHardwareDecoder
        )
    }
}
