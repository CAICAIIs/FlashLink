// SPDX-License-Identifier: GPL-3.0-only
//! Android 11 x86_64 can right-align a sampled GWP-ASan allocation to
//! 8 bytes at the end of a page. Rust's System allocator expects malloc
//! to honor 16-byte layouts, including hash table control groups. Round
//! only those requests up to a full group, keeping GWP-ASan enabled.

use std::alloc::{GlobalAlloc, Layout, System};

#[cfg(all(target_os = "android", target_arch = "x86_64"))]
#[global_allocator]
static ALLOCATOR: AndroidSystem = AndroidSystem;

struct AndroidSystem;

fn system_layout(layout: Layout) -> Layout {
    if layout.align() == 16 {
        layout.pad_to_align()
    } else {
        layout
    }
}

// SAFETY: The transformation preserves alignment, never shrinks a request
// and is applied symmetrically to all four System operations.
unsafe impl GlobalAlloc for AndroidSystem {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(system_layout(layout)) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc_zeroed(system_layout(layout)) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, system_layout(layout)) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // The GlobalAlloc contract requires new_size rounded up to the
        // old alignment to fit in isize. The original layout may already
        // be aligned even when the new size needs padding.
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return std::ptr::null_mut();
        };
        unsafe { System.realloc(ptr, system_layout(layout), system_layout(new_layout).size()) }
    }
}

#[test]
fn sampled_hash_table_and_resize_keep_aligned_control_groups() {
    let small = Layout::from_size_align(148, 16).unwrap();
    assert_eq!(system_layout(small).size(), 160);
    for align in [1, 4, 8, 32, 64] {
        let other = Layout::from_size_align(148, align).unwrap();
        assert_eq!(system_layout(other), other);
    }
    let large = Layout::from_size_align(280, 16).unwrap();
    assert_eq!(system_layout(large).size(), 288);
    // SAFETY: all sizes are nonzero, pointers are checked before access
    // and each resize/free receives the matching original logical layout.
    unsafe {
        let p = AndroidSystem.alloc_zeroed(small);
        assert!(!p.is_null());
        assert_eq!(p.align_offset(16), 0);
        assert_eq!(*p.add(147), 0);
        p.add(147).write(42);
        let p = AndroidSystem.realloc(p, small, large.size());
        assert!(!p.is_null());
        assert_eq!(p.align_offset(16), 0);
        assert_eq!(*p.add(147), 42);
        let p = AndroidSystem.realloc(p, large, small.size());
        assert!(!p.is_null());
        assert_eq!(p.align_offset(16), 0);
        assert_eq!(*p.add(147), 42);
        AndroidSystem.dealloc(p, small);
    }
}
