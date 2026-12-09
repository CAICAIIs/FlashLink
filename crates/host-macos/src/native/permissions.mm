// SPDX-License-Identifier: GPL-3.0-only
#import <ApplicationServices/ApplicationServices.h>
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

extern "C" {

void flashlink_mac_os_version(int32_t *major, int32_t *minor, int32_t *patch) {
    @autoreleasepool {
        NSOperatingSystemVersion version = [[NSProcessInfo processInfo] operatingSystemVersion];
        if (major) *major = static_cast<int32_t>(version.majorVersion);
        if (minor) *minor = static_cast<int32_t>(version.minorVersion);
        if (patch) *patch = static_cast<int32_t>(version.patchVersion);
    }
}

int32_t flashlink_mac_screen_recording_granted(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

int32_t flashlink_mac_request_screen_recording(void) {
    return CGRequestScreenCaptureAccess() ? 1 : 0;
}

int32_t flashlink_mac_accessibility_granted(void) {
    return AXIsProcessTrusted() ? 1 : 0;
}

int32_t flashlink_mac_request_accessibility(void) {
    @autoreleasepool {
        NSDictionary *options = @{(__bridge id)kAXTrustedCheckOptionPrompt : @YES};
        return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options) ? 1 : 0;
    }
}

size_t flashlink_mac_computer_name(char *buffer, size_t capacity) {
    if (!buffer || capacity == 0) {
        return 0;
    }
    @autoreleasepool {
        CFStringRef cf_name = SCDynamicStoreCopyComputerName(nullptr, nullptr);
        NSString *name = cf_name ? CFBridgingRelease(cf_name) : nil;
        if (!name || name.length == 0) {
            name = [[NSProcessInfo processInfo] hostName];
            if ([name hasSuffix:@".local"]) {
                name = [name substringToIndex:name.length - 6];
            }
        }
        const char *utf8 = name ? [name UTF8String] : nullptr;
        if (!utf8) {
            buffer[0] = '\0';
            return 0;
        }
        size_t len = strnlen(utf8, capacity - 1);
        memcpy(buffer, utf8, len);
        buffer[len] = '\0';
        return len;
    }
}

}  // extern "C"
