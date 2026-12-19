// SPDX-License-Identifier: GPL-3.0-only

/// Keep the existing Tokio worker budget unless Windows pins this process
/// to one logical processor. Competing workers on that CPU can delay local
/// UDP tasks for many probe periods. Keep the multi-thread runtime so that
/// background tasks still progress between calls to block_on.
pub fn runtime_worker_threads(preferred: usize) -> usize {
    let preferred = preferred.max(1);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
        let mut process = 0;
        let mut system = 0;
        // SAFETY: GetCurrentProcess returns a pseudo-handle valid for the
        // calling process. Both output masks are writable for this call.
        let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) };
        // A zero mask (including multi-group ambiguity) is not evidence
        // that the process is confined to one CPU.
        if single_cpu(ok != 0, process) {
            return 1;
        }
    }
    preferred
}

#[cfg(any(windows, test))]
fn single_cpu(known: bool, process_mask: usize) -> bool {
    known && process_mask.is_power_of_two()
}

#[test]
fn only_unambiguous_single_processor_masks_reduce_the_worker_count() {
    assert!(single_cpu(true, 1));
    assert!(single_cpu(true, 1 << 12));
    assert!(!single_cpu(true, 0b101));
    assert!(!single_cpu(true, 0));
    assert!(!single_cpu(false, 1));
}
