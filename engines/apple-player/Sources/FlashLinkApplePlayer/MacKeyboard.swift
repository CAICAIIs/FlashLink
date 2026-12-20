// SPDX-License-Identifier: GPL-3.0-only

#if canImport(AppKit)
import AppKit
import Carbon.HIToolbox
import IOKit.hidsystem

/// Use physical US key positions even when the Mac has an IME or a different layout active.
/// Command stays local so AppKit and the system retain their menu and switching shortcuts.
enum MacKeyboard {
    private static let virtualKeys: [Int: UInt16] = [
        kVK_ANSI_A: 0x41, kVK_ANSI_B: 0x42, kVK_ANSI_C: 0x43, kVK_ANSI_D: 0x44,
        kVK_ANSI_E: 0x45, kVK_ANSI_F: 0x46, kVK_ANSI_G: 0x47, kVK_ANSI_H: 0x48,
        kVK_ANSI_I: 0x49, kVK_ANSI_J: 0x4A, kVK_ANSI_K: 0x4B, kVK_ANSI_L: 0x4C,
        kVK_ANSI_M: 0x4D, kVK_ANSI_N: 0x4E, kVK_ANSI_O: 0x4F, kVK_ANSI_P: 0x50,
        kVK_ANSI_Q: 0x51, kVK_ANSI_R: 0x52, kVK_ANSI_S: 0x53, kVK_ANSI_T: 0x54,
        kVK_ANSI_U: 0x55, kVK_ANSI_V: 0x56, kVK_ANSI_W: 0x57, kVK_ANSI_X: 0x58,
        kVK_ANSI_Y: 0x59, kVK_ANSI_Z: 0x5A,

        kVK_ANSI_0: 0x30, kVK_ANSI_1: 0x31, kVK_ANSI_2: 0x32, kVK_ANSI_3: 0x33,
        kVK_ANSI_4: 0x34, kVK_ANSI_5: 0x35, kVK_ANSI_6: 0x36, kVK_ANSI_7: 0x37,
        kVK_ANSI_8: 0x38, kVK_ANSI_9: 0x39,
        kVK_ANSI_Semicolon: 0xBA, kVK_ANSI_Equal: 0xBB, kVK_ANSI_Comma: 0xBC,
        kVK_ANSI_Minus: 0xBD, kVK_ANSI_Period: 0xBE, kVK_ANSI_Slash: 0xBF,
        kVK_ANSI_Grave: 0xC0, kVK_ANSI_LeftBracket: 0xDB, kVK_ANSI_Backslash: 0xDC,
        kVK_ANSI_RightBracket: 0xDD, kVK_ANSI_Quote: 0xDE, kVK_ISO_Section: 0xE2,

        kVK_Delete: 0x08, kVK_Tab: 0x09, kVK_Return: 0x0D, kVK_CapsLock: 0x14,
        kVK_Escape: 0x1B, kVK_Space: 0x20, kVK_PageUp: 0x21, kVK_PageDown: 0x22,
        kVK_End: 0x23, kVK_Home: 0x24, kVK_LeftArrow: 0x25, kVK_UpArrow: 0x26,
        kVK_RightArrow: 0x27, kVK_DownArrow: 0x28, kVK_Help: 0x2D, kVK_ForwardDelete: 0x2E,
        kVK_Shift: 0xA0, kVK_RightShift: 0xA1, kVK_Control: 0xA2, kVK_RightControl: 0xA3,
        kVK_Option: 0xA4, kVK_RightOption: 0xA5,

        kVK_F1: 0x70, kVK_F2: 0x71, kVK_F3: 0x72, kVK_F4: 0x73,
        kVK_F5: 0x74, kVK_F6: 0x75, kVK_F7: 0x76, kVK_F8: 0x77,
        kVK_F9: 0x78, kVK_F10: 0x79, kVK_F11: 0x7A, kVK_F12: 0x7B,
        kVK_F13: 0x7C, kVK_F14: 0x7D, kVK_F15: 0x7E, kVK_F16: 0x7F,
        kVK_F17: 0x80, kVK_F18: 0x81, kVK_F19: 0x82, kVK_F20: 0x83,

        kVK_ANSI_Keypad0: 0x60, kVK_ANSI_Keypad1: 0x61, kVK_ANSI_Keypad2: 0x62,
        kVK_ANSI_Keypad3: 0x63, kVK_ANSI_Keypad4: 0x64, kVK_ANSI_Keypad5: 0x65,
        kVK_ANSI_Keypad6: 0x66, kVK_ANSI_Keypad7: 0x67, kVK_ANSI_Keypad8: 0x68,
        kVK_ANSI_Keypad9: 0x69, kVK_ANSI_KeypadMultiply: 0x6A, kVK_ANSI_KeypadPlus: 0x6B,
        kVK_ANSI_KeypadMinus: 0x6D, kVK_ANSI_KeypadDecimal: 0x6E, kVK_ANSI_KeypadDivide: 0x6F,
        kVK_ANSI_KeypadEnter: 0x0D, kVK_ANSI_KeypadClear: 0x90,
    ]

    static func remoteKey(_ keyCode: UInt16) -> Int16? {
        // Match the Moonlight key prefix used by tools/win-player/remote_keyboard.hpp.
        virtualKeys[Int(keyCode)].map { Int16(bitPattern: 0x8000 | $0) }
    }

    static func modifiers(_ flags: NSEvent.ModifierFlags) -> RemoteKeyModifiers {
        var result: RemoteKeyModifiers = []
        if flags.contains(.shift) { result.insert(.shift) }
        if flags.contains(.control) { result.insert(.ctrl) }
        if flags.contains(.option) { result.insert(.alt) }
        return result
    }

    /// Both sides can be held simultaneously. Some event sources omit side-specific bits,
    /// so fall back to toggling the changed side while the aggregate flag remains set.
    static func modifierPressed(_ event: NSEvent, wasPressed: Bool) -> Bool? {
        let flags = event.modifierFlags
        func pressed(_ flag: NSEvent.ModifierFlags, _ side: Int32, _ opposite: Int32) -> Bool {
            if flags.rawValue & UInt(side | opposite) != 0 {
                return flags.rawValue & UInt(side) != 0
            }
            return flags.contains(flag) && !wasPressed
        }
        switch Int(event.keyCode) {
        case kVK_Shift: return pressed(.shift, NX_DEVICELSHIFTKEYMASK, NX_DEVICERSHIFTKEYMASK)
        case kVK_RightShift: return pressed(.shift, NX_DEVICERSHIFTKEYMASK, NX_DEVICELSHIFTKEYMASK)
        case kVK_Control: return pressed(.control, NX_DEVICELCTLKEYMASK, NX_DEVICERCTLKEYMASK)
        case kVK_RightControl: return pressed(.control, NX_DEVICERCTLKEYMASK, NX_DEVICELCTLKEYMASK)
        case kVK_Option: return pressed(.option, NX_DEVICELALTKEYMASK, NX_DEVICERALTKEYMASK)
        case kVK_RightOption: return pressed(.option, NX_DEVICERALTKEYMASK, NX_DEVICELALTKEYMASK)
        default: return nil
        }
    }
}
#endif
