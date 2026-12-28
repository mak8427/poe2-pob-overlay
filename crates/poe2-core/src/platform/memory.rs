#![deny(unsafe_op_in_unsafe_fn)]

//! Glibc malloc arena tuning and heap trimming isolated behind safe wrappers.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod imp {
    use std::ffi::c_int;
    use std::sync::atomic::{AtomicBool, Ordering};

    // glibc `<malloc.h>` tuning constants:
    // - `M_TRIM_THRESHOLD = -1`: return freed top-of-heap pages aggressively above 128 KiB.
    // - `M_MMAP_THRESHOLD = -3`: serve >= 128 KiB transient JSON/XML/HTML buffers via direct
    //   `mmap`/`munmap` so they immediately return to the OS instead of fragmenting arenas.
    // - `M_ARENA_MAX = -8`: cap per-thread malloc arenas to 2.
    const M_TRIM_THRESHOLD: c_int = -1;
    const M_MMAP_THRESHOLD: c_int = -3;
    const M_ARENA_MAX: c_int = -8;

    static CONFIGURED: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
        fn malloc_trim(pad: usize) -> c_int;
    }

    pub(super) unsafe fn configure_glibc_allocator() {
        if CONFIGURED.swap(true, Ordering::AcqRel) {
            return;
        }
        // SAFETY: guarded by `CONFIGURED` to execute at most once; caller guarantees this is
        // invoked on the main thread before spawning threads or initializing GTK; `mallopt`
        // accepts standard glibc tuning constants and returns a status integer.
        unsafe {
            let _ = mallopt(M_ARENA_MAX, 2);
            let _ = mallopt(M_MMAP_THRESHOLD, 128 * 1024);
            let _ = mallopt(M_TRIM_THRESHOLD, 128 * 1024);
        }
    }

    pub(super) fn trim_process_heap() {
        // SAFETY: `malloc_trim(0)` is a standard glibc thread-safe memory reclamation call.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
mod imp {
    pub(super) unsafe fn configure_glibc_allocator() {}
    pub(super) fn trim_process_heap() {}
}

/// Cap glibc per-thread malloc arenas and tighten mmap/trim thresholds (idempotent one-shot)
/// so transient JSON/XML/HTTP buffers do not hoard multi-megabyte per-arena heaps.
///
/// # Safety
/// Must be called early during single-threaded startup before spawning worker threads or
/// initializing GTK, because glibc `mallopt(3)` mutates global allocator parameters without
/// thread synchronization. Subsequent calls are no-ops via an internal `AtomicBool` guard.
pub unsafe fn configure_glibc_allocator() {
    // SAFETY: caller upholds single-threaded startup precondition; `AtomicBool` ensures one-shot execution.
    unsafe {
        imp::configure_glibc_allocator();
    }
}

/// Return unused glibc heap pages back to the OS kernel (thread-safe in glibc; no-op elsewhere).
pub fn trim_process_heap() {
    imp::trim_process_heap();
}
