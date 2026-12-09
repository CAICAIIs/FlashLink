// SPDX-License-Identifier: GPL-3.0-only
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#include <stdint.h>

extern "C" {

/// Returns:
///   0 -> current GUI session is unlocked and on the active console
///   1 -> screen is locked or session is not on the console
///  -1 -> session state unavailable (e.g. non-GUI context)
int32_t flashlink_mac_screen_locked(void) {
    @autoreleasepool {
        CFDictionaryRef raw = CGSessionCopyCurrentDictionary();
        if (!raw) {
            return -1;
        }
        NSDictionary *dict = CFBridgingRelease(raw);
        NSNumber *locked = dict[@"CGSSessionScreenIsLocked"];
        if (locked != nil && [locked boolValue]) {
            return 1;
        }
        NSNumber *on_console = dict[(__bridge NSString *)kCGSessionOnConsoleKey];
        if (on_console != nil && ![on_console boolValue]) {
            return 1;
        }
        return 0;
    }
}

}  // extern "C"
