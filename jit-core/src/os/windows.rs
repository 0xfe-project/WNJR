//! Windows OS backend for the native JIT runtime.
//!
//! Executable memory is committed RW via `VirtualAlloc` and flipped to RX
//! on finalize via `VirtualProtect`, with `FlushInstructionCache` for
//! icache invalidation.
//!
//! Guarded memory uses the `VirtualAlloc(MEM_RESERVE | PAGE_NOACCESS)` +
//! `VirtualAlloc(MEM_COMMIT | PAGE_READWRITE)` pattern. The trap signal
//! handler lives at `os/signal/x64_windows.rs` and is registered through
//! `AddVectoredExceptionHandler`.

use core::ptr;

unsafe extern "system" {
    fn VirtualAlloc(addr: *mut u8, size: usize, alloc_type: u32, protect: u32) -> *mut u8;
    fn VirtualFree(addr: *mut u8, size: usize, free_type: u32) -> i32;
    fn VirtualProtect(addr: *mut u8, size: usize, new_protect: u32, old_protect: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut u8, base: *const u8, size: usize) -> i32;
    fn GetCurrentProcess() -> *mut u8;
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;

// ── Executable memory ───────────────────────────────────────────────────────

pub fn alloc_executable(capacity: usize) -> Result<*mut u8, &'static str> {
    let base = unsafe {
        VirtualAlloc(
            ptr::null_mut(),
            capacity,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if base.is_null() {
        return Err("VirtualAlloc failed for native code buffer");
    }
    Ok(base)
}

pub fn free_executable(base: *mut u8, _capacity: usize) {
    if base.is_null() {
        return;
    }
    unsafe { VirtualFree(base, 0, MEM_RELEASE) };
}

pub fn alloc_data(capacity: usize) -> Result<*mut u8, &'static str> {
    if capacity == 0 {
        return Ok(ptr::null_mut());
    }
    let base = unsafe {
        VirtualAlloc(
            ptr::null_mut(),
            capacity,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if base.is_null() {
        return Err("VirtualAlloc failed for JIT data region");
    }
    Ok(base)
}

pub fn free_data(base: *mut u8, _capacity: usize) {
    if base.is_null() {
        return;
    }
    unsafe { VirtualFree(base, 0, MEM_RELEASE) };
}

pub unsafe fn protect_readonly(base: *mut u8, capacity: usize) -> Result<(), &'static str> {
    if base.is_null() || capacity == 0 {
        return Ok(());
    }
    const PAGE_READONLY: u32 = 0x02;
    let mut old: u32 = 0;
    let rc = unsafe { VirtualProtect(base, capacity, PAGE_READONLY, &mut old) };
    if rc == 0 {
        return Err("VirtualProtect RO failed for JIT rodata region");
    }
    Ok(())
}

#[inline]
pub unsafe fn begin_write_executable(base: *mut u8, capacity: usize) {
    unsafe {
        let mut old: u32 = 0;
        let rc = VirtualProtect(base, capacity, PAGE_READWRITE, &mut old);
        assert_ne!(rc, 0, "VirtualProtect RW failed");
    }
}

#[inline]
pub unsafe fn finish_write_executable(
    base: *mut u8,
    capacity: usize,
    written_start: usize,
    written_len: usize,
) {
    unsafe {
        let mut old: u32 = 0;
        let rc = VirtualProtect(base, capacity, PAGE_EXECUTE_READ, &mut old);
        assert_ne!(rc, 0, "VirtualProtect RX failed");
        FlushInstructionCache(GetCurrentProcess(), base.add(written_start), written_len);
    }
}

// ── Guarded linear memory ───────────────────────────────────────────────────

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn reserve_guarded(total: usize) -> Result<*mut u8, &'static str> {
    let base = unsafe { VirtualAlloc(ptr::null_mut(), total, MEM_RESERVE, PAGE_NOACCESS) };
    if base.is_null() {
        return Err("guard-page memory: VirtualAlloc reserve failed");
    }
    Ok(base)
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn commit_guarded(base: *mut u8, offset: usize, len: usize) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }
    let addr = unsafe { base.add(offset) };
    let p = unsafe { VirtualAlloc(addr, len, MEM_COMMIT, PAGE_READWRITE) };
    if p.is_null() {
        return Err("guard-page memory: VirtualAlloc commit failed");
    }
    Ok(())
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn release_guarded(base: *mut u8, _total: usize) {
    // MEM_RELEASE requires size = 0; it frees the entire reservation rooted at base.
    unsafe { VirtualFree(base, 0, MEM_RELEASE) };
}
