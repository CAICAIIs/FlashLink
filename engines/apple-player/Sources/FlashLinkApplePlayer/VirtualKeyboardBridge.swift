// SPDX-License-Identifier: GPL-3.0-only

import Foundation

/// Windows Virtual-Key codes forwarded over Moonlight (`0x8000 | vk`) for on-screen special keys
/// and keyboard accessory shortcuts on iPhone and iPad.
public enum RemoteVirtualKey: UInt16, Sendable, CaseIterable, Hashable {
    case backspace = 0x08
    case tab = 0x09
    case returnKey = 0x0D
    case escape = 0x1B
    case space = 0x20
    case pageUp = 0x21
    case pageDown = 0x22
    case end = 0x23
    case home = 0x24
    case leftArrow = 0x25
    case upArrow = 0x26
    case rightArrow = 0x27
    case downArrow = 0x28
    case insert = 0x2D
    case delete = 0x2E
    case leftWin = 0x5B
    case f1 = 0x70
    case f2 = 0x71
    case f3 = 0x72
    case f4 = 0x73
    case f5 = 0x74
    case f6 = 0x75
    case f7 = 0x76
    case f8 = 0x77
    case f9 = 0x78
    case f10 = 0x79
    case f11 = 0x7A
    case f12 = 0x7B
    case leftShift = 0xA0
    case leftControl = 0xA2
    case leftAlt = 0xA4

    /// Moonlight protocol key code (`0x8000 | Windows VK`).
    public var moonlightKeyCode: Int16 {
        Int16(bitPattern: 0x8000 | rawValue)
    }

    public static func moonlightKeyCode(windowsVirtualKey vk: UInt16) -> Int16 {
        Int16(bitPattern: 0x8000 | vk)
    }

    /// Maps a single ASCII character to a Windows VK code so latched shortcuts like Ctrl+C / Alt+F
    /// can be typed from the iOS software keyboard without going through UTF-8 text injection.
    public static func asciiShortcutKey(for character: Character) -> (vk: UInt16, needsShift: Bool)? {
        guard let scalar = character.unicodeScalars.first, character.unicodeScalars.count == 1 else {
            return nil
        }
        let v = scalar.value
        if v >= 0x61 && v <= 0x7A { // a-z
            return (UInt16(v - 0x20), false)
        }
        if v >= 0x41 && v <= 0x5A { // A-Z
            return (UInt16(v), true)
        }
        if v >= 0x30 && v <= 0x39 { // 0-9
            return (UInt16(v), false)
        }
        switch scalar {
        case " ": return (0x20, false)
        case "-": return (0xBD, false)
        case "_": return (0xBD, true)
        case "=": return (0xBB, false)
        case "+": return (0xBB, true)
        case "[": return (0xDB, false)
        case "{": return (0xDB, true)
        case "]": return (0xDD, false)
        case "}": return (0xDD, true)
        case "\\": return (0xDC, false)
        case "|": return (0xDC, true)
        case ";": return (0xBA, false)
        case ":": return (0xBA, true)
        case "'": return (0xDE, false)
        case "\"": return (0xDE, true)
        case ",": return (0xBC, false)
        case "<": return (0xBC, true)
        case ".": return (0xBE, false)
        case ">": return (0xBE, true)
        case "/": return (0xBF, false)
        case "?": return (0xBF, true)
        case "`": return (0xC0, false)
        case "~": return (0xC0, true)
        case "!": return (0x31, true)
        case "@": return (0x32, true)
        case "#": return (0x33, true)
        case "$": return (0x34, true)
        case "%": return (0x35, true)
        case "^": return (0x36, true)
        case "&": return (0x37, true)
        case "*": return (0x38, true)
        case "(": return (0x39, true)
        case ")": return (0x30, true)
        default: return nil
        }
    }
}

/// Bridges on-screen IME text input and sticky modifier accessory keys to `AppleInputController`.
///
/// Design invariants:
/// - Ordinary text (English, CJK IME commits, emoji, pasted paragraphs) routes through UTF-8 text
///   events, while `\n`, `\r`, and `\t` translate into physical `VK_RETURN` / `VK_TAB` keystrokes.
/// - When a sticky modifier (`Ctrl`, `Alt`, `Meta`/`Win`, or `Shift`) is latched, the modifier key
///   is held immediately so pointer clicks (e.g. Ctrl+Click) and subsequent single ASCII letters
///   (e.g. Ctrl+C) trigger real Windows shortcuts, then auto-releases cleanly after the keystroke.
/// - Dismissing the keyboard, losing focus, or disabling input releases all latched modifiers.
public final class VirtualKeyboardBridge: @unchecked Sendable {
    public let inputController: AppleInputController

    private let lock = NSLock()
    private var latched: RemoteKeyModifiers = []
    private var modifierChangeHandler: (@Sendable (RemoteKeyModifiers) -> Void)?

    public init(inputController: AppleInputController) {
        self.inputController = inputController
    }

    public func setModifierChangeHandler(_ handler: (@Sendable (RemoteKeyModifiers) -> Void)?) {
        lock.lock()
        modifierChangeHandler = handler
        lock.unlock()
    }

    public var latchedModifiers: RemoteKeyModifiers {
        lock.lock()
        defer { lock.unlock() }
        return latched
    }

    /// Toggles a single sticky modifier (`.ctrl`, `.alt`, `.shift`, `.meta`) on or off.
    @discardableResult
    public func toggleModifier(_ modifier: RemoteKeyModifiers) -> RemoteKeyModifiers {
        guard let vk = Self.virtualKey(forSingleModifier: modifier) else {
            return latchedModifiers
        }

        lock.lock()
        let wasLatched = latched.contains(modifier)
        if wasLatched {
            latched.remove(modifier)
            let updated = latched
            let handler = modifierChangeHandler
            lock.unlock()
            inputController.handleKey(keyCode: vk.moonlightKeyCode, pressed: false, modifiers: updated)
            handler?(updated)
            return updated
        }

        guard inputController.isInputEnabled else {
            let current = latched
            lock.unlock()
            return current
        }

        latched.insert(modifier)
        let updated = latched
        let handler = modifierChangeHandler
        lock.unlock()

        inputController.handleKey(keyCode: vk.moonlightKeyCode, pressed: true, modifiers: updated)
        if !inputController.isKeyPressed(vk.moonlightKeyCode) {
            lock.lock()
            latched.remove(modifier)
            let reverted = latched
            let revertHandler = modifierChangeHandler
            lock.unlock()
            revertHandler?(reverted)
            return reverted
        }
        handler?(updated)
        return updated
    }

    /// Sends a physical key down/up for a special virtual key, incorporating any latched modifiers
    /// and releasing them afterwards.
    public func pressSpecialKey(_ key: RemoteVirtualKey) {
        if let mod = Self.singleModifier(forVirtualKey: key) {
            _ = toggleModifier(mod)
            return
        }

        guard inputController.isInputEnabled else {
            releaseLatchedModifiers()
            return
        }

        let mods = latchedModifiers
        inputController.handleKey(keyCode: key.moonlightKeyCode, pressed: true, modifiers: mods)
        inputController.handleKey(keyCode: key.moonlightKeyCode, pressed: false, modifiers: mods)
        if !mods.isEmpty {
            releaseLatchedModifiers()
        }
    }

    /// Sends a Backspace keystroke (with any latched modifiers, e.g. Ctrl+Backspace).
    public func deleteBackward() {
        pressSpecialKey(.backspace)
    }

    /// Processes committed text from `UITextInput` / `UIKeyInput`.
    public func insertText(_ text: String) {
        guard !text.isEmpty else { return }
        guard inputController.isInputEnabled else {
            releaseLatchedModifiers()
            return
        }

        if text == "\n" || text == "\r" || text == "\r\n" {
            pressSpecialKey(.returnKey)
            return
        }
        if text == "\t" {
            pressSpecialKey(.tab)
            return
        }

        let mods = latchedModifiers
        if !mods.isEmpty, text.count == 1, let ch = text.first,
           let shortcut = RemoteVirtualKey.asciiShortcutKey(for: ch) {
            let needsExtraShift = shortcut.needsShift && !mods.contains(.shift)
            let effectiveMods = needsExtraShift ? mods.union(.shift) : mods
            if needsExtraShift {
                inputController.handleKey(
                    keyCode: RemoteVirtualKey.leftShift.moonlightKeyCode,
                    pressed: true,
                    modifiers: effectiveMods
                )
            }
            let code = RemoteVirtualKey.moonlightKeyCode(windowsVirtualKey: shortcut.vk)
            inputController.handleKey(keyCode: code, pressed: true, modifiers: effectiveMods)
            inputController.handleKey(keyCode: code, pressed: false, modifiers: effectiveMods)
            if needsExtraShift {
                inputController.handleKey(
                    keyCode: RemoteVirtualKey.leftShift.moonlightKeyCode,
                    pressed: false,
                    modifiers: mods
                )
            }
            releaseLatchedModifiers()
            return
        }

        if !mods.isEmpty {
            releaseLatchedModifiers()
        }

        sendTextWithControlKeys(text)
    }

    /// Releases every currently latched sticky modifier in deterministic order.
    public func releaseLatchedModifiers() {
        lock.lock()
        let previous = latched
        guard !previous.isEmpty else {
            lock.unlock()
            return
        }
        latched = []
        let handler = modifierChangeHandler
        lock.unlock()

        let ordered: [(RemoteKeyModifiers, RemoteVirtualKey)] = [
            (.shift, .leftShift),
            (.ctrl, .leftControl),
            (.alt, .leftAlt),
            (.meta, .leftWin),
        ]
        for (mod, vk) in ordered where previous.contains(mod) {
            inputController.handleKey(keyCode: vk.moonlightKeyCode, pressed: false, modifiers: [])
        }
        handler?([])
    }

    private func sendTextWithControlKeys(_ text: String) {
        var chunk = ""
        var index = text.startIndex
        while index < text.endIndex {
            let ch = text[index]
            if ch == "\r" {
                flushChunk(&chunk)
                let next = text.index(after: index)
                if next < text.endIndex && text[next] == "\n" {
                    index = next
                }
                sendControlKey(.returnKey)
            } else if ch == "\n" {
                flushChunk(&chunk)
                sendControlKey(.returnKey)
            } else if ch == "\t" {
                flushChunk(&chunk)
                sendControlKey(.tab)
            } else {
                chunk.append(ch)
            }
            index = text.index(after: index)
        }
        flushChunk(&chunk)
    }

    private func flushChunk(_ chunk: inout String) {
        guard !chunk.isEmpty else { return }
        inputController.sendText(chunk)
        chunk.removeAll(keepingCapacity: true)
    }

    private func sendControlKey(_ key: RemoteVirtualKey) {
        inputController.handleKey(keyCode: key.moonlightKeyCode, pressed: true, modifiers: [])
        inputController.handleKey(keyCode: key.moonlightKeyCode, pressed: false, modifiers: [])
    }

    private static func virtualKey(forSingleModifier modifier: RemoteKeyModifiers) -> RemoteVirtualKey? {
        switch modifier {
        case .shift: return .leftShift
        case .ctrl: return .leftControl
        case .alt: return .leftAlt
        case .meta: return .leftWin
        default: return nil
        }
    }

    private static func singleModifier(forVirtualKey key: RemoteVirtualKey) -> RemoteKeyModifiers? {
        switch key {
        case .leftShift: return .shift
        case .leftControl: return .ctrl
        case .leftAlt: return .alt
        case .leftWin: return .meta
        default: return nil
        }
    }
}
