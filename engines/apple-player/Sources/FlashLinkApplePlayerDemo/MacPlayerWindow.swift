// SPDX-License-Identifier: GPL-3.0-only

#if canImport(AppKit)
import AppKit
import FlashLinkApplePlayer

/// One demo window owns one attempt. All exits drain the shared player before leaving AppKit.
@MainActor
final class MacPlayerWindow: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let player: AppleStreamPlayer
    private let presenter: AVSampleBufferDisplayLayerPresenter
    private let selfTest: Bool
    private let window: NSWindow
    private var result: Int32 = 1
    private var stopping = false
    private var awaitingTerminationReply = false
    private let testSizes = [CGSize(width: 800, height: 360), CGSize(width: 640, height: 480)]
    private var resizeIndex = 0
    private var beforeResize: PlayerTimelineSnapshot?
    private var selfTestCompleted = false

    init(player: AppleStreamPlayer, presenter: AVSampleBufferDisplayLayerPresenter, selfTest: Bool) {
        self.player = player
        self.presenter = presenter
        self.selfTest = selfTest
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 360),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered, defer: false
        )
        super.init()
        app.delegate = self
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.acceptsMouseMovedEvents = true
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.contentMinSize = NSSize(width: 320, height: 180)
        let view = DisplayLayerHostNSView(displayLayer: presenter.displayLayer, inputController: player.inputController)
        window.contentView = view
        window.makeFirstResponder(view)
        installMenu()
    }

    func run(params: AppleStreamLaunchParameters, timeout: TimeInterval) -> Int32 {
        do {
            try params.validate()
        } catch {
            fputs("Invalid stream parameters: \(error)\n", stderr)
            return 2
        }
        window.title = selfTest ? "FlashLink · Mac 自检" : "FlashLink · \(params.address)"
        window.subtitle = "正在连接…"
        let scale = min(1, 960 / CGFloat(params.width), 540 / CGFloat(params.height))
        window.setContentSize(NSSize(width: CGFloat(params.width) * scale, height: CGFloat(params.height) * scale))
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)

        player.setEventHandler { [weak self, attempt = params.attemptId] event in
            guard event.attemptId == attempt else { return }
            logSessionEvent(event)
            // AppKit may be running its modal loop while awaiting a termination reply.
            // A main-queue block can be starved by the nested loop.
            let modes = [RunLoop.Mode.default.rawValue, RunLoop.Mode.modalPanel.rawValue] as CFArray
            CFRunLoopPerformBlock(CFRunLoopGetMain(), modes) {
                MainActor.assumeIsolated { self?.handle(event) }
            }
            CFRunLoopWakeUp(CFRunLoopGetMain())
        }
        do {
            try player.start(with: params)
        } catch {
            fputs("Failed to start player: \(error)\n", stderr)
            return 1
        }

        DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
            guard let self, !self.stopping else { return }
            print("[mac] timeout after \(timeout)s")
            self.requestStop()
        }
        updateDiagnostics()
        NSApp.run()
        return result
    }

    private func handle(_ event: PlayerEvent) {
        switch event {
        case .connectionStarted:
            window.subtitle = "已连接，等待首帧…"
        case .firstFramePresented, .foregroundFirstFramePresented:
            reportViewport()
        case let .stopped(_, reason, timeline, _):
            stopping = true
            let audio = player.audioDiagnostics
            let clean = player.resourceDiagnostics.isCleanlyReleased
            print("[mac] decodedPackets=\(audio.decodedPackets) renderedFrames=\(audio.renderedFrames) decodeErrors=\(audio.decodeErrors) clean=\(clean)")
            let presented = timeline.firstFramePresentedAtNs != nil
            if case .failed = reason {
                result = 1
            } else if selfTest {
                let passed = selfTestCompleted && clean && presented && audio.isMuted
                    && audio.decodedPackets > 0 && audio.renderedFrames > 0 && audio.decodeErrors == 0
                result = passed ? 0 : 1
                print("[mac-self-test] \(passed ? "PASS" : "FAIL") presented=\(presented) resize=\(selfTestCompleted) muted=\(audio.isMuted)")
            } else {
                if audio.renderedFrames == 0 {
                    fputs("[mac] No PCM frames reached the audio output. Desktop audio unverified.\n", stderr)
                }
                result = clean && presented ? 0 : 1
            }
            if awaitingTerminationReply {
                NSApp.reply(toApplicationShouldTerminate: true)
                return
            }
            // stop(_:) alone may leave run() waiting for the next event after an async callback.
            window.orderOut(nil)
            NSApp.stop(nil)
            if let wake = NSEvent.otherEvent(with: .applicationDefined, location: .zero, modifierFlags: [],
                                            timestamp: 0, windowNumber: 0, context: nil, subtype: 0, data1: 0, data2: 0) {
                NSApp.postEvent(wake, atStart: true)
            }
        default:
            break
        }
    }

    private func updateDiagnostics() {
        guard !stopping else { return }
        if let timeline = player.currentTimeline, let ms = timeline.firstFramePresentElapsedMs {
            let audio = player.audioDiagnostics
            let sound = audio.isMuted ? "静音" : (audio.isRunning ? "\(audio.sampleRate) Hz · \(audio.channelCount) ch" : "等待音频")
            window.subtitle = "首帧 \(Int(ms)) ms · 丢帧 \(timeline.droppedFrames) · \(sound) · PCM \(audio.renderedFrames)"
            if selfTest && audio.renderedFrames > 0 {
                advanceWindowTest(timeline)
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + (selfTest ? 0.1 : 1)) { [weak self] in
            self?.updateDiagnostics()
        }
    }

    private func reportViewport() {
        let mapper = player.inputController.coordinateMapper
        print("[mac] content=\(mapper.currentLayout.containerSize) videoRect=\(mapper.videoDisplayRect) points scale=\(window.backingScaleFactor)")
    }

    // Wait for more frames after each resize, with a full AppKit run loop between sizes.
    private func advanceWindowTest(_ timeline: PlayerTimelineSnapshot) {
        if let previous = beforeResize {
            guard timeline.enqueuedFrames > previous.enqueuedFrames,
                  timeline.presentedFrames > previous.presentedFrames else { return }
        }
        guard resizeIndex < testSizes.count else {
            selfTestCompleted = true
            window.performClose(nil)
            return
        }
        let size = testSizes[resizeIndex]
        window.setContentSize(size)
        window.contentView?.layoutSubtreeIfNeeded()
        reportViewport()
        let mapper = player.inputController.coordinateMapper
        let center = CGPoint(x: size.width / 2, y: size.height / 2)
        let rect = CGRect(x: center.x - 320, y: center.y - 180, width: 640, height: 360)
        guard let view = window.contentView, view.bounds.size == size,
              presenter.displayLayer.frame == view.bounds, mapper.videoDisplayRect == rect,
              mapper.mapPoint(.zero, clampToVideoBounds: false) == nil,
              let mid = mapper.mapPoint(center), mid.normalizedX == 0.5, mid.normalizedY == 0.5,
              let top = mapper.mapPoint(CGPoint(x: rect.minX, y: rect.maxY)),
              top.referenceX == 0, top.referenceY == 0 else {
            fputs("[mac-self-test] Invalid display or input geometry after resize\n", stderr)
            requestStop()
            return
        }
        beforeResize = player.currentTimeline
        resizeIndex += 1
    }

    private func requestStop() {
        guard !stopping else { return }
        stopping = true
        player.stop()
    }

    func windowWillClose(_ notification: Notification) { requestStop() }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        // Do not veto a system logout while the player is draining.
        awaitingTerminationReply = true
        requestStop()
        return .terminateLater
    }

    func windowDidEndLiveResize(_ notification: Notification) { reportViewport() }
    func windowDidMiniaturize(_ notification: Notification) { player.handleDidEnterBackground() }
    func applicationDidHide(_ notification: Notification) { player.handleDidEnterBackground() }
    func windowDidDeminiaturize(_ notification: Notification) {
        if !NSApp.isHidden { player.handleWillEnterForeground() }
    }
    func applicationDidUnhide(_ notification: Notification) {
        if !window.isMiniaturized { player.handleWillEnterForeground() }
    }

    @objc private func toggleMute(_ item: NSMenuItem) {
        player.setAudioMuted(!player.isAudioMuted)
        item.state = player.isAudioMuted ? .on : .off
    }

    private func installMenu() {
        let bar = NSMenu()
        let menu = NSMenu()
        bar.addItem(NSMenuItem())
        bar.items[0].submenu = menu
        if !selfTest {
            let mute = menu.addItem(withTitle: "静音", action: #selector(toggleMute(_:)), keyEquivalent: "u")
            mute.target = self
        }
        menu.addItem(withTitle: "最小化", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        menu.addItem(withTitle: "隐藏", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        menu.addItem(withTitle: "关闭窗口", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        // Closing the sole window preserves the demo's exit status, including an incomplete test.
        menu.addItem(withTitle: "退出", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "q").target = window
        NSApp.mainMenu = bar
    }
}
#endif
