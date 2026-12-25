// SPDX-License-Identifier: GPL-3.0-only

import CFlashLinkClientCore
import CoreGraphics
import Foundation

public enum RemoteMouseButton: Int32, Sendable, Hashable, CaseIterable {
    case left = 1
    case middle = 2
    case right = 3
    case x1 = 4
    case x2 = 5
}

public struct RemoteKeyModifiers: OptionSet, Sendable, Hashable {
    public let rawValue: Int8
    public init(rawValue: Int8) { self.rawValue = rawValue }

    public static let shift = RemoteKeyModifiers(rawValue: Int8(FL_MODIFIER_SHIFT))
    public static let ctrl  = RemoteKeyModifiers(rawValue: Int8(FL_MODIFIER_CTRL))
    public static let alt   = RemoteKeyModifiers(rawValue: Int8(FL_MODIFIER_ALT))
    public static let meta  = RemoteKeyModifiers(rawValue: Int8(FL_MODIFIER_META))
}

public enum TouchInputMode: String, Sendable, Equatable {
    /// Translates touch down/move/up into absolute mouse position + left button (universal desktop & Galgame support).
    case directMouse
    /// Sends native multi-touch events via `LiSendTouchEvent` when host advertises `LI_FF_PEN_TOUCH_EVENTS`,
    /// falling back to `directMouse` automatically when unsupported.
    case nativeMultiTouchWithFallback
}

public struct RemoteGamepadState: Sendable, Equatable {
    public var buttonFlags: Int32
    public var leftTrigger: UInt8
    public var rightTrigger: UInt8
    public var leftStickX: Int16
    public var leftStickY: Int16
    public var rightStickX: Int16
    public var rightStickY: Int16

    public init(
        buttonFlags: Int32 = 0,
        leftTrigger: UInt8 = 0,
        rightTrigger: UInt8 = 0,
        leftStickX: Int16 = 0,
        leftStickY: Int16 = 0,
        rightStickX: Int16 = 0,
        rightStickY: Int16 = 0
    ) {
        self.buttonFlags = buttonFlags
        self.leftTrigger = leftTrigger
        self.rightTrigger = rightTrigger
        self.leftStickX = leftStickX
        self.leftStickY = leftStickY
        self.rightStickX = rightStickX
        self.rightStickY = rightStickY
    }

    public static let neutral = RemoteGamepadState()

    public var isNeutral: Bool {
        self == .neutral
    }
}

/// Low-level transport abstraction for sending input events to `engines/client-core`.
public protocol StreamingInputForwarding: Sendable {
    @discardableResult func sendMousePosition(x: Int16, y: Int16, referenceWidth: Int16, referenceHeight: Int16) -> Int32
    @discardableResult func sendMouseMove(deltaX: Int16, deltaY: Int16) -> Int32
    @discardableResult func sendMouseButton(pressed: Bool, button: RemoteMouseButton) -> Int32
    @discardableResult func sendHighResScroll(vertical: Int16) -> Int32
    @discardableResult func sendHighResHScroll(horizontal: Int16) -> Int32
    @discardableResult func sendTouchEvent(
        eventType: UInt8,
        pointerId: UInt32,
        x: Float,
        y: Float,
        pressure: Float,
        contactAreaMajor: Float,
        contactAreaMinor: Float,
        rotation: UInt16
    ) -> Int32
    @discardableResult func sendKeyboardEvent(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers, flags: Int8) -> Int32
    @discardableResult func sendUtf8Text(_ text: String) -> Int32
    @discardableResult func sendMultiControllerEvent(
        controllerNumber: Int16,
        activeGamepadMask: Int16,
        state: RemoteGamepadState
    ) -> Int32
    func hostFeatureFlags() -> UInt32
}

public struct ClientCoreInputForwarder: StreamingInputForwarding {
    public init() {}

    @discardableResult
    public func sendMousePosition(x: Int16, y: Int16, referenceWidth: Int16, referenceHeight: Int16) -> Int32 {
        fl_core_send_mouse_position(x, y, referenceWidth, referenceHeight)
    }

    @discardableResult
    public func sendMouseMove(deltaX: Int16, deltaY: Int16) -> Int32 {
        fl_core_send_mouse_move(deltaX, deltaY)
    }

    @discardableResult
    public func sendMouseButton(pressed: Bool, button: RemoteMouseButton) -> Int32 {
        let action: Int8 = pressed ? Int8(FL_BUTTON_ACTION_PRESS) : Int8(FL_BUTTON_ACTION_RELEASE)
        return fl_core_send_mouse_button(action, button.rawValue)
    }

    @discardableResult
    public func sendHighResScroll(vertical: Int16) -> Int32 {
        fl_core_send_high_res_scroll(vertical)
    }

    @discardableResult
    public func sendHighResHScroll(horizontal: Int16) -> Int32 {
        fl_core_send_high_res_hscroll(horizontal)
    }

    @discardableResult
    public func sendTouchEvent(
        eventType: UInt8,
        pointerId: UInt32,
        x: Float,
        y: Float,
        pressure: Float,
        contactAreaMajor: Float,
        contactAreaMinor: Float,
        rotation: UInt16
    ) -> Int32 {
        fl_core_send_touch_event(
            eventType,
            pointerId,
            x,
            y,
            pressure,
            contactAreaMajor,
            contactAreaMinor,
            rotation
        )
    }

    @discardableResult
    public func sendKeyboardEvent(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers, flags: Int8) -> Int32 {
        let action: Int8 = pressed ? Int8(FL_KEY_ACTION_DOWN) : Int8(FL_KEY_ACTION_UP)
        return fl_core_send_keyboard_event(keyCode, action, modifiers.rawValue, flags)
    }

    @discardableResult
    public func sendUtf8Text(_ text: String) -> Int32 {
        guard !text.isEmpty else { return 0 }
        return text.withCString { ptr in
            fl_core_send_utf8_text(ptr, UInt32(strlen(ptr)))
        }
    }

    @discardableResult
    public func sendMultiControllerEvent(
        controllerNumber: Int16,
        activeGamepadMask: Int16,
        state: RemoteGamepadState
    ) -> Int32 {
        fl_core_send_multi_controller_event(
            controllerNumber,
            activeGamepadMask,
            state.buttonFlags,
            state.leftTrigger,
            state.rightTrigger,
            state.leftStickX,
            state.leftStickY,
            state.rightStickX,
            state.rightStickY
        )
    }

    public func hostFeatureFlags() -> UInt32 {
        fl_core_get_host_feature_flags()
    }
}

/// Manages coordinate-mapped touch, mouse, keyboard, and gamepad input forwarding, while tracking
/// every pressed/active state so focus loss or stream stop releases everything cleanly.
///
/// Serialization invariant:
/// Enable checks, held-state tracking, forwarding calls, and `releaseAllInputs` execute under
/// one serialized path (`serialLock`). Concurrent stop/reset calls always run strictly AFTER any
/// in-progress press sequence completes, and re-entrant stop calls defer release to outer scope
/// exit while immediately aborting any pending press — eliminating release-before-press stuck keys.
public final class AppleInputController: @unchecked Sendable {
    public let coordinateMapper: VideoCoordinateMapper
    private let forwarder: StreamingInputForwarding
    private let serialLock = NSRecursiveLock()

    private var acceptingInput = false
    private var touchMode: TouchInputMode = .directMouse
    private var dispatchDepth = 0
    private var deferredReleasePending = false

    // Active pressed state tracked for deterministic release on focus loss or teardown.
    private var pressedMouseButtons: Set<RemoteMouseButton> = []
    private var pressedKeys: Set<Int16> = []
    private enum Release {
        case key(Int16, RemoteKeyModifiers, Int8)
        case mouse(RemoteMouseButton)
    }
    private var pendingReleases: [Release] = []
    private var retryScheduled = false
    private var activeNativeTouchPointers: Set<UInt32> = []
    private var activeMouseSimulatedTouchPointer: UInt32?
    private var activeGamepads: [Int16: (mask: Int16, state: RemoteGamepadState)] = [:]

    public init(
        coordinateMapper: VideoCoordinateMapper = VideoCoordinateMapper(),
        forwarder: StreamingInputForwarding = ClientCoreInputForwarder()
    ) {
        self.coordinateMapper = coordinateMapper
        self.forwarder = forwarder
    }

    public var touchInputMode: TouchInputMode {
        get {
            serialLock.lock()
            defer { serialLock.unlock() }
            return touchMode
        }
        set {
            serialLock.lock()
            touchMode = newValue
            serialLock.unlock()
        }
    }

    public var isInputEnabled: Bool {
        serialLock.lock()
        defer { serialLock.unlock() }
        return acceptingInput
    }

    /// Enables or disables input forwarding. Disabling automatically releases all held inputs
    /// strictly after any in-flight input dispatch completes.
    public func setInputEnabled(_ enabled: Bool) {
        if !enabled {
            releaseAllInputs(disableAfterRelease: true)
        } else {
            serialLock.lock()
            acceptingInput = true
            serialLock.unlock()
        }
    }

    /// Validate under the same lock as disable/release, so a delayed start or
    /// resume cannot undo a stop that already closed the input gate.
    func enableIfCurrent(_ isCurrent: () -> Bool) {
        serialLock.lock()
        defer { serialLock.unlock() }
        if isCurrent() { acceptingInput = true }
    }

    // MARK: - Touch input (iOS / iPadOS)

    @discardableResult
    public func handleTouchBegan(
        pointerId: UInt32,
        at localPoint: CGPoint,
        pressure: Float = 0.0,
        ignoreLetterboxStarts: Bool = true
    ) -> MappedVideoPoint? {
        withSerializedInput {
            guard acceptingInput else { return nil }
            guard let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: !ignoreLetterboxStarts) else {
                return nil
            }

            if touchMode == .nativeMultiTouchWithFallback &&
                (forwarder.hostFeatureFlags() & UInt32(FL_FF_PEN_TOUCH_EVENTS)) != 0 {
                let res = forwarder.sendTouchEvent(
                    eventType: UInt8(FL_TOUCH_EVENT_DOWN),
                    pointerId: pointerId,
                    x: mapped.normalizedX,
                    y: mapped.normalizedY,
                    pressure: pressure,
                    contactAreaMajor: 0,
                    contactAreaMinor: 0,
                    rotation: UInt16(FL_ROT_UNKNOWN)
                )
                if res != FL_ERR_UNSUPPORTED {
                    activeNativeTouchPointers.insert(pointerId)
                    return mapped
                }
                guard acceptingInput else { return nil }
            }

            // Direct mouse simulation: position cursor accurately, then press left button.
            guard activeMouseSimulatedTouchPointer == nil else {
                return mapped
            }

            guard readyForPressLocked(),
                  forwarder.sendMousePosition(
                    x: mapped.referenceX, y: mapped.referenceY,
                    referenceWidth: mapped.referenceWidth, referenceHeight: mapped.referenceHeight
                  ) == 0, acceptingInput,
                  forwarder.sendMouseButton(pressed: true, button: .left) == 0 else { return nil }
            activeMouseSimulatedTouchPointer = pointerId
            pressedMouseButtons.insert(.left)
            return mapped
        }
    }

    @discardableResult
    public func handleTouchMoved(
        pointerId: UInt32,
        to localPoint: CGPoint,
        pressure: Float = 0.0
    ) -> MappedVideoPoint? {
        withSerializedInput {
            guard acceptingInput else { return nil }
            guard let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: true) else {
                return nil
            }

            if activeNativeTouchPointers.contains(pointerId) {
                forwarder.sendTouchEvent(
                    eventType: UInt8(FL_TOUCH_EVENT_MOVE),
                    pointerId: pointerId,
                    x: mapped.normalizedX,
                    y: mapped.normalizedY,
                    pressure: pressure,
                    contactAreaMajor: 0,
                    contactAreaMinor: 0,
                    rotation: UInt16(FL_ROT_UNKNOWN)
                )
                return mapped
            }

            if activeMouseSimulatedTouchPointer == pointerId {
                forwarder.sendMousePosition(
                    x: mapped.referenceX,
                    y: mapped.referenceY,
                    referenceWidth: mapped.referenceWidth,
                    referenceHeight: mapped.referenceHeight
                )
                return mapped
            }

            return nil
        }
    }

    @discardableResult
    public func handleTouchEnded(
        pointerId: UInt32,
        at localPoint: CGPoint,
        cancelled: Bool = false
    ) -> MappedVideoPoint? {
        withSerializedInput {
            let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: true)
            let wasNative = activeNativeTouchPointers.remove(pointerId) != nil
            let wasSimMouse = activeMouseSimulatedTouchPointer == pointerId
            if wasSimMouse {
                activeMouseSimulatedTouchPointer = nil
                pressedMouseButtons.remove(.left)
            }
            guard acceptingInput else { return nil }

            if wasNative {
                let type: UInt8 = cancelled ? UInt8(FL_TOUCH_EVENT_CANCEL) : UInt8(FL_TOUCH_EVENT_UP)
                forwarder.sendTouchEvent(
                    eventType: type,
                    pointerId: pointerId,
                    x: mapped?.normalizedX ?? 0,
                    y: mapped?.normalizedY ?? 0,
                    pressure: 0,
                    contactAreaMajor: 0,
                    contactAreaMinor: 0,
                    rotation: UInt16(FL_ROT_UNKNOWN)
                )
                return mapped
            }

            if wasSimMouse {
                if let mapped, !cancelled {
                    forwarder.sendMousePosition(
                        x: mapped.referenceX,
                        y: mapped.referenceY,
                        referenceWidth: mapped.referenceWidth,
                        referenceHeight: mapped.referenceHeight
                    )
                }
                sendReleaseLocked(.mouse(.left))
                return mapped
            }

            return nil
        }
    }

    // MARK: - Pointer & mouse input (macOS / iPadOS external mouse)

    @discardableResult
    public func handlePointerMoved(to localPoint: CGPoint, clampToVideoBounds: Bool = true) -> MappedVideoPoint? {
        withSerializedInput {
            guard acceptingInput else { return nil }
            guard let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: clampToVideoBounds) else {
                return nil
            }
            forwarder.sendMousePosition(
                x: mapped.referenceX,
                y: mapped.referenceY,
                referenceWidth: mapped.referenceWidth,
                referenceHeight: mapped.referenceHeight
            )
            return mapped
        }
    }

    public func handleRelativeMouseMove(delta: CGVector) {
        withSerializedInput {
            guard acceptingInput else { return }
            let mapped = coordinateMapper.mapRelativeDelta(delta)
            let dx = Int16(clamping: Int(mapped.dx.rounded()))
            let dy = Int16(clamping: Int(mapped.dy.rounded()))
            if dx != 0 || dy != 0 {
                forwarder.sendMouseMove(deltaX: dx, deltaY: dy)
            }
        }
    }

    /// Sends an already-scaled integer relative mouse delta (used by trackpad motion accumulators
    /// that track fractional sub-pixel remainders across touch samples).
    public func handleRawRelativeMouseMove(deltaX: Int16, deltaY: Int16) {
        withSerializedInput {
            guard acceptingInput, deltaX != 0 || deltaY != 0 else { return }
            forwarder.sendMouseMove(deltaX: deltaX, deltaY: deltaY)
        }
    }

    /// Forwards mouse press/release. Positioned presses falling inside letterbox/pillarbox black bars
    /// are ignored (matching direct-touch behavior), and releases for ignored presses are skipped,
    /// while drags that started inside the video rectangle still release cleanly if dragged out.
    public func handleMouseButton(_ button: RemoteMouseButton, pressed: Bool, at localPoint: CGPoint? = nil) {
        withSerializedInput {
            guard acceptingInput else { return }

            if pressed {
                guard readyForPressLocked() else { return }
                if let localPoint {
                    guard let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: false),
                          forwarder.sendMousePosition(
                            x: mapped.referenceX, y: mapped.referenceY,
                            referenceWidth: mapped.referenceWidth, referenceHeight: mapped.referenceHeight
                          ) == 0, acceptingInput else { return }
                }
                if forwarder.sendMouseButton(pressed: true, button: button) == 0 {
                    pressedMouseButtons.insert(button)
                }
            } else {
                let wasPressed = pressedMouseButtons.remove(button) != nil
                if let localPoint {
                    guard wasPressed else { return }
                    if let mapped = coordinateMapper.mapPoint(localPoint, clampToVideoBounds: true) {
                        forwarder.sendMousePosition(
                            x: mapped.referenceX, y: mapped.referenceY,
                            referenceWidth: mapped.referenceWidth, referenceHeight: mapped.referenceHeight
                        )
                    }
                }
                sendReleaseLocked(.mouse(button))
            }
        }
    }

    public func handleScroll(vertical: Int16, horizontal: Int16 = 0) {
        withSerializedInput {
            guard acceptingInput else { return }
            if vertical != 0 {
                forwarder.sendHighResScroll(vertical: vertical)
            }
            if horizontal != 0 {
                forwarder.sendHighResHScroll(horizontal: horizontal)
            }
        }
    }

    // MARK: - Keyboard input

    public func handleKey(keyCode: Int16, pressed: Bool, modifiers: RemoteKeyModifiers = [], flags: Int8 = 0) {
        withSerializedInput {
            guard acceptingInput else { return }
            if pressed {
                guard readyForPressLocked(),
                      forwarder.sendKeyboardEvent(keyCode: keyCode, pressed: true, modifiers: modifiers, flags: flags) == 0 else { return }
                pressedKeys.insert(keyCode)
            } else {
                pressedKeys.remove(keyCode)
                sendReleaseLocked(.key(keyCode, modifiers, flags))
            }
        }
    }

    public func sendText(_ text: String) {
        withSerializedInput {
            guard acceptingInput, !text.isEmpty else { return }
            forwarder.sendUtf8Text(text)
        }
    }

    // MARK: - Gamepad input

    public func handleGamepad(controllerNumber: Int16, activeGamepadMask: Int16, state: RemoteGamepadState) {
        withSerializedInput {
            guard acceptingInput else { return }
            activeGamepads[controllerNumber] = (activeGamepadMask, state)
            forwarder.sendMultiControllerEvent(
                controllerNumber: controllerNumber,
                activeGamepadMask: activeGamepadMask,
                state: state
            )
        }
    }

    // MARK: - Focus loss & teardown reset

    /// Releases every currently held mouse button, key, active touch, and non-neutral gamepad state.
    /// Idempotent and strictly serialized with all input forwarding paths.
    public func releaseAllInputs(disableAfterRelease: Bool = false) {
        serialLock.lock()
        defer { serialLock.unlock() }

        if disableAfterRelease {
            acceptingInput = false
        }

        if dispatchDepth > 0 {
            // Re-entrant call from inside an active forwarder callback: defer final release to
            // the outermost `withSerializedInput` exit so release is guaranteed to be last.
            deferredReleasePending = true
            return
        }

        performReleaseAllInputsLocked()
    }

    // AppKit may deliver a drag or key-up after a focus change, input reset or new session.
    // Query the existing held state instead of keeping a second copy in the view.
    func isMouseButtonPressed(_ button: RemoteMouseButton) -> Bool {
        serialLock.lock()
        defer { serialLock.unlock() }
        return pressedMouseButtons.contains(button)
    }

    func isKeyPressed(_ keyCode: Int16) -> Bool {
        serialLock.lock()
        defer { serialLock.unlock() }
        return pressedKeys.contains(keyCode)
    }

    /// Inspection helper for diagnostics and unit tests.
    public var hasHeldInputs: Bool {
        serialLock.lock()
        defer { serialLock.unlock() }
        return !pendingReleases.isEmpty ||
            !pressedMouseButtons.isEmpty ||
            !pressedKeys.isEmpty ||
            !activeNativeTouchPointers.isEmpty ||
            activeMouseSimulatedTouchPointer != nil ||
            activeGamepads.values.contains(where: { !$0.state.isNeutral })
    }

    // MARK: - Private serialization helpers

    private func withSerializedInput<R>(_ body: () -> R) -> R {
        serialLock.lock()
        dispatchDepth += 1
        defer {
            dispatchDepth -= 1
            if dispatchDepth == 0 && deferredReleasePending {
                deferredReleasePending = false
                performReleaseAllInputsLocked()
            }
            serialLock.unlock()
        }
        return body()
    }

    // Never replay a press. Give a rejected release priority over the next press,
    // even if focus was lost and no further events arrive from the view.
    private func readyForPressLocked() -> Bool {
        retryReleasesLocked()
        return acceptingInput && pendingReleases.isEmpty
    }

    private func sendReleaseLocked(_ release: Release) {
        let status: Int32
        switch release {
        case let .key(code, modifiers, flags):
            status = forwarder.sendKeyboardEvent(keyCode: code, pressed: false, modifiers: modifiers, flags: flags)
        case let .mouse(button):
            status = forwarder.sendMouseButton(pressed: false, button: button)
        }
        guard status == FL_INPUT_QUEUE_FULL, acceptingInput else { return }
        pendingReleases.append(release)
        guard !retryScheduled else { return }
        retryScheduled = true
        // Capture no packets here. Disabling input drains the session's pending list.
        DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
            guard let self else { return }
            self.withSerializedInput {
                self.retryScheduled = false
                self.retryReleasesLocked()
            }
        }
    }

    private func retryReleasesLocked() {
        guard !pendingReleases.isEmpty else { return }
        let pending = pendingReleases
        pendingReleases.removeAll()
        for release in pending { sendReleaseLocked(release) }
    }

    private func performReleaseAllInputsLocked() {
        let buttonsToRelease = Array(pressedMouseButtons).sorted { $0.rawValue < $1.rawValue }
        let keysToRelease = Array(pressedKeys).sorted()
        let hadNativeTouches = !activeNativeTouchPointers.isEmpty
        let gamepadsToNeutralize = activeGamepads.filter { !$0.value.state.isNeutral }

        pressedMouseButtons.removeAll()
        pressedKeys.removeAll()
        activeNativeTouchPointers.removeAll()
        activeMouseSimulatedTouchPointer = nil
        for (controller, entry) in gamepadsToNeutralize {
            activeGamepads[controller] = (entry.mask, .neutral)
        }

        retryReleasesLocked()
        for button in buttonsToRelease {
            sendReleaseLocked(.mouse(button))
        }
        for keyCode in keysToRelease {
            sendReleaseLocked(.key(keyCode, [], 0))
        }
        if hadNativeTouches {
            forwarder.sendTouchEvent(
                eventType: UInt8(FL_TOUCH_EVENT_CANCEL_ALL),
                pointerId: 0,
                x: 0,
                y: 0,
                pressure: 0,
                contactAreaMajor: 0,
                contactAreaMinor: 0,
                rotation: UInt16(FL_ROT_UNKNOWN)
            )
        }
        for (controller, entry) in gamepadsToNeutralize.sorted(by: { $0.key < $1.key }) {
            forwarder.sendMultiControllerEvent(
                controllerNumber: controller,
                activeGamepadMask: entry.mask,
                state: .neutral
            )
        }
    }
}
