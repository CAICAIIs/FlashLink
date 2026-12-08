// SPDX-License-Identifier: GPL-3.0-only
import Cocoa
import Darwin
import FlutterMacOS
import Security

/// Owns the embedded `flashlink-host` backend process and exposes its loopback NDJSON bridge
/// via `FLASHLINK_UI_PORT` and `FLASHLINK_UI_TOKEN` before Flutter initializes.
final class HostBackend {
  static let shared = HostBackend()

  private var process: Process?
  private var started = false

  private init() {}

  func ensureStarted() {
    if started { return }
    started = true

    // Respect externally provided bridge settings when running in dev/preview mode.
    if let existingPort = ProcessInfo.processInfo.environment["FLASHLINK_UI_PORT"],
       let existingToken = ProcessInfo.processInfo.environment["FLASHLINK_UI_TOKEN"],
       !existingPort.isEmpty, !existingToken.isEmpty {
      return
    }

    guard let hostBin = resolveHostBinary() else {
      return
    }
    guard let port = pickLoopbackPort(), let token = randomHexToken(byteCount: 32) else {
      return
    }

    setenv("FLASHLINK_UI_PORT", String(port), 1)
    setenv("FLASHLINK_UI_TOKEN", token, 1)

    var args = ["--ui-bridge", "--no-dialog"]
    if let resources = Bundle.main.resourceURL {
      let sunshineApp = resources.appendingPathComponent("Sunshine.app")
      if FileManager.default.fileExists(atPath: sunshineApp.path) {
        args.append(contentsOf: ["--sunshine", sunshineApp.path])
      }
      let wanBridge = resources.appendingPathComponent("bin/wan_bridge")
      if FileManager.default.isExecutableFile(atPath: wanBridge.path) {
        args.append(contentsOf: ["--wan-bridge", wanBridge.path])
      }
    }

    let child = Process()
    child.executableURL = hostBin
    child.arguments = args
    var env = ProcessInfo.processInfo.environment
    env["FLASHLINK_UI_PORT"] = String(port)
    env["FLASHLINK_UI_TOKEN"] = token
    child.environment = env
    child.standardInput = FileHandle.nullDevice

    do {
      try child.run()
      process = child
      waitForLoopbackPort(port: port, timeoutSeconds: 3.0)
    } catch {
      NSLog("FlashLink: failed to launch host backend: \(error)")
    }
  }

  func stop() {
    guard let child = process else { return }
    process = nil
    if !child.isRunning { return }
    child.terminate()
    let deadline = Date().addingTimeInterval(3.0)
    while child.isRunning && Date() < deadline {
      Thread.sleep(forTimeInterval: 0.05)
    }
    if child.isRunning {
      kill(child.processIdentifier, SIGKILL)
      child.waitUntilExit()
    }
  }

  private func resolveHostBinary() -> URL? {
    if let override = ProcessInfo.processInfo.environment["FLASHLINK_HOST_BIN"],
       !override.isEmpty,
       FileManager.default.isExecutableFile(atPath: override) {
      return URL(fileURLWithPath: override)
    }
    if let bundled = Bundle.main.resourceURL?.appendingPathComponent("bin/flashlink-host"),
       FileManager.default.isExecutableFile(atPath: bundled.path) {
      return bundled
    }
    return nil
  }

  private func pickLoopbackPort() -> UInt16? {
    let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    defer { Darwin.close(fd) }

    var addr = sockaddr_in()
    addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
    addr.sin_family = sa_family_t(AF_INET)
    addr.sin_port = 0
    addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))

    let bindResult = withUnsafePointer(to: &addr) { ptr -> Int32 in
      ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
        Darwin.bind(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
      }
    }
    if bindResult != 0 { return nil }

    var assigned = sockaddr_in()
    var len = socklen_t(MemoryLayout<sockaddr_in>.size)
    let nameResult = withUnsafeMutablePointer(to: &assigned) { ptr -> Int32 in
      ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
        Darwin.getsockname(fd, sockPtr, &len)
      }
    }
    if nameResult != 0 { return nil }
    return UInt16(bigEndian: assigned.sin_port)
  }

  private func randomHexToken(byteCount: Int) -> String? {
    var bytes = [UInt8](repeating: 0, count: byteCount)
    let status = SecRandomCopyBytes(kSecRandomDefault, byteCount, &bytes)
    guard status == errSecSuccess else { return nil }
    return bytes.map { String(format: "%02x", $0) }.joined()
  }

  private func waitForLoopbackPort(port: UInt16, timeoutSeconds: TimeInterval) {
    let deadline = Date().addingTimeInterval(timeoutSeconds)
    while Date() < deadline {
      if let child = process, !child.isRunning { return }
      let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
      if fd >= 0 {
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        addr.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        let connected = withUnsafePointer(to: &addr) { ptr -> Int32 in
          ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sockPtr in
            Darwin.connect(fd, sockPtr, socklen_t(MemoryLayout<sockaddr_in>.size))
          }
        }
        Darwin.close(fd)
        if connected == 0 { return }
      }
      Thread.sleep(forTimeInterval: 0.025)
    }
  }
}

@main
class AppDelegate: FlutterAppDelegate {
  private var statusItem: NSStatusItem?

  override func applicationDidFinishLaunching(_ notification: Notification) {
    super.applicationDidFinishLaunching(notification)
    setupStatusItem()
  }

  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
    return false
  }

  override func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
    if !flag {
      showMainWindow()
    }
    return true
  }

  override func applicationWillTerminate(_ notification: Notification) {
    HostBackend.shared.stop()
    super.applicationWillTerminate(notification)
  }

  override func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
    return true
  }

  private func setupStatusItem() {
    let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    if let button = item.button {
      if #available(macOS 11.0, *),
         let image = NSImage(systemSymbolName: "bolt.fill", accessibilityDescription: "FlashLink") {
        image.isTemplate = true
        button.image = image
      } else {
        button.title = "FL"
      }
    }
    let menu = NSMenu()
    menu.addItem(withTitle: "显示 FlashLink", action: #selector(handleShowMenu), keyEquivalent: "")
    menu.addItem(NSMenuItem.separator())
    menu.addItem(withTitle: "退出 FlashLink", action: #selector(handleQuitMenu), keyEquivalent: "q")
    item.menu = menu
    statusItem = item
  }

  @objc private func handleShowMenu() {
    showMainWindow()
  }

  @objc private func handleQuitMenu() {
    if let window = mainFlutterWindow as? MainFlutterWindow {
      window.allowCloseAndQuit()
    } else {
      NSApp.terminate(nil)
    }
  }

  private func showMainWindow() {
    if let window = mainFlutterWindow as? MainFlutterWindow {
      window.showWindow()
    } else {
      mainFlutterWindow?.makeKeyAndOrderFront(nil)
      NSApp.activate(ignoringOtherApps: true)
    }
  }
}
