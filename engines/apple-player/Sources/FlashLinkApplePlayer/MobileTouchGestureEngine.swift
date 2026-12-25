// SPDX-License-Identifier: GPL-3.0-only

import CoreGraphics
import Foundation

/// High-level pointer interaction mode for touch-first devices (iPhone & iPad).
public enum ApplePointerInteractionMode: String, Sendable, CaseIterable, Equatable {
    /// Direct touch: finger position maps directly to remote desktop coordinates,
    /// with long-press right-click, two-finger right-click/scroll, and pinch zoom.
    case directTouch
    /// Laptop-style relative trackpad: single-finger move slides the remote cursor,
    /// tap clicks left, long-press or double-tap-and-hold drags, two-finger taps
    /// right-click, two-finger drags scroll (or pan while zoomed), and pinch zooms.
    case trackpad
}

/// Tuning parameters for mobile touch, trackpad, scroll, and pinch-zoom recognition.
public struct MobileGestureConfiguration: Sendable, Equatable {
    public var tapSlopPoints: CGFloat
    public var longPressDuration: TimeInterval
    public var twoFingerTapMaxDuration: TimeInterval
    public var doubleTapDragMaxInterval: TimeInterval
    public var trackpadSensitivity: CGFloat
    public var scrollUnitsPerPoint: CGFloat
    public var naturalScrolling: Bool
    public var minPinchSpanDeltaPoints: CGFloat
    public var maxZoomScale: CGFloat

    public init(
        tapSlopPoints: CGFloat = 12,
        longPressDuration: TimeInterval = 0.45,
        twoFingerTapMaxDuration: TimeInterval = 0.32,
        doubleTapDragMaxInterval: TimeInterval = 0.28,
        trackpadSensitivity: CGFloat = 1.25,
        scrollUnitsPerPoint: CGFloat = 3.75,
        naturalScrolling: Bool = true,
        minPinchSpanDeltaPoints: CGFloat = 14,
        maxZoomScale: CGFloat = VideoViewportTransform.defaultMaxScale
    ) {
        self.tapSlopPoints = tapSlopPoints
        self.longPressDuration = longPressDuration
        self.twoFingerTapMaxDuration = twoFingerTapMaxDuration
        self.doubleTapDragMaxInterval = doubleTapDragMaxInterval
        self.trackpadSensitivity = trackpadSensitivity
        self.scrollUnitsPerPoint = scrollUnitsPerPoint
        self.naturalScrolling = naturalScrolling
        self.minPinchSpanDeltaPoints = minPinchSpanDeltaPoints
        self.maxZoomScale = maxZoomScale
    }
}

/// Optional UI feedback hooks driven by `MobileTouchGestureEngine`.
public protocol MobileGestureFeedbackDelegate: AnyObject {
    func mobileGestureDidUpdateViewport(_ transform: VideoViewportTransform)
    func mobileGestureDidTriggerLongPressFeedback()
    func mobileGestureDidMapPoint(_ point: MappedVideoPoint)
}

public extension MobileGestureFeedbackDelegate {
    func mobileGestureDidUpdateViewport(_ transform: VideoViewportTransform) {}
    func mobileGestureDidTriggerLongPressFeedback() {}
    func mobileGestureDidMapPoint(_ point: MappedVideoPoint) {}
}

/// Pure-Swift touch, trackpad, scroll, and pinch-zoom state machine shared between
/// UIKit host views on iOS/iPadOS and deterministic macOS unit tests.
///
/// Must be driven from a single UI/main-thread context. Switching modes, cancelling touches,
/// or resetting guarantees that no remote mouse button or gesture state remains held.
public final class MobileTouchGestureEngine {
    public let inputController: AppleInputController
    public weak var feedbackDelegate: MobileGestureFeedbackDelegate?

    public var configuration: MobileGestureConfiguration {
        didSet {
            if configuration.trackpadSensitivity != oldValue.trackpadSensitivity {
                trackpadRemainderX = 0
                trackpadRemainderY = 0
            }
        }
    }

    public var interactionMode: ApplePointerInteractionMode {
        didSet {
            if interactionMode != oldValue {
                cancelAllGestures()
            }
        }
    }

    private enum GestureState {
        case idle
        case outsideSingle(id: UInt32, point: CGPoint)
        case directCandidate(id: UInt32, start: CGPoint, last: CGPoint, startTime: TimeInterval)
        case directLongPressCompleted(id: UInt32)
        case directDrag(id: UInt32)
        case trackpadCandidate(id: UInt32, start: CGPoint, last: CGPoint, startTime: TimeInterval)
        case trackpadMove(id: UInt32, last: CGPoint)
        case trackpadDrag(id: UInt32, last: CGPoint)
        case twoFingerPending(
            id1: UInt32, p1: CGPoint, start1: CGPoint,
            id2: UInt32, p2: CGPoint, start2: CGPoint,
            startMid: CGPoint, startSpan: CGFloat, startTime: TimeInterval
        )
        case twoFingerOneLeft(
            remainingId: UInt32, remainingStart: CGPoint,
            tapAnchor: CGPoint, startTime: TimeInterval
        )
        case twoFingerScroll(id1: UInt32, id2: UInt32, lastMid: CGPoint)
        case twoFingerPan(id1: UInt32, id2: UInt32, lastMid: CGPoint, anchorSpan: CGFloat)
        case twoFingerViewport(id1: UInt32, id2: UInt32, lastMid: CGPoint, lastSpan: CGFloat)
        case draining
    }

    private var state: GestureState = .idle
    private var activePointers: [UInt32: CGPoint] = [:]
    private var trackpadRemainderX: CGFloat = 0
    private var trackpadRemainderY: CGFloat = 0
    private var scrollRemainderV: CGFloat = 0
    private var scrollRemainderH: CGFloat = 0
    private var lastTrackpadTapTime: TimeInterval?
    private var lastTrackpadTapPoint: CGPoint = .zero

    public init(
        inputController: AppleInputController,
        interactionMode: ApplePointerInteractionMode = .directTouch,
        configuration: MobileGestureConfiguration = MobileGestureConfiguration()
    ) {
        self.inputController = inputController
        self.interactionMode = interactionMode
        self.configuration = configuration
    }

    /// Monotonic timestamp at which the active single-finger candidate promotes to a long-press,
    /// or `nil` when no long-press timer is armed.
    public var pendingLongPressDeadline: TimeInterval? {
        switch state {
        case let .directCandidate(_, _, _, startTime),
             let .trackpadCandidate(_, _, _, startTime):
            return startTime + configuration.longPressDuration
        default:
            return nil
        }
    }

    public func touchBegan(id: UInt32, at point: CGPoint, timestamp: TimeInterval) {
        activePointers[id] = point

        switch state {
        case .idle:
            guard activePointers.count == 1 else {
                enterDraining()
                return
            }
            beginSingleFinger(id: id, at: point, timestamp: timestamp)

        case let .outsideSingle(id1, p1) where id1 != id && activePointers.count == 2:
            beginTwoFinger(id1: id1, p1: p1, id2: id, p2: point, timestamp: timestamp)

        case let .directCandidate(id1, _, last1, _) where id1 != id && activePointers.count == 2:
            beginTwoFinger(id1: id1, p1: last1, id2: id, p2: point, timestamp: timestamp)

        case let .trackpadCandidate(id1, _, last1, _) where id1 != id && activePointers.count == 2:
            lastTrackpadTapTime = nil
            beginTwoFinger(id1: id1, p1: last1, id2: id, p2: point, timestamp: timestamp)

        case .trackpadMove where activePointers.count == 2:
            // Transition smoothly from 1-finger move to 2-finger scroll/pinch if second finger joins.
            if let other = activePointers.first(where: { $0.key != id }) {
                trackpadRemainderX = 0
                trackpadRemainderY = 0
                beginTwoFinger(id1: other.key, p1: other.value, id2: id, p2: point, timestamp: timestamp)
            } else {
                enterDraining()
            }

        case .directDrag, .trackpadDrag:
            // Never leak a held drag button when extra fingers interrupt an active drag.
            releaseHeldDragButton(at: nil)
            enterDraining()

        default:
            enterDraining()
        }
    }

    public func touchMoved(id: UInt32, to point: CGPoint, timestamp: TimeInterval) {
        touchesMoved([(id: id, point: point)], timestamp: timestamp)
    }

    /// Processes all pointer movements belonging to the same display frame together so
    /// two-finger midpoint and pinch span never suffer single-finger skew mid-frame.
    public func touchesMoved(_ updates: [(id: UInt32, point: CGPoint)], timestamp: TimeInterval) {
        var appliedIds: [UInt32] = []
        appliedIds.reserveCapacity(updates.count)
        for update in updates {
            guard activePointers[update.id] != nil else { continue }
            activePointers[update.id] = update.point
            appliedIds.append(update.id)
        }
        guard !appliedIds.isEmpty else { return }

        switch state {
        case .idle, .directLongPressCompleted, .draining:
            return

        case let .outsideSingle(id1, _):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            state = .outsideSingle(id: id1, point: point)

        case let .directCandidate(id1, start, _, startTime):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            if timestamp - startTime >= configuration.longPressDuration &&
                distance(start, point) <= configuration.tapSlopPoints {
                triggerLongPress(at: timestamp)
                return
            }
            if distance(start, point) > configuration.tapSlopPoints {
                beginDirectDrag(id: id1, from: start, current: point)
            } else {
                state = .directCandidate(id: id1, start: start, last: point, startTime: startTime)
            }

        case let .directDrag(id1):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            if let mapped = inputController.handlePointerMoved(to: point, clampToVideoBounds: true) {
                feedbackDelegate?.mobileGestureDidMapPoint(mapped)
            }

        case let .trackpadCandidate(id1, start, last, startTime):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            if timestamp - startTime >= configuration.longPressDuration &&
                distance(start, point) <= configuration.tapSlopPoints {
                triggerLongPress(at: timestamp)
                if case .trackpadDrag = state {
                    emitTrackpadDelta(from: last, to: point)
                    state = .trackpadDrag(id: id1, last: point)
                }
                return
            }
            if distance(start, point) > configuration.tapSlopPoints {
                lastTrackpadTapTime = nil
                trackpadRemainderX = 0
                trackpadRemainderY = 0
                emitTrackpadDelta(from: start, to: point)
                state = .trackpadMove(id: id1, last: point)
            } else {
                state = .trackpadCandidate(id: id1, start: start, last: point, startTime: startTime)
            }

        case let .trackpadMove(id1, last):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            emitTrackpadDelta(from: last, to: point)
            state = .trackpadMove(id: id1, last: point)

        case let .trackpadDrag(id1, last):
            guard let point = activePointers[id1], appliedIds.contains(id1) else { return }
            emitTrackpadDelta(from: last, to: point)
            state = .trackpadDrag(id: id1, last: point)

        case let .twoFingerPending(id1, _, start1, id2, _, start2, startMid, startSpan, startTime):
            guard appliedIds.contains(id1) || appliedIds.contains(id2),
                  let nextP1 = activePointers[id1],
                  let nextP2 = activePointers[id2] else { return }
            let curMid = midpoint(nextP1, nextP2)
            let curSpan = distance(nextP1, nextP2)
            let spanDelta = abs(curSpan - startSpan)
            let midDelta = distance(startMid, curMid)
            let isZoomed = inputController.coordinateMapper.currentLayout.zoomTransform.isZoomed

            if spanDelta >= configuration.minPinchSpanDeltaPoints {
                state = .twoFingerViewport(
                    id1: id1, id2: id2,
                    lastMid: curMid, lastSpan: max(1, curSpan)
                )
                applyViewportStep(from: startMid, to: curMid, fromSpan: startSpan, toSpan: curSpan)
            } else if midDelta > configuration.tapSlopPoints {
                if isZoomed {
                    state = .twoFingerPan(
                        id1: id1, id2: id2,
                        lastMid: curMid, anchorSpan: max(1, curSpan)
                    )
                    applyViewportStep(from: startMid, to: curMid, fromSpan: 1, toSpan: 1)
                } else {
                    scrollRemainderV = 0
                    scrollRemainderH = 0
                    emitScrollDelta(from: startMid, to: curMid)
                    state = .twoFingerScroll(id1: id1, id2: id2, lastMid: curMid)
                }
            } else {
                state = .twoFingerPending(
                    id1: id1, p1: nextP1, start1: start1,
                    id2: id2, p2: nextP2, start2: start2,
                    startMid: startMid, startSpan: startSpan, startTime: startTime
                )
            }

        case let .twoFingerOneLeft(remainingId, remainingStart, _, _):
            if let point = activePointers[remainingId],
               appliedIds.contains(remainingId),
               distance(remainingStart, point) > configuration.tapSlopPoints {
                state = .draining
            }

        case let .twoFingerScroll(id1, id2, lastMid):
            guard appliedIds.contains(id1) || appliedIds.contains(id2),
                  let nextP1 = activePointers[id1],
                  let nextP2 = activePointers[id2] else { return }
            let curMid = midpoint(nextP1, nextP2)
            emitScrollDelta(from: lastMid, to: curMid)
            state = .twoFingerScroll(id1: id1, id2: id2, lastMid: curMid)

        case let .twoFingerPan(id1, id2, lastMid, anchorSpan):
            guard appliedIds.contains(id1) || appliedIds.contains(id2),
                  let nextP1 = activePointers[id1],
                  let nextP2 = activePointers[id2] else { return }
            let curMid = midpoint(nextP1, nextP2)
            let curSpan = max(1, distance(nextP1, nextP2))
            if abs(curSpan - anchorSpan) >= configuration.minPinchSpanDeltaPoints {
                applyViewportStep(from: lastMid, to: curMid, fromSpan: anchorSpan, toSpan: curSpan)
                state = .twoFingerViewport(id1: id1, id2: id2, lastMid: curMid, lastSpan: curSpan)
            } else {
                applyViewportStep(from: lastMid, to: curMid, fromSpan: 1, toSpan: 1)
                state = .twoFingerPan(id1: id1, id2: id2, lastMid: curMid, anchorSpan: anchorSpan)
            }

        case let .twoFingerViewport(id1, id2, lastMid, lastSpan):
            guard appliedIds.contains(id1) || appliedIds.contains(id2),
                  let nextP1 = activePointers[id1],
                  let nextP2 = activePointers[id2] else { return }
            let curMid = midpoint(nextP1, nextP2)
            let curSpan = max(1, distance(nextP1, nextP2))
            applyViewportStep(from: lastMid, to: curMid, fromSpan: lastSpan, toSpan: curSpan)
            state = .twoFingerViewport(id1: id1, id2: id2, lastMid: curMid, lastSpan: curSpan)
        }
    }

    public func touchEnded(id: UInt32, at point: CGPoint, timestamp: TimeInterval) {
        finishTouch(id: id, at: point, timestamp: timestamp, cancelled: false)
    }

    public func touchCancelled(id: UInt32, at point: CGPoint, timestamp: TimeInterval) {
        finishTouch(id: id, at: point, timestamp: timestamp, cancelled: true)
    }

    /// Evaluates whether an armed long-press candidate has crossed `longPressDuration`.
    public func checkLongPress(at timestamp: TimeInterval) {
        switch state {
        case let .directCandidate(_, _, _, startTime) where timestamp - startTime >= configuration.longPressDuration:
            triggerLongPress(at: timestamp)
        case let .trackpadCandidate(_, _, _, startTime) where timestamp - startTime >= configuration.longPressDuration:
            triggerLongPress(at: timestamp)
        default:
            break
        }
    }

    /// Cancels all in-progress gestures and releases any held mouse buttons cleanly.
    public func cancelAllGestures() {
        releaseHeldDragButton(at: nil)
        activePointers.removeAll()
        trackpadRemainderX = 0
        trackpadRemainderY = 0
        scrollRemainderV = 0
        scrollRemainderH = 0
        lastTrackpadTapTime = nil
        state = .idle
    }

    /// Resets pinch-zoom back to 1.0x and notifies the feedback delegate.
    @discardableResult
    public func resetZoom() -> VideoViewportTransform {
        let reset = inputController.coordinateMapper.resetZoom()
        feedbackDelegate?.mobileGestureDidUpdateViewport(reset)
        return reset
    }

    // MARK: - Private helpers

    private func beginSingleFinger(id: UInt32, at point: CGPoint, timestamp: TimeInterval) {
        switch interactionMode {
        case .directTouch:
            if inputController.coordinateMapper.mapPoint(point, clampToVideoBounds: false) != nil {
                state = .directCandidate(id: id, start: point, last: point, startTime: timestamp)
            } else {
                state = .outsideSingle(id: id, point: point)
            }

        case .trackpad:
            trackpadRemainderX = 0
            trackpadRemainderY = 0
            if let lastTap = lastTrackpadTapTime,
               timestamp - lastTap <= configuration.doubleTapDragMaxInterval,
               distance(lastTrackpadTapPoint, point) <= configuration.tapSlopPoints * 2.5 {
                lastTrackpadTapTime = nil
                inputController.handleMouseButton(.left, pressed: true)
                if inputController.isMouseButtonPressed(.left) {
                    state = .trackpadDrag(id: id, last: point)
                } else {
                    state = .trackpadCandidate(id: id, start: point, last: point, startTime: timestamp)
                }
            } else {
                state = .trackpadCandidate(id: id, start: point, last: point, startTime: timestamp)
            }
        }
    }

    private func beginTwoFinger(id1: UInt32, p1: CGPoint, id2: UInt32, p2: CGPoint, timestamp: TimeInterval) {
        let mid = midpoint(p1, p2)
        let span = distance(p1, p2)
        state = .twoFingerPending(
            id1: id1, p1: p1, start1: p1,
            id2: id2, p2: p2, start2: p2,
            startMid: mid, startSpan: span, startTime: timestamp
        )
    }

    private func triggerLongPress(at timestamp: TimeInterval) {
        switch state {
        case let .directCandidate(id, start, _, startTime):
            guard timestamp - startTime >= configuration.longPressDuration else { return }
            sendPositionedClick(.right, at: start)
            state = .directLongPressCompleted(id: id)
            feedbackDelegate?.mobileGestureDidTriggerLongPressFeedback()

        case let .trackpadCandidate(id, _, last, startTime):
            guard timestamp - startTime >= configuration.longPressDuration else { return }
            lastTrackpadTapTime = nil
            inputController.handleMouseButton(.left, pressed: true)
            if inputController.isMouseButtonPressed(.left) {
                state = .trackpadDrag(id: id, last: last)
                feedbackDelegate?.mobileGestureDidTriggerLongPressFeedback()
            } else {
                state = .draining
            }

        default:
            break
        }
    }

    private func beginDirectDrag(id: UInt32, from start: CGPoint, current: CGPoint) {
        inputController.handleMouseButton(.left, pressed: true, at: start)
        guard inputController.isMouseButtonPressed(.left) else {
            state = .draining
            return
        }
        state = .directDrag(id: id)
        if let mapped = inputController.handlePointerMoved(to: current, clampToVideoBounds: true) {
            feedbackDelegate?.mobileGestureDidMapPoint(mapped)
        }
    }

    private func finishTouch(id: UInt32, at point: CGPoint, timestamp: TimeInterval, cancelled: Bool) {
        guard activePointers.removeValue(forKey: id) != nil else { return }

        if cancelled {
            releaseHeldDragButton(at: nil)
            state = activePointers.isEmpty ? .idle : .draining
            return
        }

        switch state {
        case let .directCandidate(id1, start, _, startTime) where id1 == id:
            if timestamp - startTime >= configuration.longPressDuration &&
                distance(start, point) <= configuration.tapSlopPoints {
                sendPositionedClick(.right, at: start)
                feedbackDelegate?.mobileGestureDidTriggerLongPressFeedback()
            } else {
                sendPositionedClick(.left, at: start)
            }
            state = activePointers.isEmpty ? .idle : .draining

        case let .directDrag(id1) where id1 == id:
            if let mapped = inputController.coordinateMapper.mapPoint(point, clampToVideoBounds: true) {
                feedbackDelegate?.mobileGestureDidMapPoint(mapped)
            }
            inputController.handleMouseButton(.left, pressed: false, at: point)
            state = activePointers.isEmpty ? .idle : .draining

        case let .trackpadCandidate(id1, start, _, startTime) where id1 == id:
            if timestamp - startTime >= configuration.longPressDuration &&
                distance(start, point) <= configuration.tapSlopPoints {
                // Held until lift without moving: emit a clean left click.
                inputController.handleMouseButton(.left, pressed: true)
                inputController.handleMouseButton(.left, pressed: false)
                lastTrackpadTapTime = nil
            } else {
                inputController.handleMouseButton(.left, pressed: true)
                inputController.handleMouseButton(.left, pressed: false)
                lastTrackpadTapTime = timestamp
                lastTrackpadTapPoint = start
            }
            state = activePointers.isEmpty ? .idle : .draining

        case let .trackpadMove(id1, last) where id1 == id:
            emitTrackpadDelta(from: last, to: point)
            trackpadRemainderX = 0
            trackpadRemainderY = 0
            state = activePointers.isEmpty ? .idle : .draining

        case let .trackpadDrag(id1, last) where id1 == id:
            emitTrackpadDelta(from: last, to: point)
            inputController.handleMouseButton(.left, pressed: false)
            trackpadRemainderX = 0
            trackpadRemainderY = 0
            state = activePointers.isEmpty ? .idle : .draining

        case let .twoFingerPending(id1, _, start1, id2, _, start2, startMid, _, startTime):
            if (id == id1 || id == id2),
               timestamp - startTime <= configuration.twoFingerTapMaxDuration,
               distance(id == id1 ? start1 : start2, point) <= configuration.tapSlopPoints {
                let remainingId = (id == id1) ? id2 : id1
                let remainingStart = (id == id1) ? start2 : start1
                if activePointers[remainingId] != nil {
                    state = .twoFingerOneLeft(
                        remainingId: remainingId,
                        remainingStart: remainingStart,
                        tapAnchor: startMid,
                        startTime: startTime
                    )
                } else {
                    emitTwoFingerRightClick(at: startMid)
                    state = .idle
                }
            } else {
                state = activePointers.isEmpty ? .idle : .draining
            }

        case let .twoFingerOneLeft(remainingId, remainingStart, tapAnchor, startTime) where id == remainingId:
            if timestamp - startTime <= configuration.twoFingerTapMaxDuration &&
                distance(remainingStart, point) <= configuration.tapSlopPoints {
                emitTwoFingerRightClick(at: tapAnchor)
            }
            state = activePointers.isEmpty ? .idle : .draining

        case .twoFingerScroll, .twoFingerPan, .twoFingerViewport, .outsideSingle, .directLongPressCompleted, .draining, .idle:
            scrollRemainderV = 0
            scrollRemainderH = 0
            state = activePointers.isEmpty ? .idle : .draining

        default:
            state = activePointers.isEmpty ? .idle : .draining
        }
    }

    private func enterDraining() {
        releaseHeldDragButton(at: nil)
        state = activePointers.isEmpty ? .idle : .draining
    }

    private func releaseHeldDragButton(at point: CGPoint?) {
        switch state {
        case .directDrag:
            inputController.handleMouseButton(.left, pressed: false, at: point)
        case .trackpadDrag:
            inputController.handleMouseButton(.left, pressed: false)
        default:
            break
        }
    }

    private func sendPositionedClick(_ button: RemoteMouseButton, at point: CGPoint) {
        inputController.handleMouseButton(button, pressed: true, at: point)
        guard inputController.isMouseButtonPressed(button) else { return }
        if let mapped = inputController.coordinateMapper.mapPoint(point, clampToVideoBounds: false) {
            feedbackDelegate?.mobileGestureDidMapPoint(mapped)
        }
        inputController.handleMouseButton(button, pressed: false, at: point)
    }

    private func emitTwoFingerRightClick(at anchor: CGPoint) {
        switch interactionMode {
        case .directTouch:
            sendPositionedClick(.right, at: anchor)
        case .trackpad:
            inputController.handleMouseButton(.right, pressed: true)
            inputController.handleMouseButton(.right, pressed: false)
        }
    }

    private func emitTrackpadDelta(from previous: CGPoint, to current: CGPoint) {
        let rawDelta = CGVector(
            dx: (current.x - previous.x) * configuration.trackpadSensitivity,
            dy: (current.y - previous.y) * configuration.trackpadSensitivity
        )
        let mapped = inputController.coordinateMapper.mapRelativeDelta(rawDelta)
        let scaled = (mapped.dx == 0 && mapped.dy == 0 && (rawDelta.dx != 0 || rawDelta.dy != 0))
            ? rawDelta
            : mapped

        let accX = trackpadRemainderX + scaled.dx
        let accY = trackpadRemainderY + scaled.dy
        let stepX = Int(accX.rounded())
        let stepY = Int(accY.rounded())
        trackpadRemainderX = accX - CGFloat(stepX)
        trackpadRemainderY = accY - CGFloat(stepY)

        let clampedX = Int16(clamping: stepX)
        let clampedY = Int16(clamping: stepY)
        if clampedX != 0 || clampedY != 0 {
            inputController.handleRawRelativeMouseMove(deltaX: clampedX, deltaY: clampedY)
        }
    }

    private func emitScrollDelta(from previous: CGPoint, to current: CGPoint) {
        let sign: CGFloat = configuration.naturalScrolling ? 1.0 : -1.0
        let rawV = (current.y - previous.y) * configuration.scrollUnitsPerPoint * sign
        // Windows WM_MOUSEHWHEEL positive scrolls right, so dragging fingers left under natural
        // scrolling produces positive horizontal scroll.
        let rawH = -(current.x - previous.x) * configuration.scrollUnitsPerPoint * sign

        let accV = scrollRemainderV + rawV
        let accH = scrollRemainderH + rawH
        let stepV = Int(accV.rounded())
        let stepH = Int(accH.rounded())
        scrollRemainderV = accV - CGFloat(stepV)
        scrollRemainderH = accH - CGFloat(stepH)

        let v = Int16(clamping: stepV)
        let h = Int16(clamping: stepH)
        if v != 0 || h != 0 {
            inputController.handleScroll(vertical: v, horizontal: h)
        }
    }

    private func applyViewportStep(from prevMid: CGPoint, to curMid: CGPoint, fromSpan: CGFloat, toSpan: CGFloat) {
        let safeFromSpan = max(1.0, fromSpan)
        let safeToSpan = max(1.0, toSpan)
        let factor = safeToSpan / safeFromSpan
        let updated = inputController.coordinateMapper.applyPinch(
            from: prevMid,
            to: curMid,
            scaleFactor: factor,
            maxScale: configuration.maxZoomScale
        )
        feedbackDelegate?.mobileGestureDidUpdateViewport(updated)
    }

    private func distance(_ a: CGPoint, _ b: CGPoint) -> CGFloat {
        hypot(b.x - a.x, b.y - a.y)
    }

    private func midpoint(_ a: CGPoint, _ b: CGPoint) -> CGPoint {
        CGPoint(x: (a.x + b.x) * 0.5, y: (a.y + b.y) * 0.5)
    }
}
