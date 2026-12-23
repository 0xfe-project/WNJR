//! Linux OS backend for the native JIT runtime.
//!
//! Executable memory is mapped RW and flipped to RX on each finalize via
//! `mprotect`. The instruction cache is flushed using Linux cacheflush
//! syscall on all architectures to avoid musl libc compatibility issues.
//!
//! Guarded memory is a `PROT_NONE` reservation plus per-page `mprotect` to
//! `PROT_READ|PROT_WRITE` on `commit_guarded`.

use core::ptr;

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::posix::PROT_NONE;
use super::posix::{mmap, mprotect, munmap, MAP_FAILED, MAP_PRIVATE, PROT_READ, PROT_WRITE};

const PROT_EXEC: i32 = 0x04;
const MAP_ANONYMOUS: i32 = 0x20;

// ── Instruction cache flush ─────────────────────────────────────────────────

#[cfg(target_arch = "x86_64")]
#[inline]
unsafe fn clear_instruction_cache(_start: *mut u8, _end: *mut u8) {
    // x86_64 maintains icache coherency in hardware. No flush needed.
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn clear_instruction_cache(start: *mut u8, end: *mut u8) {
    // aarch64 Linux cacheflush syscall. SYS_cacheflush is aarch64 specific.
    const SYS_CACHEFLUSH: usize = 0xf0001;
    let _rc: i64;
    core::arch::asm!(
        "svc 0",
        inlateout("x0") start as usize => _rc,
        in("x1") end as usize,
        in("x2") 0,
        in("x8") SYS_CACHEFLUSH,
        options(nostack),
    );
}

#[cfg(target_arch = "riscv64")]
#[inline]
unsafe fn clear_instruction_cache(start: *mut u8, end: *mut u8) {
    // RISC-V Linux provides a dedicated icache-flush syscall because `fence.i`
    // is local to one hart and a process may migrate. Use the syscall for the
    // normal path and fall back to a local fence for older environments.
    const SYS_RISCV_FLUSH_ICACHE: usize = 259;
    const SYS_RISCV_FLUSH_ICACHE_ALL: usize = 0;

    let rc: usize;
    unsafe {
        core::arch::asm!(
            "ecall",
            inlateout("a0") start as usize => rc,
            in("a1") end as usize,
            in("a2") SYS_RISCV_FLUSH_ICACHE_ALL,
            in("a7") SYS_RISCV_FLUSH_ICACHE,
            options(nostack),
        );
        if (rc as isize) < 0 {
            core::arch::asm!("fence.i", options(nostack));
        }
    }
}

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "riscv64"
)))]
#[inline]
unsafe fn clear_instruction_cache(_start: *mut u8, _end: *mut u8) {
    // Unsupported architecture: no-op. Update this for new architectures.
}

// ── Executable memory ───────────────────────────────────────────────────────

pub fn alloc_executable(capacity: usize) -> Result<*mut u8, &'static str> {
    let base = unsafe {
        mmap(
            ptr::null_mut(),
            capacity,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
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
            MAP_PRIVATE | MAP_ANONYMOUS,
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
    let rc = unsafe { mprotect(base, capacity, PROT_READ) };
    if rc != 0 {
        return Err("mprotect RO failed for JIT rodata region");
    }
    Ok(())
}

#[inline]
pub unsafe fn begin_write_executable(base: *mut u8, capacity: usize) {
    unsafe {
        let rc = mprotect(base, capacity, PROT_READ | PROT_WRITE);
        assert_eq!(rc, 0, "mprotect RW failed for native code buffer");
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
        let rc = mprotect(base, capacity, PROT_READ | PROT_EXEC);
        assert_eq!(rc, 0, "mprotect RX failed for native code buffer");
        let start = base.add(written_start);
        let end = start.add(written_len);
        clear_instruction_cache(start, end);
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
            MAP_PRIVATE | MAP_ANONYMOUS,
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
