// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import CoreGraphics
import FlashLinkApplePlayer
import Foundation
import XCTest

final class MobileInteractionTests: XCTestCase {
    private enum RecordedEvent: Equatable, Sendable {
        case mousePos(x: Int16, y: Int16, refW: Int16, refH: Int16)
        case mouseMove(dx: Int16, dy: Int16)
        case mouseButton(pressed: Bool, button: RemoteMouseButton)
        case scroll(v: Int16)
        case hscroll(h: Int16)
        case key(code: Int16, pressed: Bool, mods: RemoteKeyModifiers)
        case text(String)
    }

    private final class MockForwarder: StreamingInputForwarding, @unchecked Sendable {
        let lock = NSLock()
        var events: [RecordedEvent] = []

        func snapshot() -> [RecordedEvent] {
            lock.lock()
            defer { lock.unlock() }
            return events
        }

        func clear() {
            lock.lock()
            events.removeAll()
            lock.unlock()
        }

        @discardableResult
        func sendMousePosition(x: Int16, y: Int16, referenceWidth: Int16, referenceHeight: Int16) -> Int32 {
            lock.lock()
            events.append(.mousePos(x: x, y: y, refW: referenceWidth, refH: referenceHeight))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendMouseMove(deltaX: Int16, deltaY: Int16) -> Int32 {
            lock.lock()
            events.append(.mouseMove(dx: deltaX, dy: deltaY))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendMouseButton(pressed: Bool, button: RemoteMouseButton) -> Int32 {
            lock.lock()
            events.append(.mouseButton(pressed: pressed, button: button))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendHighResScroll(vertical: Int16) -> Int32 {
            lock.lock()
            events.append(.scroll(v: vertical))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendHighResHScroll(horizontal: Int16) -> Int32 {
            lock.lock()
            events.append(.hscroll(h: horizontal))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendTouchEvent(
            eventType: UInt8,
            pointerId: UInt32,
            x: Float,
            y: Float,
            pressure: Float,
            contactAreaMajor: Float,
            contactAreaMinor: Float,
            rotation: UInt16
        ) -> Int32 {
            0
        }

        @discardableResult
        func sendKeyboardEvent(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers, flags: Int8) -> Int32 {
            lock.lock()
            events.append(.key(code: keyCode, pressed: pressed, mods: modifiers))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendUtf8Text(_ text: String) -> Int32 {
            lock.lock()
            events.append(.text(text))
            lock.unlock()
            return 0
        }

        @discardableResult
        func sendMultiControllerEvent(controllerNumber: Int16, activeGamepadMask: Int16, state: RemoteGamepadState) -> Int32 {
            0
        }

        func hostFeatureFlags() -> UInt32 { 0 }
    }

    private final class MockFeedback: MobileGestureFeedbackDelegate {
        var transforms: [VideoViewportTransform] = []
        var longPressCount = 0
        var mappedPoints: [MappedVideoPoint] = []

        func mobileGestureDidUpdateViewport(_ transform: VideoViewportTransform) {
            transforms.append(transform)
        }

        func mobileGestureDidTriggerLongPressFeedback() {
            longPressCount += 1
        }

        func mobileGestureDidMapPoint(_ point: MappedVideoPoint) {
            mappedPoints.append(point)
        }
    }

    // MARK: - Viewport Zoom & Coordinate Mapping

    func testPinchZoomPanClampingAndResetOnContainerResize() throws {
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 800, height: 600),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        XCTAssertEqual(mapper.baseVideoDisplayRect, CGRect(x: 0, y: 75, width: 800, height: 450))
        XCTAssertEqual(mapper.videoDisplayRect, mapper.baseVideoDisplayRect)

        // Zoom 2x centered at (400, 300).
        let zoomed = mapper.applyPinch(from: CGPoint(x: 400, y: 300), to: CGPoint(x: 400, y: 300), scaleFactor: 2.0)
        XCTAssertEqual(zoomed.scale, 2.0, accuracy: 0.001)
        XCTAssertEqual(mapper.videoDisplayRect, CGRect(x: -400, y: -150, width: 1600, height: 900))

        let center = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 400, y: 300), clampToVideoBounds: false))
        XCTAssertEqual(center.normalizedX, 0.5, accuracy: 0.001)
        XCTAssertEqual(center.normalizedY, 0.5, accuracy: 0.001)

        // Point outside container bounds must be rejected even though zoomed rect extends past 0.
        XCTAssertNil(mapper.mapPoint(CGPoint(x: -10, y: 300), clampToVideoBounds: false))

        // Pan hard right: left edge clamps flush to container x == 0.
        _ = mapper.applyPinch(from: CGPoint(x: 400, y: 300), to: CGPoint(x: 1200, y: 300), scaleFactor: 1.0)
        XCTAssertEqual(mapper.videoDisplayRect.origin.x, 0, accuracy: 0.001)
        let topLeftEdge = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 0, y: 300), clampToVideoBounds: false))
        XCTAssertEqual(topLeftEdge.referenceX, 0)

        // Same container size preserves zoom (e.g. redundant layout pass).
        mapper.updateContainerSize(CGSize(width: 800, height: 600))
        XCTAssertTrue(mapper.currentLayout.zoomTransform.isZoomed)

        // Container rotation/resize resets zoom to identity cleanly.
        mapper.updateContainerSize(CGSize(width: 600, height: 800))
        XCTAssertEqual(mapper.currentLayout.zoomTransform, .identity)
        XCTAssertFalse(mapper.currentLayout.zoomTransform.isZoomed)

        // Pinching below 1x snaps back to identity.
        _ = mapper.applyPinch(from: CGPoint(x: 300, y: 400), to: CGPoint(x: 300, y: 400), scaleFactor: 2.0)
        XCTAssertTrue(mapper.currentLayout.zoomTransform.isZoomed)
        let snapped = mapper.applyPinch(from: CGPoint(x: 300, y: 400), to: CGPoint(x: 300, y: 400), scaleFactor: 0.25)
        XCTAssertEqual(snapped, .identity)
    }

    // MARK: - Direct Touch Mode

    func testDirectTouchTapLongPressDragAndLetterboxFiltering() {
        let forwarder = MockForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 800, height: 600),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)
        let feedback = MockFeedback()
        let engine = MobileTouchGestureEngine(inputController: input, interactionMode: .directTouch)
        engine.feedbackDelegate = feedback

        // Tap inside top letterbox black bar (y = 20 < 75) emits nothing.
        engine.touchBegan(id: 1, at: CGPoint(x: 400, y: 20), timestamp: 1.0)
        engine.touchEnded(id: 1, at: CGPoint(x: 400, y: 20), timestamp: 1.05)
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        // Quick tap at video center emits positioned left click.
        engine.touchBegan(id: 2, at: CGPoint(x: 400, y: 300), timestamp: 2.0)
        XCTAssertNotNil(engine.pendingLongPressDeadline)
        engine.touchEnded(id: 2, at: CGPoint(x: 402, y: 301), timestamp: 2.08)
        XCTAssertNil(engine.pendingLongPressDeadline)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .left),
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .left),
        ])

        // Long-press emits right click + feedback and no duplicate left click on lift.
        forwarder.clear()
        engine.touchBegan(id: 3, at: CGPoint(x: 400, y: 300), timestamp: 3.0)
        engine.checkLongPress(at: 3.5)
        XCTAssertEqual(feedback.longPressCount, 1)
        engine.touchEnded(id: 3, at: CGPoint(x: 400, y: 300), timestamp: 3.7)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .right),
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .right),
        ])

        // Drag starting inside video and ending in bottom black bar clamps and releases cleanly.
        forwarder.clear()
        engine.touchBegan(id: 4, at: CGPoint(x: 400, y: 300), timestamp: 4.0)
        engine.touchMoved(id: 4, to: CGPoint(x: 450, y: 300), timestamp: 4.05)
        engine.touchMoved(id: 4, to: CGPoint(x: 800, y: 590), timestamp: 4.10)
        engine.touchEnded(id: 4, at: CGPoint(x: 800, y: 590), timestamp: 4.15)
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot().first, .mousePos(x: 960, y: 540, refW: 1920, refH: 1080))
        XCTAssertEqual(forwarder.snapshot().last, .mouseButton(pressed: false, button: .left))
    }

    func testTwoFingerTapScrollAndPinchZoomInDirectTouch() {
        let forwarder = MockForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 800, height: 600),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)
        let feedback = MockFeedback()
        let engine = MobileTouchGestureEngine(inputController: input, interactionMode: .directTouch)
        engine.feedbackDelegate = feedback

        // Two-finger tap emits right-click at midpoint.
        engine.touchBegan(id: 1, at: CGPoint(x: 380, y: 300), timestamp: 1.0)
        engine.touchBegan(id: 2, at: CGPoint(x: 420, y: 300), timestamp: 1.02)
        engine.touchEnded(id: 1, at: CGPoint(x: 380, y: 300), timestamp: 1.10)
        engine.touchEnded(id: 2, at: CGPoint(x: 420, y: 300), timestamp: 1.12)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .right),
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .right),
        ])

        // Two-finger parallel drag when unzoomed emits high-res scroll.
        forwarder.clear()
        engine.touchBegan(id: 3, at: CGPoint(x: 360, y: 300), timestamp: 2.0)
        engine.touchBegan(id: 4, at: CGPoint(x: 440, y: 300), timestamp: 2.01)
        engine.touchesMoved([
            (id: 3, point: CGPoint(x: 360, y: 268)),
            (id: 4, point: CGPoint(x: 440, y: 268)),
        ], timestamp: 2.05)
        engine.touchEnded(id: 3, at: CGPoint(x: 360, y: 268), timestamp: 2.10)
        engine.touchEnded(id: 4, at: CGPoint(x: 440, y: 268), timestamp: 2.10)
        let totalVerticalScroll = forwarder.snapshot().reduce(0) { sum, event in
            if case let .scroll(v) = event { return sum + Int(v) }
            return sum
        }
        XCTAssertEqual(totalVerticalScroll, -120)

        // Pinch open zooms viewport instead of scrolling; tapping while zoomed maps accurately.
        forwarder.clear()
        engine.touchBegan(id: 5, at: CGPoint(x: 350, y: 300), timestamp: 3.0)
        engine.touchBegan(id: 6, at: CGPoint(x: 450, y: 300), timestamp: 3.01)
        engine.touchesMoved([
            (id: 5, point: CGPoint(x: 300, y: 300)),
            (id: 6, point: CGPoint(x: 500, y: 300)),
        ], timestamp: 3.05)
        engine.touchEnded(id: 5, at: CGPoint(x: 300, y: 300), timestamp: 3.10)
        engine.touchEnded(id: 6, at: CGPoint(x: 500, y: 300), timestamp: 3.10)
        XCTAssertTrue(mapper.currentLayout.zoomTransform.isZoomed)
        XCTAssertEqual(mapper.currentLayout.zoomTransform.scale, 2.0, accuracy: 0.05)
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        // When zoomed, two-finger parallel drag pans viewport without changing zoom or scrolling,
        // even with minor span jitter below minPinchSpanDeltaPoints.
        let originBeforePan = mapper.videoDisplayRect.origin
        let scaleBeforePan = mapper.currentLayout.zoomTransform.scale
        engine.touchBegan(id: 7, at: CGPoint(x: 360, y: 300), timestamp: 4.0)
        engine.touchBegan(id: 8, at: CGPoint(x: 440, y: 300), timestamp: 4.01)
        engine.touchesMoved([
            (id: 7, point: CGPoint(x: 410, y: 300)),
            (id: 8, point: CGPoint(x: 494, y: 300)),
        ], timestamp: 4.05)
        engine.touchEnded(id: 7, at: CGPoint(x: 410, y: 300), timestamp: 4.10)
        engine.touchEnded(id: 8, at: CGPoint(x: 494, y: 300), timestamp: 4.10)
        XCTAssertEqual(mapper.currentLayout.zoomTransform.scale, scaleBeforePan, accuracy: 0.001)
        XCTAssertGreaterThan(mapper.videoDisplayRect.origin.x, originBeforePan.x)
        XCTAssertTrue(forwarder.snapshot().isEmpty)
    }

    // MARK: - Trackpad Mode

    func testTrackpadRelativeMoveSubpixelAccumulationTapDoubleTapDragAndModeSwitchRelease() {
        let forwarder = MockForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 800, height: 600),
            videoSize: CGSize(width: 800, height: 450)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)
        var config = MobileGestureConfiguration()
        config.trackpadSensitivity = 1.0
        let engine = MobileTouchGestureEngine(
            inputController: input,
            interactionMode: .trackpad,
            configuration: config
        )

        // Trackpad works even when starting inside letterbox black bar (y = 10).
        engine.touchBegan(id: 1, at: CGPoint(x: 100, y: 10), timestamp: 1.0)
        engine.touchMoved(id: 1, to: CGPoint(x: 115, y: 10), timestamp: 1.02)
        // Fractional steps accumulate instead of dropping to zero.
        engine.touchMoved(id: 1, to: CGPoint(x: 115.4, y: 10), timestamp: 1.04)
        engine.touchMoved(id: 1, to: CGPoint(x: 115.8, y: 10), timestamp: 1.06)
        engine.touchEnded(id: 1, at: CGPoint(x: 116.0, y: 10), timestamp: 1.08)
        let totalDx = forwarder.snapshot().reduce(0) { sum, event in
            if case let .mouseMove(dx, _) = event { return sum + Int(dx) }
            return sum
        }
        XCTAssertEqual(totalDx, 16)

        // Tap clicks left without changing absolute position; quick second tap+drag holds left button.
        forwarder.clear()
        engine.touchBegan(id: 2, at: CGPoint(x: 200, y: 200), timestamp: 2.0)
        engine.touchEnded(id: 2, at: CGPoint(x: 200, y: 200), timestamp: 2.05)
        engine.touchBegan(id: 3, at: CGPoint(x: 202, y: 200), timestamp: 2.15)
        XCTAssertTrue(input.hasHeldInputs)
        engine.touchMoved(id: 3, to: CGPoint(x: 222, y: 210), timestamp: 2.20)
        engine.touchEnded(id: 3, at: CGPoint(x: 222, y: 210), timestamp: 2.25)
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .mouseButton(pressed: true, button: .left),
            .mouseButton(pressed: false, button: .left),
            .mouseButton(pressed: true, button: .left),
            .mouseMove(dx: 20, dy: 10),
            .mouseButton(pressed: false, button: .left),
        ])

        // Long-press drag interrupted by mode switch releases held mouse button cleanly.
        forwarder.clear()
        engine.touchBegan(id: 4, at: CGPoint(x: 300, y: 300), timestamp: 3.0)
        engine.checkLongPress(at: 3.5)
        XCTAssertTrue(input.hasHeldInputs)
        engine.interactionMode = .directTouch
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .mouseButton(pressed: true, button: .left),
            .mouseButton(pressed: false, button: .left),
        ])

        // Trackpad two-finger tap emits right-click without absolute position jump.
        forwarder.clear()
        engine.interactionMode = .trackpad
        engine.touchBegan(id: 5, at: CGPoint(x: 300, y: 300), timestamp: 4.0)
        engine.touchBegan(id: 6, at: CGPoint(x: 340, y: 300), timestamp: 4.02)
        engine.touchEnded(id: 5, at: CGPoint(x: 300, y: 300), timestamp: 4.08)
        engine.touchEnded(id: 6, at: CGPoint(x: 340, y: 300), timestamp: 4.10)
        XCTAssertEqual(forwarder.snapshot(), [
            .mouseButton(pressed: true, button: .right),
            .mouseButton(pressed: false, button: .right),
        ])
    }

    // MARK: - Virtual Keyboard Bridge

    func testVirtualKeyboardTextControlKeysStickyShortcutsAndRelease() {
        let forwarder = MockForwarder()
        let input = AppleInputController(forwarder: forwarder)
        let bridge = VirtualKeyboardBridge(inputController: input)

        // Disabled input refuses to latch modifiers or emit events.
        XCTAssertEqual(bridge.toggleModifier(.ctrl), [])
        bridge.insertText("ignored")
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        input.setInputEnabled(true)

        // Plain CJK + multi-line text routes UTF-8 chunks with VK_RETURN / VK_TAB control keys.
        bridge.insertText("你好\n世界\t!")
        XCTAssertEqual(forwarder.snapshot(), [
            .text("你好"),
            .key(code: RemoteVirtualKey.returnKey.moonlightKeyCode, pressed: true, mods: []),
            .key(code: RemoteVirtualKey.returnKey.moonlightKeyCode, pressed: false, mods: []),
            .text("世界"),
            .key(code: RemoteVirtualKey.tab.moonlightKeyCode, pressed: true, mods: []),
            .key(code: RemoteVirtualKey.tab.moonlightKeyCode, pressed: false, mods: []),
            .text("!"),
        ])

        // Backspace routes to VK_BACK.
        forwarder.clear()
        bridge.deleteBackward()
        XCTAssertEqual(forwarder.snapshot(), [
            .key(code: RemoteVirtualKey.backspace.moonlightKeyCode, pressed: true, mods: []),
            .key(code: RemoteVirtualKey.backspace.moonlightKeyCode, pressed: false, mods: []),
        ])

        // Sticky Ctrl + software keyboard "c" emits Ctrl+C keystroke and auto-releases Ctrl.
        forwarder.clear()
        XCTAssertEqual(bridge.toggleModifier(.ctrl), [.ctrl])
        XCTAssertTrue(input.hasHeldInputs)
        bridge.insertText("c")
        XCTAssertEqual(bridge.latchedModifiers, [])
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .key(code: RemoteVirtualKey.leftControl.moonlightKeyCode, pressed: true, mods: [.ctrl]),
            .key(code: RemoteVirtualKey.moonlightKeyCode(windowsVirtualKey: 0x43), pressed: true, mods: [.ctrl]),
            .key(code: RemoteVirtualKey.moonlightKeyCode(windowsVirtualKey: 0x43), pressed: false, mods: [.ctrl]),
            .key(code: RemoteVirtualKey.leftControl.moonlightKeyCode, pressed: false, mods: []),
        ])

        // Sticky Alt + Tab accessory key sends Alt+Tab and releases Alt.
        forwarder.clear()
        XCTAssertEqual(bridge.toggleModifier(.alt), [.alt])
        bridge.pressSpecialKey(.tab)
        XCTAssertEqual(bridge.latchedModifiers, [])
        XCTAssertEqual(forwarder.snapshot(), [
            .key(code: RemoteVirtualKey.leftAlt.moonlightKeyCode, pressed: true, mods: [.alt]),
            .key(code: RemoteVirtualKey.tab.moonlightKeyCode, pressed: true, mods: [.alt]),
            .key(code: RemoteVirtualKey.tab.moonlightKeyCode, pressed: false, mods: [.alt]),
            .key(code: RemoteVirtualKey.leftAlt.moonlightKeyCode, pressed: false, mods: []),
        ])

        // Releasing latched modifiers on keyboard dismiss never leaves stuck keys.
        forwarder.clear()
        _ = bridge.toggleModifier(.ctrl)
        _ = bridge.toggleModifier(.shift)
        XCTAssertEqual(bridge.latchedModifiers, [.ctrl, .shift])
        bridge.releaseLatchedModifiers()
        XCTAssertEqual(bridge.latchedModifiers, [])
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .key(code: RemoteVirtualKey.leftControl.moonlightKeyCode, pressed: true, mods: [.ctrl]),
            .key(code: RemoteVirtualKey.leftShift.moonlightKeyCode, pressed: true, mods: [.ctrl, .shift]),
            .key(code: RemoteVirtualKey.leftShift.moonlightKeyCode, pressed: false, mods: []),
            .key(code: RemoteVirtualKey.leftControl.moonlightKeyCode, pressed: false, mods: []),
        ])

        // Idempotent second release emits nothing.
        forwarder.clear()
        bridge.releaseLatchedModifiers()
        XCTAssertTrue(forwarder.snapshot().isEmpty)
    }
}
