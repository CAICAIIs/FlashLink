// SPDX-License-Identifier: GPL-3.0-only

import AVFoundation
import Foundation
import SwiftUI

#if canImport(UIKit)
import UIKit

/// UIKit host view hosting `AVSampleBufferDisplayLayer`, updating `VideoCoordinateMapper`
/// on every layout/rotation change, recognizing direct-touch / trackpad / pinch-zoom / scroll
/// gestures via `MobileTouchGestureEngine`, and hosting an IME-safe hidden on-screen keyboard
/// input bridge (`VirtualKeyboardBridge`).
public final class DisplayLayerHostUIView: UIView {
    private let displayLayer: AVSampleBufferDisplayLayer
    private let inputController: AppleInputController?
    private let gestureEngine: MobileTouchGestureEngine?
    private let keyboardBridge: VirtualKeyboardBridge?
    private let onMappedTouch: ((MappedVideoPoint) -> Void)?
    private let onViewportTransformChanged: ((VideoViewportTransform) -> Void)?
    private let feedbackProxy = GestureFeedbackProxy()

    private var touchPointerIds: [ObjectIdentifier: UInt32] = [:]
    private var nextPointerId: UInt32 = 1
    private var lastBoundsSize: CGSize = .zero
    private var longPressTask: Task<Void, Never>?
    private var keyboardField: RemoteKeyboardInputField?
    private var accessoryBar: RemoteKeyboardAccessoryBar?

    public init(
        displayLayer: AVSampleBufferDisplayLayer,
        inputController: AppleInputController? = nil,
        interactionMode: ApplePointerInteractionMode = .directTouch,
        gestureConfiguration: MobileGestureConfiguration = MobileGestureConfiguration(),
        onMappedTouch: ((MappedVideoPoint) -> Void)? = nil,
        onViewportTransformChanged: ((VideoViewportTransform) -> Void)? = nil
    ) {
        self.displayLayer = displayLayer
        self.inputController = inputController
        self.onMappedTouch = onMappedTouch
        self.onViewportTransformChanged = onViewportTransformChanged
        if let inputController {
            let engine = MobileTouchGestureEngine(
                inputController: inputController,
                interactionMode: interactionMode,
                configuration: gestureConfiguration
            )
            self.gestureEngine = engine
            self.keyboardBridge = VirtualKeyboardBridge(inputController: inputController)
        } else {
            self.gestureEngine = nil
            self.keyboardBridge = nil
        }

        super.init(frame: .zero)
        backgroundColor = .black
        clipsToBounds = true
        isMultipleTouchEnabled = true
        layer.addSublayer(displayLayer)

        feedbackProxy.owner = self
        gestureEngine?.feedbackDelegate = feedbackProxy
        setupKeyboardInputIfNeeded()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    public var interactionMode: ApplePointerInteractionMode {
        get { gestureEngine?.interactionMode ?? .directTouch }
        set {
            gestureEngine?.interactionMode = newValue
            syncLongPressTimer()
        }
    }

    public var gestureConfiguration: MobileGestureConfiguration {
        get { gestureEngine?.configuration ?? MobileGestureConfiguration() }
        set { gestureEngine?.configuration = newValue }
    }

    public var viewportTransform: VideoViewportTransform {
        inputController?.coordinateMapper.currentLayout.zoomTransform ?? .identity
    }

    public var isOnScreenKeyboardActive: Bool {
        keyboardField?.isFirstResponder ?? false
    }

    @discardableResult
    public func showOnScreenKeyboard() -> Bool {
        guard let keyboardField else { return false }
        return keyboardField.becomeFirstResponder()
    }

    public func hideOnScreenKeyboard() {
        keyboardField?.resignFirstResponder()
        keyboardBridge?.releaseLatchedModifiers()
    }

    @discardableResult
    public func resetZoom() -> VideoViewportTransform {
        guard let engine = gestureEngine else { return .identity }
        let reset = engine.resetZoom()
        applyDisplayLayerFrame()
        return reset
    }

    /// Cancels all active touch gestures, releases any sticky keyboard modifiers,
    /// and resets held mouse/key/gamepad inputs on the player.
    public func cancelActiveInputs() {
        cancelLongPressTimer()
        touchPointerIds.removeAll()
        gestureEngine?.cancelAllGestures()
        keyboardBridge?.releaseLatchedModifiers()
        inputController?.releaseAllInputs()
    }

    public override func willMove(toWindow newWindow: UIWindow?) {
        super.willMove(toWindow: newWindow)
        if newWindow == nil {
            hideOnScreenKeyboard()
            cancelActiveInputs()
        }
    }

    public override func layoutSubviews() {
        super.layoutSubviews()
        let sizeChanged = bounds.size != lastBoundsSize
        lastBoundsSize = bounds.size
        let wasZoomed = viewportTransform.isZoomed
        inputController?.coordinateMapper.updateContainerSize(bounds.size, viewportOffset: .zero, originMode: .topLeft)
        if sizeChanged && wasZoomed {
            onViewportTransformChanged?(.identity)
        }
        applyDisplayLayerFrame()
    }

    public override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let gestureEngine else { return }
        let now = ProcessInfo.processInfo.systemUptime
        for touch in touches {
            let key = ObjectIdentifier(touch)
            let pointerId = nextPointerId
            nextPointerId &+= 1
            if nextPointerId == 0 { nextPointerId = 1 }
            touchPointerIds[key] = pointerId

            let loc = touch.location(in: self)
            gestureEngine.touchBegan(id: pointerId, at: loc, timestamp: now)
        }
        syncLongPressTimer()
    }

    public override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let gestureEngine else { return }
        let now = ProcessInfo.processInfo.systemUptime
        var updates: [(id: UInt32, point: CGPoint)] = []
        updates.reserveCapacity(touches.count)
        for touch in touches {
            let key = ObjectIdentifier(touch)
            guard let pointerId = touchPointerIds[key] else { continue }
            updates.append((id: pointerId, point: touch.location(in: self)))
        }
        gestureEngine.touchesMoved(updates, timestamp: now)
        syncLongPressTimer()
    }

    public override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        finishTouches(touches, cancelled: false)
    }

    public override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        finishTouches(touches, cancelled: true)
    }

    private func finishTouches(_ touches: Set<UITouch>, cancelled: Bool) {
        guard let gestureEngine else { return }
        let now = ProcessInfo.processInfo.systemUptime
        for touch in touches {
            let key = ObjectIdentifier(touch)
            guard let pointerId = touchPointerIds.removeValue(forKey: key) else { continue }
            let loc = touch.location(in: self)
            if cancelled {
                gestureEngine.touchCancelled(id: pointerId, at: loc, timestamp: now)
            } else {
                gestureEngine.touchEnded(id: pointerId, at: loc, timestamp: now)
            }
        }
        syncLongPressTimer()
    }

    private func setupKeyboardInputIfNeeded() {
        guard let keyboardBridge else { return }
        let field = RemoteKeyboardInputField(bridge: keyboardBridge)
        let bar = RemoteKeyboardAccessoryBar(
            bridge: keyboardBridge,
            onDismiss: { [weak self] in
                self?.hideOnScreenKeyboard()
            }
        )
        field.inputAccessoryView = bar
        keyboardBridge.setModifierChangeHandler { [weak bar] modifiers in
            Task { @MainActor [weak bar] in
                bar?.updateLatchedModifiers(modifiers)
            }
        }
        addSubview(field)
        self.keyboardField = field
        self.accessoryBar = bar
    }

    private func applyDisplayLayerFrame() {
        let targetFrame: CGRect
        if let mapper = inputController?.coordinateMapper,
           mapper.currentLayout.zoomTransform.isZoomed,
           mapper.videoDisplayRect.width > 0,
           mapper.videoDisplayRect.height > 0 {
            targetFrame = mapper.videoDisplayRect
        } else {
            targetFrame = bounds
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = targetFrame
        CATransaction.commit()
    }

    private func syncLongPressTimer() {
        cancelLongPressTimer()
        guard let deadline = gestureEngine?.pendingLongPressDeadline else { return }
        let delay = max(0, deadline - ProcessInfo.processInfo.systemUptime)
        longPressTask = Task { @MainActor [weak self] in
            if delay > 0 {
                try? await Task.sleep(nanoseconds: UInt64((delay * 1_000_000_000).rounded()))
            }
            guard !Task.isCancelled, let self else { return }
            self.gestureEngine?.checkLongPress(at: ProcessInfo.processInfo.systemUptime)
            self.syncLongPressTimer()
        }
    }

    private func cancelLongPressTimer() {
        longPressTask?.cancel()
        longPressTask = nil
    }

    fileprivate func handleViewportUpdate(_ transform: VideoViewportTransform) {
        applyDisplayLayerFrame()
        onViewportTransformChanged?(transform)
    }

    fileprivate func handleLongPressFeedback() {
        let generator = UIImpactFeedbackGenerator(style: .medium)
        generator.impactOccurred()
    }

    fileprivate func handleMappedPoint(_ point: MappedVideoPoint) {
        onMappedTouch?(point)
    }

    private final class GestureFeedbackProxy: MobileGestureFeedbackDelegate {
        weak var owner: DisplayLayerHostUIView?

        func mobileGestureDidUpdateViewport(_ transform: VideoViewportTransform) {
            let target = owner
            MainActor.assumeIsolated {
                target?.handleViewportUpdate(transform)
            }
        }

        func mobileGestureDidTriggerLongPressFeedback() {
            let target = owner
            MainActor.assumeIsolated {
                target?.handleLongPressFeedback()
            }
        }

        func mobileGestureDidMapPoint(_ point: MappedVideoPoint) {
            let target = owner
            MainActor.assumeIsolated {
                target?.handleMappedPoint(point)
            }
        }
    }
}

public struct AppleVideoDisplayView: UIViewRepresentable {
    public let presenter: AVSampleBufferDisplayLayerPresenter
    public let inputController: AppleInputController?
    public let interactionMode: ApplePointerInteractionMode
    public let gestureConfiguration: MobileGestureConfiguration
    public let onMappedTouch: ((MappedVideoPoint) -> Void)?
    public let onViewportTransformChanged: ((VideoViewportTransform) -> Void)?

    public init(
        presenter: AVSampleBufferDisplayLayerPresenter,
        inputController: AppleInputController? = nil,
        interactionMode: ApplePointerInteractionMode = .directTouch,
        gestureConfiguration: MobileGestureConfiguration = MobileGestureConfiguration(),
        onMappedTouch: ((MappedVideoPoint) -> Void)? = nil,
        onViewportTransformChanged: ((VideoViewportTransform) -> Void)? = nil
    ) {
        self.presenter = presenter
        self.inputController = inputController
        self.interactionMode = interactionMode
        self.gestureConfiguration = gestureConfiguration
        self.onMappedTouch = onMappedTouch
        self.onViewportTransformChanged = onViewportTransformChanged
    }

    public func makeUIView(context: Context) -> DisplayLayerHostUIView {
        DisplayLayerHostUIView(
            displayLayer: presenter.displayLayer,
            inputController: inputController,
            interactionMode: interactionMode,
            gestureConfiguration: gestureConfiguration,
            onMappedTouch: onMappedTouch,
            onViewportTransformChanged: onViewportTransformChanged
        )
    }

    public func updateUIView(_ uiView: DisplayLayerHostUIView, context: Context) {
        if uiView.interactionMode != interactionMode {
            uiView.interactionMode = interactionMode
        }
        if uiView.gestureConfiguration != gestureConfiguration {
            uiView.gestureConfiguration = gestureConfiguration
        }
        uiView.setNeedsLayout()
    }
}

#elseif canImport(AppKit)
import AppKit
import Carbon.HIToolbox

/// AppKit host view attaching `AVSampleBufferDisplayLayer`, updating `VideoCoordinateMapper`
/// on window resize, forwarding keyboard and mouse events, and releasing held inputs on focus loss.
public final class DisplayLayerHostNSView: NSView {
    private let displayLayer: AVSampleBufferDisplayLayer
    private let inputController: AppleInputController?
    private let onMappedTouch: ((MappedVideoPoint) -> Void)?
    private var trackingArea: NSTrackingArea?
    nonisolated(unsafe) private var windowResignObserver: NSObjectProtocol?

    public init(
        displayLayer: AVSampleBufferDisplayLayer,
        inputController: AppleInputController? = nil,
        onMappedTouch: ((MappedVideoPoint) -> Void)? = nil
    ) {
        self.displayLayer = displayLayer
        self.inputController = inputController
        self.onMappedTouch = onMappedTouch
        super.init(frame: .zero)
        wantsLayer = true
        // Use AppKit's backing layer so the presenter can identify the owning view and window.
        layer?.backgroundColor = NSColor.black.cgColor
        layer?.addSublayer(displayLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    deinit {
        if let obs = windowResignObserver {
            NotificationCenter.default.removeObserver(obs)
        }
    }

    public override var acceptsFirstResponder: Bool { true }

    public override func resignFirstResponder() -> Bool {
        guard super.resignFirstResponder() else { return false }
        inputController?.releaseAllInputs()
        return true
    }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let obs = windowResignObserver {
            NotificationCenter.default.removeObserver(obs)
            windowResignObserver = nil
            inputController?.releaseAllInputs()
        }
        if let window {
            windowResignObserver = NotificationCenter.default.addObserver(
                forName: NSWindow.didResignKeyNotification,
                object: window,
                queue: .main
            ) { [weak self] _ in
                self?.inputController?.releaseAllInputs()
            }
        }
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = trackingArea {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeInKeyWindow, .mouseMoved, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    public override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = bounds
        CATransaction.commit()
        inputController?.coordinateMapper.updateContainerSize(bounds.size, viewportOffset: .zero, originMode: .bottomLeft)
    }

    private var hasKeyboardFocus: Bool {
        window?.isKeyWindow == true && window?.firstResponder === self
    }

    public override func keyDown(with event: NSEvent) {
        guard hasKeyboardFocus else { return }
        guard let inputController, inputController.isInputEnabled,
              !event.modifierFlags.contains(.command),
              let key = MacKeyboard.remoteKey(event.keyCode) else {
            super.keyDown(with: event)
            return
        }
        // The host repeats held keys. Never restart a held key from a repeat after focus loss.
        guard !event.isARepeat, !inputController.isKeyPressed(key) else { return }
        inputController.handleKey(keyCode: key, pressed: true, modifiers: MacKeyboard.modifiers(event.modifierFlags))
    }

    public override func keyUp(with event: NSEvent) {
        // Decide ownership on press. Command may have changed while this key was down.
        guard let inputController, let key = MacKeyboard.remoteKey(event.keyCode),
              inputController.isKeyPressed(key) else {
            super.keyUp(with: event)
            return
        }
        inputController.handleKey(keyCode: key, pressed: false, modifiers: MacKeyboard.modifiers(event.modifierFlags))
    }

    public override func flagsChanged(with event: NSEvent) {
        guard hasKeyboardFocus, let inputController, inputController.isInputEnabled else { return }
        if event.modifierFlags.contains(.command) {
            // AppKit can consume key-up as part of a menu shortcut.
            inputController.releaseAllInputs()
            return
        }
        guard let key = MacKeyboard.remoteKey(event.keyCode) else { return }
        let modifiers = MacKeyboard.modifiers(event.modifierFlags)
        // Caps Lock reports latch transitions instead of separate physical down/up events.
        if Int(event.keyCode) == kVK_CapsLock {
            inputController.handleKey(keyCode: key, pressed: true, modifiers: modifiers)
            inputController.handleKey(keyCode: key, pressed: false, modifiers: modifiers)
            return
        }
        let held = inputController.isKeyPressed(key)
        guard let pressed = MacKeyboard.modifierPressed(event, wasPressed: held), pressed != held else { return }
        inputController.handleKey(keyCode: key, pressed: pressed, modifiers: modifiers)
    }

    public override func mouseMoved(with event: NSEvent) {
        guard window?.isKeyWindow == true else { return }
        let point = convert(event.locationInWindow, from: nil)
        if let mapped = inputController?.handlePointerMoved(to: point, clampToVideoBounds: false) {
            onMappedTouch?(mapped)
        }
    }

    public override func mouseDown(with event: NSEvent) { press(.left, event) }
    public override func mouseDragged(with event: NSEvent) { drag(.left, event) }
    public override func mouseUp(with event: NSEvent) { release(.left, event) }

    public override func rightMouseDown(with event: NSEvent) { press(.right, event) }
    public override func rightMouseDragged(with event: NSEvent) { drag(.right, event) }
    public override func rightMouseUp(with event: NSEvent) { release(.right, event) }

    public override func otherMouseDown(with event: NSEvent) { press(otherButton(event), event) }
    public override func otherMouseDragged(with event: NSEvent) { drag(otherButton(event), event) }
    public override func otherMouseUp(with event: NSEvent) { release(otherButton(event), event) }

    private func otherButton(_ event: NSEvent) -> RemoteMouseButton? {
        switch event.buttonNumber {
        case 2: return .middle
        case 3: return .x1
        case 4: return .x2
        default: return nil
        }
    }

    private func press(_ button: RemoteMouseButton?, _ event: NSEvent) {
        guard let button, let inputController, let window, window.isKeyWindow,
              window.makeFirstResponder(self) else { return }
        let point = convert(event.locationInWindow, from: nil)
        inputController.handleMouseButton(button, pressed: true, at: point)
        if inputController.isMouseButtonPressed(button),
           let mapped = inputController.coordinateMapper.mapPoint(point, clampToVideoBounds: false) {
            onMappedTouch?(mapped)
        }
    }

    private func drag(_ button: RemoteMouseButton?, _ event: NSEvent) {
        guard let button, let inputController, inputController.isMouseButtonPressed(button) else { return }
        let point = convert(event.locationInWindow, from: nil)
        if let mapped = inputController.handlePointerMoved(to: point, clampToVideoBounds: true) {
            onMappedTouch?(mapped)
        }
    }

    private func release(_ button: RemoteMouseButton?, _ event: NSEvent) {
        guard let button else { return }
        inputController?.handleMouseButton(button, pressed: false, at: convert(event.locationInWindow, from: nil))
    }

    public override func scrollWheel(with event: NSEvent) {
        // AppKit also sends scroll events to inactive windows. Do not control a background host.
        guard window?.isKeyWindow == true, let inputController else { return }
        let scale: CGFloat = event.hasPreciseScrollingDeltas ? 12 : 120
        let vertical = Int16(clamping: Int((event.scrollingDeltaY * scale).rounded()))
        let horizontal = Int16(clamping: Int((-event.scrollingDeltaX * scale).rounded()))
        let point = convert(event.locationInWindow, from: nil)
        guard vertical != 0 || horizontal != 0,
              let mapped = inputController.handlePointerMoved(to: point, clampToVideoBounds: false) else { return }
        inputController.handleScroll(vertical: vertical, horizontal: horizontal)
        onMappedTouch?(mapped)
    }
}

public struct AppleVideoDisplayView: NSViewRepresentable {
    public let presenter: AVSampleBufferDisplayLayerPresenter
    public let inputController: AppleInputController?
    public let onMappedTouch: ((MappedVideoPoint) -> Void)?

    public init(
        presenter: AVSampleBufferDisplayLayerPresenter,
        inputController: AppleInputController? = nil,
        onMappedTouch: ((MappedVideoPoint) -> Void)? = nil
    ) {
        self.presenter = presenter
        self.inputController = inputController
        self.onMappedTouch = onMappedTouch
    }

    public func makeNSView(context: Context) -> DisplayLayerHostNSView {
        DisplayLayerHostNSView(
            displayLayer: presenter.displayLayer,
            inputController: inputController,
            onMappedTouch: onMappedTouch
        )
    }

    public func updateNSView(_ nsView: DisplayLayerHostNSView, context: Context) {
        nsView.needsLayout = true
    }
}
#endif

/// Observable state wrapper for the PR 1 + PR 2 test harness on iPhone, iPad, and macOS.
@MainActor
public final class AppleStreamPlayerTestModel: ObservableObject {
    @Published public var address = ""
    @Published public var appVersion = AppleStreamLaunchParameters.defaultSunshineAppVersion
    @Published public var rtspSessionURL = ""
    @Published public var rikeyHex = ""
    @Published public var rikeyIdText = "1"
    @Published public var portOffsetText = "0"
    @Published public var widthText = "1920"
    @Published public var heightText = "1080"
    @Published public var fpsText = "60"
    @Published public var bitrateText = "20000"
    @Published public var codec: AppleVideoCodec = .h264
    @Published public var isAudioMuted = false

    @Published public private(set) var statusText = "空闲"
    @Published public private(set) var attemptId: UInt64 = 0
    @Published public private(set) var connectionElapsedMs: Double?
    @Published public private(set) var firstDecodeElapsedMs: Double?
    @Published public private(set) var firstEnqueueElapsedMs: Double?
    @Published public private(set) var firstPresentElapsedMs: Double?
    @Published public private(set) var hardwareAccelerated: Bool?
    @Published public private(set) var videoDimensionsText = "-"
    @Published public private(set) var lastInputSummary = "-"
    @Published public private(set) var lastErrorText: String?
    @Published public private(set) var isRunning = false

    public let presenter: AVSampleBufferDisplayLayerPresenter
    private let player: AppleStreamPlayer
    private var nextAttemptId: UInt64 = 1

    public convenience init() {
        let presenter = AVSampleBufferDisplayLayerPresenter()
        self.init(player: AppleStreamPlayer(presenter: presenter), presenter: presenter)
    }

    internal init(player: AppleStreamPlayer, presenter: AVSampleBufferDisplayLayerPresenter) {
        self.presenter = presenter
        self.player = player
        self.player.setEventHandler { [weak self] event in
            Task { @MainActor [weak self] in
                self?.handle(event)
            }
        }
    }

    public var inputController: AppleInputController {
        player.inputController
    }

    public var audioDiagnostics: AudioDiagnosticsSnapshot {
        player.audioDiagnostics
    }

    public func toggleMute() {
        isAudioMuted.toggle()
        player.setAudioMuted(isAudioMuted)
    }

    public func handleFocusLost() {
        player.handleFocusLost()
    }

    public func handleDidEnterBackground() {
        player.handleDidEnterBackground()
    }

    public func handleWillEnterForeground() {
        player.handleWillEnterForeground()
    }

    public func recordMappedInput(_ mapped: MappedVideoPoint) {
        lastInputSummary = String(
            format: "norm=(%.3f,%.3f) ref=(%d,%d/%dx%d) in=%@",
            mapped.normalizedX,
            mapped.normalizedY,
            mapped.referenceX,
            mapped.referenceY,
            mapped.referenceWidth,
            mapped.referenceHeight,
            mapped.isInsideVideoRect ? "Y" : "N"
        )
    }

    public func connect() {
        lastErrorText = nil
        connectionElapsedMs = nil
        firstDecodeElapsedMs = nil
        firstEnqueueElapsedMs = nil
        firstPresentElapsedMs = nil
        hardwareAccelerated = nil
        videoDimensionsText = "-"

        guard let aesKey = AppleStreamLaunchParameters.decodeHex16(rikeyHex) else {
            lastErrorText = "rikey 必须是 32 位十六进制字符串（16 字节 AES 密钥）。"
            return
        }
        guard let rikeyId = UInt32(rikeyIdText.trimmingCharacters(in: .whitespaces)) else {
            lastErrorText = "rikeyid 必须是无符号 32 位整数。"
            return
        }

        let currentAttempt = nextAttemptId
        nextAttemptId &+= 1
        attemptId = currentAttempt

        let resolvedAppVersion = appVersion.trimmingCharacters(in: .whitespacesAndNewlines)
        let params = AppleStreamLaunchParameters(
            attemptId: currentAttempt,
            address: address.trimmingCharacters(in: .whitespacesAndNewlines),
            appVersion: resolvedAppVersion.isEmpty
                ? AppleStreamLaunchParameters.defaultSunshineAppVersion
                : resolvedAppVersion,
            rtspSessionURL: rtspSessionURL.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                ? nil
                : rtspSessionURL.trimmingCharacters(in: .whitespacesAndNewlines),
            portOffset: Int32(portOffsetText) ?? 0,
            width: Int32(widthText) ?? 1920,
            height: Int32(heightText) ?? 1080,
            fps: Int32(fpsText) ?? 60,
            bitrateKbps: Int32(bitrateText) ?? 20_000,
            codec: codec,
            remoteInputAesKey: aesKey,
            remoteInputAesIv: AppleStreamLaunchParameters.makeAesIv(rikeyId: rikeyId)
        )

        do {
            player.setAudioMuted(isAudioMuted)
            try player.start(with: params)
            isRunning = true
            statusText = "正在建立串流（尝试 #\(currentAttempt)）..."
        } catch {
            lastErrorText = "\(error)"
            statusText = "启动参数无效或已有活动会话"
        }
    }

    public func disconnect() {
        statusText = "正在断开..."
        player.stop()
    }

    internal func handle(_ event: PlayerEvent) {
        guard event.attemptId == attemptId else { return }

        switch event {
        case let .stageStarting(_, _, stageName, _, _):
            statusText = "建流阶段：\(stageName)"
        case let .connectionStarted(_, elapsedMs, _):
            connectionElapsedMs = elapsedMs
            statusText = "已建流，等待首帧..."
        case let .firstFrameDecoded(_, width, height, hw, elapsedMs, _):
            firstDecodeElapsedMs = elapsedMs
            hardwareAccelerated = hw
            videoDimensionsText = "\(width)x\(height)"
            statusText = "首帧已解码，等待入队与上屏..."
        case let .firstFrameEnqueued(_, width, height, elapsedMs, _):
            firstEnqueueElapsedMs = elapsedMs
            videoDimensionsText = "\(width)x\(height)"
            if firstPresentElapsedMs == nil {
                statusText = "首帧已入队，等待上屏呈现..."
            }
        case let .firstFramePresented(_, width, height, elapsedMs, _):
            firstPresentElapsedMs = elapsedMs
            videoDimensionsText = "\(width)x\(height)"
            statusText = "播放中"
        case let .videoSizeChanged(_, width, height, _):
            videoDimensionsText = "\(width)x\(height)"
        case .backgroundSuspended:
            statusText = "后台已挂起"
        case let .foregroundResumed(_, requestedIDR, _):
            statusText = requestedIDR ? "前台恢复，等待关键帧..." : "前台已恢复"
        case let .foregroundFirstFramePresented(_, width, height, _):
            videoDimensionsText = "\(width)x\(height)"
            statusText = "播放中"
        case let .failed(_, failure, _):
            let kindLabel: String
            switch failure.category {
            case .noVideoTraffic:
                kindLabel = "[无视频包]"
            case .noCompleteVideoFrame:
                kindLabel = "[无完整关键帧]"
            case .firstFrameDecodeFailed, .localDecodeFailed:
                kindLabel = "[本地解码失败]"
            case .connectionFailed:
                kindLabel = "[建流失败]"
            case .streamInterrupted:
                kindLabel = "[播放中断]"
            case .remoteGracefulTermination:
                kindLabel = "[远端结束]"
            }
            lastErrorText = "\(kindLabel) \(failure.message)"
        case let .stopped(_, reason, _, _):
            isRunning = false
            switch reason {
            case .userClosed:
                statusText = "已主动断开"
            case .cancelledDuringStartup:
                statusText = "启动中已取消"
            case .remoteClosed:
                statusText = "远端已关闭"
            case .failed:
                statusText = "已停止（失败）"
            }
        case .diagnosticLog:
            break
        }
    }
}

/// Minimal SwiftUI test view ready to drop into an iPhone, iPad, or macOS app target
/// for PR 1 + PR 2 verification (video first-frame, Opus stereo audio, and touch/mouse mapping).
public struct AppleStreamPlayerTestView: View {
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var model = AppleStreamPlayerTestModel()

    public init() {}

    public var body: some View {
        VStack(spacing: 12) {
            ZStack(alignment: .topLeading) {
                AppleVideoDisplayView(
                    presenter: model.presenter,
                    inputController: model.inputController,
                    onMappedTouch: { mapped in
                        Task { @MainActor in
                            model.recordMappedInput(mapped)
                        }
                    }
                )
                .frame(minHeight: 240)
                .clipShape(RoundedRectangle(cornerRadius: 8))

                VStack(alignment: .leading, spacing: 4) {
                    Text(model.statusText)
                        .font(.caption.bold())
                    Text(metricsSummary)
                        .font(.caption2.monospaced())
                    TimelineView(.periodic(from: .now, by: 1)) { _ in
                        Text("audio: \(audioSummary)")
                            .font(.caption2.monospaced())
                    }
                    Text("input: \(model.lastInputSummary)")
                        .font(.caption2.monospaced())
                    if let err = model.lastErrorText {
                        Text(err)
                            .font(.caption2)
                            .foregroundStyle(.red)
                    }
                }
                .padding(8)
                .background(.black.opacity(0.65))
                .foregroundStyle(.white)
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .padding(8)
                .allowsHitTesting(false)
            }

            if !model.isRunning {
                Form {
                    TextField("主机地址 (IPv4/Host)", text: $model.address)
                    TextField("appversion (默认 7.1.431.-1)", text: $model.appVersion)
                    TextField("RTSP Session URL (可选)", text: $model.rtspSessionURL)
                    TextField("rikey (32 位 Hex)", text: $model.rikeyHex)
                    HStack {
                        TextField("rikeyid", text: $model.rikeyIdText)
                        TextField("端口偏移", text: $model.portOffsetText)
                    }
                    HStack {
                        TextField("宽", text: $model.widthText)
                        TextField("高", text: $model.heightText)
                        TextField("FPS", text: $model.fpsText)
                        TextField("码率 kbps", text: $model.bitrateText)
                    }
                    Picker("编码", selection: $model.codec) {
                        Text("H.264").tag(AppleVideoCodec.h264)
                        Text("HEVC").tag(AppleVideoCodec.hevc)
                    }
                    .pickerStyle(.segmented)
                }
            }

            HStack(spacing: 12) {
                if model.isRunning {
                    Button(model.isAudioMuted ? "取消静音" : "静音") {
                        model.toggleMute()
                    }
                    .buttonStyle(.bordered)

                    Button("断开", role: .destructive) {
                        model.disconnect()
                    }
                    .buttonStyle(.borderedProminent)
                } else {
                    Button("连接并验证音视频与触控") {
                        model.connect()
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .padding()
        .modifier(ScenePhaseChangeObserver(scenePhase: scenePhase) { newPhase in
            switch newPhase {
            case .background:
                model.handleDidEnterBackground()
            case .inactive:
                model.handleFocusLost()
            case .active:
                model.handleWillEnterForeground()
            @unknown default:
                model.handleFocusLost()
            }
        })
    }

    private var metricsSummary: String {
        let conn = model.connectionElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let dec = model.firstDecodeElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let enq = model.firstEnqueueElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let pres = model.firstPresentElapsedMs.map { String(format: "%.1fms", $0) } ?? "-"
        let hw: String
        switch model.hardwareAccelerated {
        case .some(true): hw = "HW"
        case .some(false): hw = "SW"
        case .none: hw = "unknown"
        }
        return "attempt=#\(model.attemptId) size=\(model.videoDimensionsText) dec=\(hw) | conn=\(conn) decode=\(dec) enqueue=\(enq) present=\(pres)"
    }

    private var audioSummary: String {
        let diag = model.audioDiagnostics
        guard diag.sampleRate > 0 else { return "—" }
        let muteTag = diag.isMuted ? "muted" : "vol=\(Int((diag.volume * 100).rounded()))%"
        return "\(diag.sampleRate)Hz/\(diag.channelCount)ch pkt=\(diag.decodedPackets) pcm=\(diag.renderedFrames) underrun=\(diag.underrunInterruptions) int=\(diag.systemInterruptions) route=\(diag.routeChanges) \(muteTag)"
    }
}

private struct ScenePhaseChangeObserver: ViewModifier {
    let scenePhase: ScenePhase
    let action: (ScenePhase) -> Void

    func body(content: Content) -> some View {
        if #available(iOS 17.0, macOS 14.0, *) {
            content.onChange(of: scenePhase) { _, newValue in
                action(newValue)
            }
        } else {
            content.onChange(of: scenePhase, perform: action)
        }
    }
}
