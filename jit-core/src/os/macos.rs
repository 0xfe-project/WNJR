//! macOS OS backend for the native JIT runtime.
//!
//! Executable memory is allocated RWX via `mmap` with `MAP_JIT`, which is
//! the only shape Apple allows for JIT regions on Apple-silicon Macs. W^X
//! is enforced per-thread with `pthread_jit_write_protect_np(0|1)` rather
//! than via `mprotect`. The instruction cache is flushed with
//! `sys_icache_invalidate`.
//!
//! Guarded memory uses the same `mmap PROT_NONE` + per-page `mprotect`
//! pattern as Linux.

use core::ptr;

use super::posix::{mmap, munmap, MAP_FAILED, MAP_PRIVATE, PROT_EXEC, PROT_READ, PROT_WRITE};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::posix::{mprotect, PROT_NONE};

const MAP_ANON: i32 = 0x1000;
const MAP_JIT: i32 = 0x0800;

unsafe extern "C" {
    fn pthread_jit_write_protect_np(enabled: i32);
    fn sys_icache_invalidate(addr: *const u8, len: usize);
}

// ── Executable memory ───────────────────────────────────────────────────────

pub fn alloc_executable(capacity: usize) -> Result<*mut u8, &'static str> {
    let base = unsafe {
        mmap(
            ptr::null_mut(),
            capacity,
            PROT_READ | PROT_WRITE | PROT_EXEC,
            MAP_PRIVATE | MAP_ANON | MAP_JIT,
            -1,
            0,
        )
    };
    if base == MAP_FAILED {
        return Err("mmap failed for native code buffer");
    }
    Ok(base)
}

pub fn free_executable(base: *mut u8, capacity: usize) {
    if base.is_null() || base == MAP_FAILED {
        return;
    }
    unsafe { munmap(base, capacity) };
}

pub fn alloc_data(capacity: usize) -> Result<*mut u8, &'static str> {
    if capacity == 0 {
        return Ok(ptr::null_mut());
    }
    let base = unsafe {
        mmap(
            ptr::null_mut(),
            capacity,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if base == MAP_FAILED || base.is_null() {
        return Err("mmap failed for JIT data region");
    }
    Ok(base)
}

pub fn free_data(base: *mut u8, capacity: usize) {
    if base.is_null() || base == MAP_FAILED || capacity == 0 {
        return;
    }
    unsafe { munmap(base, capacity) };
}

pub unsafe fn protect_readonly(base: *mut u8, capacity: usize) -> Result<(), &'static str> {
    if base.is_null() || capacity == 0 {
        return Ok(());
    }
    let rc = unsafe { super::posix::mprotect(base, capacity, PROT_READ) };
    if rc != 0 {
        return Err("mprotect RO failed for JIT rodata region");
    }
    Ok(())
}

#[inline]
pub unsafe fn begin_write_executable(_base: *mut u8, _capacity: usize) {
    unsafe { pthread_jit_write_protect_np(0) };
}

#[inline]
pub unsafe fn finish_write_executable(
    base: *mut u8,
    _capacity: usize,
    written_start: usize,
    written_len: usize,
) {
    unsafe {
        pthread_jit_write_protect_np(1);
        sys_icache_invalidate(base.add(written_start), written_len);
    }
}

// ── Guarded linear memory ───────────────────────────────────────────────────

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn reserve_guarded(total: usize) -> Result<*mut u8, &'static str> {
    let base = unsafe {
        mmap(
            ptr::null_mut(),
            total,
            PROT_NONE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if base == MAP_FAILED || base.is_null() {
        return Err("guard-page memory: mmap failed");
    }
    Ok(base)
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn commit_guarded(base: *mut u8, offset: usize, len: usize) -> Result<(), &'static str> {
    if len == 0 {
        return Ok(());
    }
    let rc = unsafe { mprotect(base.add(offset), len, PROT_READ | PROT_WRITE) };
    if rc != 0 {
        return Err("guard-page memory: mprotect failed");
    }
    Ok(())
}

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub fn release_guarded(base: *mut u8, total: usize) {
    unsafe { munmap(base, total) };
}
