//! Keeps the C allocator from holding on to memory that nobody uses.
//! Only glibc has these calls. Elsewhere this does nothing.

/// Call this first. Every busy thread would otherwise get a heap of its own.
pub fn use_few_heaps() {
    #[cfg(target_env = "gnu")]
    // SAFETY: plain setting, made before other threads exist.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

/// Gives freed memory back after something big. Not for the interface thread.
pub fn give_back() {
    #[cfg(target_env = "gnu")]
    // SAFETY: may be called at any time from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}
