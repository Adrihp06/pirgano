//! Preserve the one-response CLI protocol if RLIMIT_AS prevents an allocation.
//! Rust's default out-of-memory handler aborts without a JSON response.
use std::alloc::{GlobalAlloc, Layout, System};

#[global_allocator]
static ALLOCATOR: CliAllocator = CliAllocator;

struct CliAllocator;

#[inline]
fn checked(ptr: *mut u8) -> *mut u8 {
    if ptr.is_null() {
        out_of_memory();
    }
    ptr
}

#[cold]
fn out_of_memory() -> ! {
    // No formatting, heap allocation, stdio locks, or unwinding here. The CLI
    // serializes the whole response before it starts writing to stdout.
    const ERROR: &[u8] = br#"{"ok":false,"schema":1,"error":{"code":"limit_exceeded","message":"memory or recursion limit reached"}}
"#;
    // SAFETY: ERROR stays live and readable for the entire write.
    unsafe {
        libc::write(libc::STDOUT_FILENO, ERROR.as_ptr().cast(), ERROR.len());
        libc::_exit(4);
    }
}

// SAFETY: All layouts, pointers and sizes go unchanged to the same System
// allocator. The only modified behavior is immediate exit on a null result.
unsafe impl GlobalAlloc for CliAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        checked(unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        checked(unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        checked(unsafe { System.realloc(ptr, layout, size) })
    }
}
