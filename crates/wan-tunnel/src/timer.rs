// SPDX-License-Identifier: GPL-3.0-only
//! Bound the Windows timer request to active media work, like the native bridge.
//! A 15.6 ms tick can otherwise stall QUIC pacing or batch the simulator's sends.

pub(crate) struct TimerPeriod;

impl TimerPeriod {
    pub(crate) fn request() -> Option<Self> {
        // SAFETY: No pointers. Each successful request is paired with Drop.
        if unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) } == 0 {
            Some(Self)
        } else {
            None
        }
    }
}

impl Drop for TimerPeriod {
    fn drop(&mut self) {
        // SAFETY: Matches this guard's successful timeBeginPeriod(1).
        unsafe {
            windows_sys::Win32::Media::timeEndPeriod(1);
        }
    }
}
