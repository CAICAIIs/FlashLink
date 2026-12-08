// SPDX-License-Identifier: GPL-3.0-only
import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow, NSWindowDelegate {
  private var windowChannel: FlutterMethodChannel?
  private var quitting = false

  override func awakeFromNib() {
    // Launch the embedded Rust host backend and export FLASHLINK_UI_PORT/TOKEN
    // before the Flutter engine boots Dart's main().
    HostBackend.shared.ensureStarted()

    let flutterViewController = FlutterViewController()
    let defaultFrame = NSRect(x: 0, y: 0, width: 1040, height: 700)
    self.contentViewController = flutterViewController
    self.setFrame(defaultFrame, display: true)
    self.minSize = NSSize(width: 840, height: 580)
    self.title = "FlashLink"
    self.center()
    self.delegate = self

    RegisterGeneratedPlugins(registry: flutterViewController)

    let channel = FlutterMethodChannel(
      name: "flashlink/window",
      binaryMessenger: flutterViewController.engine.binaryMessenger
    )
    channel.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(nil)
        return
      }
      switch call.method {
      case "show":
        self.showWindow()
        result(nil)
      case "hide":
        self.hideWindow()
        result(nil)
      case "quit":
        self.allowCloseAndQuit()
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    self.windowChannel = channel

    super.awakeFromNib()
  }

  func showWindow() {
    self.makeKeyAndOrderFront(nil)
    NSApp.activate(ignoringOtherApps: true)
    windowChannel?.invokeMethod("visibilityChanged", arguments: true)
  }

  func hideWindow() {
    self.orderOut(nil)
    windowChannel?.invokeMethod("visibilityChanged", arguments: false)
  }

  func allowCloseAndQuit() {
    quitting = true
    NSApp.terminate(nil)
  }

  func windowShouldClose(_ sender: NSWindow) -> Bool {
    if quitting {
      return true
    }
    hideWindow()
    return false
  }
}
