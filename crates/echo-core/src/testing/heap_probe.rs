//! Test-only heap accounting for the durability residency evidence.
//!
//! The counting allocator is installed in the library's test binary only. It
//! counts the bytes the measuring thread allocates inside a measurement window
//! and nothing else: the counter is thread-local, so the other test threads
//! running in parallel cannot pollute the numbers.
//!
//! The counter is deliberately a *gross* allocation count rather than a live
//! heap size. A live size would need the frees to be attributed to the thread
//! that allocated them, and a value freed on another thread would corrupt it.
//! Gross allocation is what a capacity check is about: how much it asks the
//! allocator for.

use std::cell::Cell;

thread_local! {
    /// `None` outside a measurement window; `Some(bytes)` inside one.
    static WINDOW: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Count the bytes this thread allocates while `body` runs.
#[allow(clippy::redundant_pub_crate)] // The probe lives in the crate root but is read from the filesystem tests.
pub(crate) fn measure(body: impl FnOnce()) -> usize {
    WINDOW.with(|window| window.set(Some(0)));
    body();
    WINDOW.with(|window| window.get().unwrap_or(0))
}

#[allow(unsafe_code)]
mod allocator {
    // Safety: the wrapper only forwards to `System`; allocation sizes come
    // from the allocator contract and the counter never touches the returned
    // memory.
    use std::alloc::{GlobalAlloc, Layout, System};

    pub struct CountingAllocator;

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let pointer = unsafe { System.alloc(layout) };
            if !pointer.is_null() {
                super::count(layout.size());
            }
            pointer
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let pointer = unsafe { System.alloc_zeroed(layout) };
            if !pointer.is_null() {
                super::count(layout.size());
            }
            pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            unsafe { System.dealloc(pointer, layout) };
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let replacement = unsafe { System.realloc(pointer, layout, new_size) };
            if !replacement.is_null() {
                super::count(new_size);
            }
            replacement
        }
    }
}

#[global_allocator]
static ALLOCATOR: allocator::CountingAllocator = allocator::CountingAllocator;

/// Add `size` to the current thread's measurement window, if one is open.
fn count(size: usize) {
    let _ = WINDOW.try_with(|window| {
        if let Some(bytes) = window.get() {
            window.set(Some(bytes.saturating_add(size)));
        }
    });
}
