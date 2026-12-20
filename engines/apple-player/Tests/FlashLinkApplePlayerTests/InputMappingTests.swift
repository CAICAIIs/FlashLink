// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import CoreGraphics
import FlashLinkApplePlayer
import Foundation
import XCTest

#if canImport(AppKit)
import AppKit
import AVFoundation
import Carbon.HIToolbox
#endif

final class InputMappingTests: XCTestCase {
    private enum RecordedInput: Equatable, Sendable {
        case mousePos(x: Int16, y: Int16, refW: Int16, refH: Int16)
        case mouseMove(dx: Int16, dy: Int16)
        case mouseButton(pressed: Bool, button: RemoteMouseButton)
        case scroll(v: Int16)
        case hscroll(h: Int16)
        case touch(type: UInt8, pointerId: UInt32, x: Float, y: Float)
        case key(code: Int16, pressed: Bool, mods: RemoteKeyModifiers)
        case text(String)
        case gamepad(controller: Int16, mask: Int16, state: RemoteGamepadState)
    }

    private final class MockInputForwarder: StreamingInputForwarding, @unchecked Sendable {
        let lock = NSLock()
        var events: [RecordedInput] = []
        var featureFlags: UInt32 = 0
        var touchReturnCode: Int32 = 0
        private var queueFull = false
        let releaseAccepted = DispatchSemaphore(value: 0)

        func setQueueFull(_ full: Bool) {
            lock.lock()
            queueFull = full
            lock.unlock()
        }
        var onSendMousePosition: (@Sendable () -> Void)?

        func snapshot() -> [RecordedInput] {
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
            let hook = onSendMousePosition
            lock.unlock()
            hook?()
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
            defer { lock.unlock() }
            guard !queueFull else { return FL_INPUT_QUEUE_FULL }
            events.append(.mouseButton(pressed: pressed, button: button))
            if !pressed { releaseAccepted.signal() }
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
            lock.lock()
            let code = touchReturnCode
            if code == 0 {
                events.append(.touch(type: eventType, pointerId: pointerId, x: x, y: y))
            }
            lock.unlock()
            return code
        }

        @discardableResult
        func sendKeyboardEvent(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers, flags: Int8) -> Int32 {
            lock.lock()
            defer { lock.unlock() }
            guard !queueFull else { return FL_INPUT_QUEUE_FULL }
            events.append(.key(code: keyCode, pressed: pressed, mods: modifiers))
            if !pressed { releaseAccepted.signal() }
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
            lock.lock()
            events.append(.gamepad(controller: controllerNumber, mask: activeGamepadMask, state: state))
            lock.unlock()
            return 0
        }

        func hostFeatureFlags() -> UInt32 {
            lock.lock()
            defer { lock.unlock() }
            return featureFlags
        }
    }

    func testCornersAndCenterMappingWithPillarboxLetterboxOffsetAndRotation() throws {
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 2000, height: 900),
            videoSize: CGSize(width: 1920, height: 1080),
            viewportOffset: CGPoint(x: 40, y: 10),
            scaleMode: .aspectFit,
            originMode: .topLeft
        ))

        XCTAssertEqual(mapper.videoDisplayRect, CGRect(x: 200, y: 0, width: 1600, height: 900))
        XCTAssertNil(mapper.mapPoint(CGPoint(x: 40 + 50, y: 10 + 450), clampToVideoBounds: false))

        let topLeft = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 240, y: 10), clampToVideoBounds: false))
        XCTAssertEqual(topLeft.referenceX, 0)
        XCTAssertEqual(topLeft.referenceY, 0)
        XCTAssertEqual(topLeft.referenceWidth, 1920)
        XCTAssertEqual(topLeft.referenceHeight, 1080)

        let topRight = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1840, y: 10), clampToVideoBounds: false))
        XCTAssertEqual(topRight.referenceX, 1919)
        XCTAssertEqual(topRight.referenceY, 0)

        let bottomLeft = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 240, y: 910), clampToVideoBounds: false))
        XCTAssertEqual(bottomLeft.referenceX, 0)
        XCTAssertEqual(bottomLeft.referenceY, 1079)

        let bottomRight = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1840, y: 910), clampToVideoBounds: false))
        XCTAssertEqual(bottomRight.referenceX, 1919)
        XCTAssertEqual(bottomRight.referenceY, 1079)

        let center = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1040, y: 460), clampToVideoBounds: false))
        XCTAssertEqual(center.normalizedX, 0.5, accuracy: 0.001)
        XCTAssertEqual(center.normalizedY, 0.5, accuracy: 0.001)
        XCTAssertTrue(center.isInsideVideoRect)

        mapper.updateContainerSize(CGSize(width: 1600, height: 1200), viewportOffset: .zero)
        XCTAssertEqual(mapper.videoDisplayRect, CGRect(x: 0, y: 150, width: 1600, height: 900))
        XCTAssertNil(mapper.mapPoint(CGPoint(x: 800, y: 50), clampToVideoBounds: false))

        let portraitTopLeft = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 0, y: 150), clampToVideoBounds: false))
        XCTAssertEqual(portraitTopLeft.referenceX, 0)
        XCTAssertEqual(portraitTopLeft.referenceY, 0)

        let portraitBottomRight = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1600, y: 1050), clampToVideoBounds: false))
        XCTAssertEqual(portraitBottomRight.referenceX, 1919)
        XCTAssertEqual(portraitBottomRight.referenceY, 1079)

        mapper.updateVideoSize(CGSize(width: 1280, height: 720))
        let afterResize = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1600, y: 1050), clampToVideoBounds: false))
        XCTAssertEqual(afterResize.referenceWidth, 1280)
        XCTAssertEqual(afterResize.referenceHeight, 720)
        XCTAssertEqual(afterResize.referenceX, 1279)
        XCTAssertEqual(afterResize.referenceY, 719)
    }

    func testBottomLeftOriginModeForAppKitFlipsYAxisCorrectly() throws {
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1280, height: 720),
            videoSize: CGSize(width: 1920, height: 1080),
            originMode: .bottomLeft
        ))

        let visualTopLeft = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 0, y: 720), clampToVideoBounds: false))
        XCTAssertEqual(visualTopLeft.referenceX, 0)
        XCTAssertEqual(visualTopLeft.referenceY, 0)

        let visualBottomRight = try XCTUnwrap(mapper.mapPoint(CGPoint(x: 1280, y: 0), clampToVideoBounds: false))
        XCTAssertEqual(visualBottomRight.referenceX, 1919)
        XCTAssertEqual(visualBottomRight.referenceY, 1079)
    }

    #if canImport(AppKit)
    // Exercise key and inactive window paths without taking focus from the user's application.
    private final class InputTestWindow: NSWindow {
        var hasFocus = true
        override var isKeyWindow: Bool { hasFocus }
    }

    @MainActor
    private func macWindow(_ input: AppleInputController) -> (InputTestWindow, DisplayLayerHostNSView) {
        _ = NSApplication.shared
        let window = InputTestWindow(
            contentRect: CGRect(x: 0, y: 0, width: 800, height: 600),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false
        )
        window.isReleasedWhenClosed = false
        let view = DisplayLayerHostNSView(displayLayer: AVSampleBufferDisplayLayer(), inputController: input)
        window.contentView = view
        input.coordinateMapper.updateVideoSize(CGSize(width: 1920, height: 1080))
        input.setInputEnabled(true)
        view.layoutSubtreeIfNeeded()
        XCTAssertTrue(window.makeFirstResponder(view))
        return (window, view)
    }

    @MainActor
    func testMacKeyboardForwardsPhysicalKeysAndBothModifierSidesAndResetsOnFocusLoss() throws {
        let forwarder = MockInputForwarder()
        let input = AppleInputController(forwarder: forwarder)
        let (window, view) = macWindow(input)
        defer { window.close() }
        func event(_ type: NSEvent.EventType, _ key: Int, _ flags: NSEvent.ModifierFlags = [],
                   repeatKey: Bool = false) throws -> NSEvent {
            try XCTUnwrap(NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: flags, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: "",
                charactersIgnoringModifiers: "", isARepeat: repeatKey, keyCode: UInt16(key)
            ))
        }
        func key(_ vk: UInt16, _ down: Bool, _ mods: RemoteKeyModifiers) -> RecordedInput {
            .key(code: Int16(bitPattern: 0x8000 | vk), pressed: down, mods: mods)
        }

        view.flagsChanged(with: try event(.flagsChanged, kVK_Shift, .shift))
        view.flagsChanged(with: try event(.flagsChanged, kVK_RightShift, .shift))
        view.flagsChanged(with: try event(.flagsChanged, kVK_Shift, .shift))
        view.flagsChanged(with: try event(.flagsChanged, kVK_Control, [.control, .shift]))
        view.keyDown(with: try event(.keyDown, kVK_ANSI_A, [.control, .shift]))
        view.keyDown(with: try event(.keyDown, kVK_ANSI_A, [.control, .shift], repeatKey: true))
        view.keyUp(with: try event(.keyUp, kVK_ANSI_A, [.control, .shift]))
        view.flagsChanged(with: try event(.flagsChanged, kVK_Control, .shift))
        view.flagsChanged(with: try event(.flagsChanged, kVK_RightShift))
        XCTAssertEqual(forwarder.snapshot(), [
            key(0xA0, true, .shift), key(0xA1, true, .shift), key(0xA0, false, .shift),
            key(0xA2, true, [.ctrl, .shift]),
            key(0x41, true, [.ctrl, .shift]), key(0x41, false, [.ctrl, .shift]),
            key(0xA2, false, .shift), key(0xA1, false, []),
        ])
        XCTAssertFalse(input.hasHeldInputs)

        forwarder.clear()
        view.flagsChanged(with: try event(.flagsChanged, kVK_Command, .command))
        view.keyDown(with: try event(.keyDown, kVK_ANSI_W, .command))
        view.flagsChanged(with: try event(.flagsChanged, kVK_Command))
        view.keyUp(with: try event(.keyUp, kVK_ANSI_W))
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        view.flagsChanged(with: try event(.flagsChanged, kVK_RightOption, .option))
        view.keyDown(with: try event(.keyDown, kVK_LeftArrow, .option))
        XCTAssertTrue(window.makeFirstResponder(nil))
        view.keyDown(with: try event(.keyDown, kVK_ANSI_B))
        view.keyUp(with: try event(.keyUp, kVK_LeftArrow))
        view.flagsChanged(with: try event(.flagsChanged, kVK_RightOption))
        XCTAssertEqual(forwarder.snapshot(), [
            key(0xA5, true, .alt), key(0x25, true, .alt), key(0x25, false, []), key(0xA5, false, []),
        ])
        XCTAssertFalse(input.hasHeldInputs)
    }

    @MainActor
    func testMacMouseIgnoresBarsAndRemapsDragsAfterWindowResize() throws {
        let forwarder = MockInputForwarder()
        let input = AppleInputController(forwarder: forwarder)
        let (window, view) = macWindow(input)
        defer { window.close() }
        func mouse(_ type: NSEvent.EventType, _ x: CGFloat, _ y: CGFloat) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: x, y: y), modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1
            ))
        }
        XCTAssertEqual(input.coordinateMapper.videoDisplayRect, CGRect(x: 0, y: 75, width: 800, height: 450))
        view.mouseDown(with: try mouse(.leftMouseDown, 400, 580))
        view.mouseDragged(with: try mouse(.leftMouseDragged, 400, 300))
        view.mouseUp(with: try mouse(.leftMouseUp, 400, 300))
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        view.rightMouseDown(with: try mouse(.rightMouseDown, 400, 300))
        window.setContentSize(CGSize(width: 1000, height: 450))
        view.layoutSubtreeIfNeeded()
        XCTAssertEqual(input.coordinateMapper.videoDisplayRect, CGRect(x: 100, y: 0, width: 800, height: 450))
        view.rightMouseDragged(with: try mouse(.rightMouseDragged, 50, 450))
        view.rightMouseUp(with: try mouse(.rightMouseUp, 900, 0))
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .right),
            .mousePos(x: 0, y: 0, refW: 1920, refH: 1080),
            .mousePos(x: 1919, y: 1079, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .right),
        ])
    }

    @MainActor
    func testMacMiddleMouseAndScrollRespectWindowFocus() throws {
        guard let screen = NSScreen.screens.first else { throw XCTSkip("CGEvent needs a display") }
        let forwarder = MockInputForwarder()
        let input = AppleInputController(forwarder: forwarder)
        let (window, view) = macWindow(input)
        defer { window.close() }
        window.setContentSize(CGSize(width: 1000, height: 450))
        view.layoutSubtreeIfNeeded()
        // NSEvent.mouseEvent defaults to button 0 even for .otherMouseDown.
        // Construct a middle-button event in Core Graphics coordinates without posting it.
        func middle(_ type: CGEventType) throws -> NSEvent {
            let event = try XCTUnwrap(CGEvent(
                mouseEventSource: nil, mouseType: type,
                mouseCursorPosition: CGPoint(x: 500, y: screen.frame.height - 225), mouseButton: .center
            ))
            return try XCTUnwrap(NSEvent(cgEvent: event))
        }
        let scroll = try XCTUnwrap(CGEvent(
            scrollWheelEvent2Source: nil, units: .line, wheelCount: 2, wheel1: 1, wheel2: 2, wheel3: 0
        ))
        scroll.location = CGPoint(x: 500, y: screen.frame.height - 225)
        let wheel = try XCTUnwrap(NSEvent(cgEvent: scroll))
        view.scrollWheel(with: wheel)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .scroll(v: 120), .hscroll(h: -240),
        ])

        forwarder.clear()
        view.otherMouseDown(with: try middle(.otherMouseDown))
        window.hasFocus = false
        NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: window)
        view.otherMouseUp(with: try middle(.otherMouseUp))
        view.scrollWheel(with: wheel)
        let rightDown = try XCTUnwrap(NSEvent.mouseEvent(
            with: .rightMouseDown, location: CGPoint(x: 500, y: 225), modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1
        ))
        view.rightMouseDown(with: rightDown)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .middle), .mouseButton(pressed: false, button: .middle),
        ])
        XCTAssertFalse(input.hasHeldInputs)
    }
    #endif

    func testQueueFullRetriesKeyUpAndFocusLossWithoutMoreInput() {
        let forwarder = MockInputForwarder()
        let input = AppleInputController(forwarder: forwarder)
        input.setInputEnabled(true)
        input.handleKey(keyCode: 0x41, pressed: true)
        input.handleMouseButton(.right, pressed: true)
        forwarder.setQueueFull(true)
        input.handleKey(keyCode: 0x41, pressed: false)
        input.releaseAllInputs()
        XCTAssertTrue(input.hasHeldInputs)

        forwarder.setQueueFull(false)
        for _ in 0..<2 {
            XCTAssertEqual(forwarder.releaseAccepted.wait(timeout: .now() + 1), .success)
        }
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .key(code: 0x41, pressed: true, mods: []), .mouseButton(pressed: true, button: .right),
            .key(code: 0x41, pressed: false, mods: []), .mouseButton(pressed: false, button: .right),
        ])
    }

    func testRejectedPressIsNotHeldAndPendingReleaseCannotReachANewSession() {
        let forwarder = MockInputForwarder()
        let input = AppleInputController(forwarder: forwarder)
        input.setInputEnabled(true)
        forwarder.setQueueFull(true)
        input.handleKey(keyCode: 0x42, pressed: true)
        input.handleMouseButton(.left, pressed: true)
        XCTAssertFalse(input.hasHeldInputs)

        forwarder.setQueueFull(false)
        input.handleKey(keyCode: 0x41, pressed: true)
        forwarder.setQueueFull(true)
        input.handleKey(keyCode: 0x41, pressed: false)
        XCTAssertTrue(input.hasHeldInputs)
        input.setInputEnabled(false)
        XCTAssertFalse(input.hasHeldInputs)

        forwarder.clear()
        forwarder.setQueueFull(false)
        input.setInputEnabled(true)
        input.handleKey(keyCode: 0x41, pressed: true)
        XCTAssertEqual(forwarder.releaseAccepted.wait(timeout: .now() + 0.05), .timedOut)
        XCTAssertEqual(forwarder.snapshot(), [.key(code: 0x41, pressed: true, mods: [])])
        input.setInputEnabled(false)
    }

    func testDirectTouchClickDragAndClampAcrossLetterbox() {
        let forwarder = MockInputForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1600, height: 1200),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)

        XCTAssertNil(input.handleTouchBegan(pointerId: 1, at: CGPoint(x: 800, y: 50)))
        XCTAssertTrue(forwarder.snapshot().isEmpty)

        let down = input.handleTouchBegan(pointerId: 2, at: CGPoint(x: 800, y: 600))
        XCTAssertNotNil(down)

        let dragged = input.handleTouchMoved(pointerId: 2, to: CGPoint(x: 1600, y: 1180))
        XCTAssertEqual(dragged?.referenceX, 1919)
        XCTAssertEqual(dragged?.referenceY, 1079)
        XCTAssertEqual(dragged?.isInsideVideoRect, false)

        _ = input.handleTouchEnded(pointerId: 2, at: CGPoint(x: 1600, y: 1180))

        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .left),
            .mousePos(x: 1919, y: 1079, refW: 1920, refH: 1080),
            .mousePos(x: 1919, y: 1079, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .left),
        ])
        XCTAssertFalse(input.hasHeldInputs)
    }

    /// Regression test for P2-2: clicking inside letterbox black bars with a mouse must emit zero
    /// events, while starting inside the video and dragging into the black bar still releases cleanly.
    func testMouseClickInLetterboxBlackBarIsIgnoredWhileDragOutStillReleases() {
        let forwarder = MockInputForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1600, height: 1200),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)

        // Press and release in top black bar (800, 50) -> completely ignored.
        input.handleMouseButton(.left, pressed: true, at: CGPoint(x: 800, y: 50))
        input.handleMouseButton(.left, pressed: false, at: CGPoint(x: 800, y: 50))
        XCTAssertTrue(forwarder.snapshot().isEmpty)
        XCTAssertFalse(input.hasHeldInputs)

        // Press inside video center (800, 600), drag out to top black bar (800, 50), and release -> clamps to (960, 0) & releases.
        input.handleMouseButton(.left, pressed: true, at: CGPoint(x: 800, y: 600))
        input.handleMouseButton(.left, pressed: false, at: CGPoint(x: 800, y: 50))
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .left),
            .mousePos(x: 960, y: 0, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .left),
        ])
        XCTAssertFalse(input.hasHeldInputs)
    }

    /// Regression test for P1-2 (concurrent thread): stopping input from another thread while a touch
    /// dispatch is mid-flight must NEVER interleave release before press; the final event must be release.
    func testConcurrentStopDuringTouchSendAlwaysReleasesAfterPress() {
        let forwarder = MockInputForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1920, height: 1080),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)

        let enteredMove = DispatchSemaphore(value: 0)
        let allowMoveReturn = DispatchSemaphore(value: 0)
        forwarder.onSendMousePosition = {
            enteredMove.signal()
            allowMoveReturn.wait()
        }

        let touchDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            _ = input.handleTouchBegan(pointerId: 1, at: CGPoint(x: 960, y: 540))
            touchDone.signal()
        }

        XCTAssertEqual(enteredMove.wait(timeout: .now() + 2), .success)

        // Concurrently request stop from a network-like thread while touch dispatch is suspended.
        let stopDone = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            input.setInputEnabled(false)
            stopDone.signal()
        }

        // Brief delay to ensure stop thread is contending on the serialized input path.
        usleep(20_000)
        allowMoveReturn.signal()

        XCTAssertEqual(touchDone.wait(timeout: .now() + 2), .success)
        XCTAssertEqual(stopDone.wait(timeout: .now() + 2), .success)

        XCTAssertFalse(input.isInputEnabled)
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .left),
            .mouseButton(pressed: false, button: .left),
        ])
    }

    /// Regression test for P1-2 (same-thread re-entrant): disabling input synchronously inside a
    /// forwarder callback must not deadlock and must abort any subsequent press while releasing held keys.
    func testReentrantStopInsideForwarderNeverLeavesStuckButton() {
        let forwarder = MockInputForwarder()
        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1920, height: 1080),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.setInputEnabled(true)

        // Hold a key first, then trigger re-entrant disable inside sendMousePosition.
        input.handleKey(keyCode: 0x41, pressed: true)
        forwarder.clear()

        forwarder.onSendMousePosition = {
            input.setInputEnabled(false)
        }

        _ = input.handleTouchBegan(pointerId: 1, at: CGPoint(x: 960, y: 540))

        XCTAssertFalse(input.isInputEnabled)
        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .key(code: 0x41, pressed: false, mods: []),
        ])
    }

    func testNativeTouchFallsBackToDirectMouseWhenHostReturnsUnsupported() {
        let forwarder = MockInputForwarder()
        forwarder.featureFlags = UInt32(FL_FF_PEN_TOUCH_EVENTS)
        forwarder.touchReturnCode = FL_ERR_UNSUPPORTED

        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1920, height: 1080),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.touchInputMode = .nativeMultiTouchWithFallback
        input.setInputEnabled(true)

        _ = input.handleTouchBegan(pointerId: 1, at: CGPoint(x: 960, y: 540))
        _ = input.handleTouchEnded(pointerId: 1, at: CGPoint(x: 960, y: 540))

        XCTAssertEqual(forwarder.snapshot(), [
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: true, button: .left),
            .mousePos(x: 960, y: 540, refW: 1920, refH: 1080),
            .mouseButton(pressed: false, button: .left),
        ])
    }

    func testFocusLossReleasesHeldMouseKeyboardTouchesAndNonNeutralGamepadsIdempotently() {
        let forwarder = MockInputForwarder()
        forwarder.featureFlags = UInt32(FL_FF_PEN_TOUCH_EVENTS)

        let mapper = VideoCoordinateMapper(layout: VideoViewportLayout(
            containerSize: CGSize(width: 1920, height: 1080),
            videoSize: CGSize(width: 1920, height: 1080)
        ))
        let input = AppleInputController(coordinateMapper: mapper, forwarder: forwarder)
        input.touchInputMode = .nativeMultiTouchWithFallback
        input.setInputEnabled(true)

        input.handleMouseButton(.left, pressed: true)
        input.handleMouseButton(.right, pressed: true)
        input.handleKey(keyCode: 0x41, pressed: true, modifiers: [.shift])
        input.handleKey(keyCode: 0x57, pressed: true, modifiers: [.shift])
        _ = input.handleTouchBegan(pointerId: 9, at: CGPoint(x: 100, y: 100))
        input.handleGamepad(
            controllerNumber: 0,
            activeGamepadMask: 0x3,
            state: RemoteGamepadState(buttonFlags: 0x1000, leftTrigger: 200, leftStickX: 12000)
        )
        input.handleGamepad(
            controllerNumber: 1,
            activeGamepadMask: 0x3,
            state: .neutral
        )

        XCTAssertTrue(input.hasHeldInputs)
        forwarder.clear()

        input.releaseAllInputs()

        XCTAssertFalse(input.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [
            .mouseButton(pressed: false, button: .left),
            .mouseButton(pressed: false, button: .right),
            .key(code: 0x41, pressed: false, mods: []),
            .key(code: 0x57, pressed: false, mods: []),
            .touch(type: UInt8(FL_TOUCH_EVENT_CANCEL_ALL), pointerId: 0, x: 0, y: 0),
            .gamepad(controller: 0, mask: 0x3, state: .neutral),
        ])

        forwarder.clear()
        input.releaseAllInputs()
        XCTAssertTrue(forwarder.snapshot().isEmpty)
    }

    func testPlayerStopReleasesHeldInputsAndBlocksSubsequentInput() throws {
        let forwarder = MockInputForwarder()
        let inputController = AppleInputController(
            coordinateMapper: VideoCoordinateMapper(layout: VideoViewportLayout(
                containerSize: CGSize(width: 1920, height: 1080),
                videoSize: CGSize(width: 1920, height: 1080)
            )),
            forwarder: forwarder
        )

        final class SimpleBackend: StreamingCoreBackend, @unchecked Sendable {
            func startConnection(token: UInt64, params: AppleStreamLaunchParameters, callbacks: StreamingCoreCallbacks) -> Int32 {
                _ = callbacks.onVideoSetup(token, params.codec.limelightFormatMask, params.width, params.height, params.fps)
                callbacks.onConnectionStarted(token)
                return 0
            }
            func interruptConnection() {}
            func stopConnection() {}
            func detachCallbacks(token: UInt64) {}
            func requestIdrFrame() {}
            func stageName(for stage: Int32) -> String { "ok" }
        }

        let player = AppleStreamPlayer(
            backend: SimpleBackend(),
            audioRenderer: AVAudioEngineAudioRenderer(enableHardwareOutput: false),
            inputController: inputController,
            sessionGate: ProcessStreamingSessionGate()
        )

        let connected = expectation(description: "connected")
        player.setEventHandler { event in
            if case .connectionStarted = event { connected.fulfill() }
        }

        let params = AppleStreamLaunchParameters(
            attemptId: 901,
            address: "192.168.1.88",
            remoteInputAesKey: Data(repeating: 0x55, count: 16),
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: 901)
        )
        try player.start(with: params)
        wait(for: [connected], timeout: 2.0)

        XCTAssertTrue(player.inputController.isInputEnabled)
        player.inputController.handleKey(keyCode: 0x20, pressed: true)
        XCTAssertTrue(player.inputController.hasHeldInputs)

        forwarder.clear()
        player.stopAndWait()

        XCTAssertFalse(player.inputController.isInputEnabled)
        XCTAssertFalse(player.inputController.hasHeldInputs)
        XCTAssertEqual(forwarder.snapshot(), [.key(code: 0x20, pressed: false, mods: [])])

        forwarder.clear()
        player.inputController.handleKey(keyCode: 0x20, pressed: true)
        XCTAssertTrue(forwarder.snapshot().isEmpty)
    }
}
