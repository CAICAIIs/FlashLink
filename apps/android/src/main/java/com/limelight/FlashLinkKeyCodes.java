// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.view.KeyEvent;

/**
 * Maps Android key events onto the Windows virtual-key codes the shortcut keys send.
 * Only keys the shortcut model can label are mapped, so recording never captures a key
 * that could not be sent back.
 */
final class FlashLinkKeyCodes {
    private FlashLinkKeyCodes() {}

    /** Virtual-key code of an Android key code, or {@code VK_NONE} when it cannot be sent. */
    static int vk(int keyCode) {
        if (keyCode >= KeyEvent.KEYCODE_0 && keyCode <= KeyEvent.KEYCODE_9) {
            return '0' + (keyCode - KeyEvent.KEYCODE_0);
        }
        if (keyCode >= KeyEvent.KEYCODE_A && keyCode <= KeyEvent.KEYCODE_Z) {
            return 'A' + (keyCode - KeyEvent.KEYCODE_A);
        }
        if (keyCode >= KeyEvent.KEYCODE_F1 && keyCode <= KeyEvent.KEYCODE_F12) {
            return FlashLinkVirtualKeyboardLayout.VK_F1 + (keyCode - KeyEvent.KEYCODE_F1);
        }
        if (keyCode >= KeyEvent.KEYCODE_NUMPAD_0 && keyCode <= KeyEvent.KEYCODE_NUMPAD_9) {
            return 0x60 + (keyCode - KeyEvent.KEYCODE_NUMPAD_0);
        }
        switch (keyCode) {
            case KeyEvent.KEYCODE_ALT_LEFT: return FlashLinkVirtualKeyboardLayout.VK_LMENU;
            case KeyEvent.KEYCODE_ALT_RIGHT: return FlashLinkVirtualKeyboardLayout.VK_RMENU;
            case KeyEvent.KEYCODE_CTRL_LEFT: return FlashLinkVirtualKeyboardLayout.VK_LCONTROL;
            case KeyEvent.KEYCODE_CTRL_RIGHT: return 0xA3; // VK_RCONTROL
            case KeyEvent.KEYCODE_SHIFT_LEFT: return FlashLinkVirtualKeyboardLayout.VK_LSHIFT;
            case KeyEvent.KEYCODE_SHIFT_RIGHT: return FlashLinkVirtualKeyboardLayout.VK_RSHIFT;
            case KeyEvent.KEYCODE_META_LEFT: return FlashLinkVirtualKeyboardLayout.VK_LWIN;
            case KeyEvent.KEYCODE_META_RIGHT: return 0x5C; // VK_RWIN
            case KeyEvent.KEYCODE_ESCAPE: return FlashLinkVirtualKeyboardLayout.VK_ESCAPE;
            case KeyEvent.KEYCODE_TAB: return FlashLinkVirtualKeyboardLayout.VK_TAB;
            case KeyEvent.KEYCODE_ENTER:
            case KeyEvent.KEYCODE_NUMPAD_ENTER: return FlashLinkVirtualKeyboardLayout.VK_RETURN;
            case KeyEvent.KEYCODE_SPACE: return FlashLinkVirtualKeyboardLayout.VK_SPACE;
            case KeyEvent.KEYCODE_DEL: return FlashLinkVirtualKeyboardLayout.VK_BACK;
            case KeyEvent.KEYCODE_FORWARD_DEL: return FlashLinkVirtualKeyboardLayout.VK_DELETE;
            case KeyEvent.KEYCODE_INSERT: return FlashLinkVirtualKeyboardLayout.VK_INSERT;
            case KeyEvent.KEYCODE_MOVE_HOME: return FlashLinkVirtualKeyboardLayout.VK_HOME;
            case KeyEvent.KEYCODE_MOVE_END: return FlashLinkVirtualKeyboardLayout.VK_END;
            case KeyEvent.KEYCODE_PAGE_UP: return FlashLinkVirtualKeyboardLayout.VK_PRIOR;
            case KeyEvent.KEYCODE_PAGE_DOWN: return FlashLinkVirtualKeyboardLayout.VK_NEXT;
            case KeyEvent.KEYCODE_DPAD_UP: return FlashLinkVirtualKeyboardLayout.VK_UP;
            case KeyEvent.KEYCODE_DPAD_DOWN: return FlashLinkVirtualKeyboardLayout.VK_DOWN;
            case KeyEvent.KEYCODE_DPAD_LEFT: return FlashLinkVirtualKeyboardLayout.VK_LEFT;
            case KeyEvent.KEYCODE_DPAD_RIGHT: return FlashLinkVirtualKeyboardLayout.VK_RIGHT;
            case KeyEvent.KEYCODE_CAPS_LOCK: return FlashLinkVirtualKeyboardLayout.VK_CAPITAL;
            case KeyEvent.KEYCODE_MENU: return FlashLinkVirtualKeyboardLayout.VK_APPS;
            case KeyEvent.KEYCODE_SYSRQ: return FlashLinkVirtualKeyboardLayout.VK_SNAPSHOT;
            case KeyEvent.KEYCODE_BREAK: return FlashLinkVirtualKeyboardLayout.VK_PAUSE;
            case KeyEvent.KEYCODE_NUM_LOCK: return 0x90;
            case KeyEvent.KEYCODE_SCROLL_LOCK: return 0x91;
            case KeyEvent.KEYCODE_GRAVE: return FlashLinkVirtualKeyboardLayout.VK_OEM_3;
            case KeyEvent.KEYCODE_MINUS: return FlashLinkVirtualKeyboardLayout.VK_OEM_MINUS;
            case KeyEvent.KEYCODE_EQUALS: return FlashLinkVirtualKeyboardLayout.VK_OEM_PLUS;
            case KeyEvent.KEYCODE_LEFT_BRACKET: return FlashLinkVirtualKeyboardLayout.VK_OEM_4;
            case KeyEvent.KEYCODE_RIGHT_BRACKET: return FlashLinkVirtualKeyboardLayout.VK_OEM_6;
            case KeyEvent.KEYCODE_BACKSLASH: return FlashLinkVirtualKeyboardLayout.VK_OEM_5;
            case KeyEvent.KEYCODE_SEMICOLON: return FlashLinkVirtualKeyboardLayout.VK_OEM_1;
            case KeyEvent.KEYCODE_APOSTROPHE: return FlashLinkVirtualKeyboardLayout.VK_OEM_7;
            case KeyEvent.KEYCODE_COMMA: return FlashLinkVirtualKeyboardLayout.VK_OEM_COMMA;
            case KeyEvent.KEYCODE_PERIOD: return FlashLinkVirtualKeyboardLayout.VK_OEM_PERIOD;
            case KeyEvent.KEYCODE_SLASH: return FlashLinkVirtualKeyboardLayout.VK_OEM_2;
            case KeyEvent.KEYCODE_NUMPAD_DIVIDE: return 0x6F;
            case KeyEvent.KEYCODE_NUMPAD_MULTIPLY: return 0x6A;
            case KeyEvent.KEYCODE_NUMPAD_SUBTRACT: return 0x6D;
            case KeyEvent.KEYCODE_NUMPAD_ADD: return 0x6B;
            case KeyEvent.KEYCODE_NUMPAD_DOT: return 0x6E;
            case KeyEvent.KEYCODE_CLEAR: return 0x0C;
            default: return FlashLinkVirtualKeyboardLayout.VK_NONE;
        }
    }

    /** Modifier bits held by the event itself. */
    static byte modifiers(KeyEvent event) {
        int mask = 0;
        if (event.isCtrlPressed()) mask |= FlashLinkVirtualKeyboardLayout.MOD_CTRL;
        if (event.isAltPressed()) mask |= FlashLinkVirtualKeyboardLayout.MOD_ALT;
        if (event.isShiftPressed()) mask |= FlashLinkVirtualKeyboardLayout.MOD_SHIFT;
        if (event.isMetaPressed()) mask |= FlashLinkVirtualKeyboardLayout.MOD_META;
        return (byte) mask;
    }
}
