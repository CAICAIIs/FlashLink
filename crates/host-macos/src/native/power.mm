// SPDX-License-Identifier: GPL-3.0-only
#import <CoreFoundation/CoreFoundation.h>
#import <IOKit/pwr_mgt/IOPMLib.h>
#include <stdint.h>

extern "C" {

int32_t flashlink_mac_prevent_idle_sleep(uint32_t *assertion_id) {
    if (!assertion_id) {
        return -1;
    }
    IOPMAssertionID id = kIOPMNullAssertionID;
    IOReturn result = IOPMAssertionCreateWithName(
        kIOPMAssertionTypePreventUserIdleSystemSleep,
        kIOPMAssertionLevelOn,
        CFSTR("FlashLink remote host active"),
        &id);
    if (result != kIOReturnSuccess) {
        return static_cast<int32_t>(result);
    }
    *assertion_id = static_cast<uint32_t>(id);
    return 0;
}

void flashlink_mac_release_sleep_assertion(uint32_t assertion_id) {
    if (assertion_id != kIOPMNullAssertionID) {
        IOPMAssertionRelease(static_cast<IOPMAssertionID>(assertion_id));
    }
}

}  // extern "C"
