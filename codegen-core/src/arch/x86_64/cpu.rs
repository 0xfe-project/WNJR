//! Target CPU feature policy for the x86_64 backend.
//!
//! Pure codegen_core never probes the host CPU with CPUID so cross-compilation
//! is deterministic and host-independent. Baseline x86_64-v2 (SSE2/SSSE3/SSE4.1)
//! is supported for SIMD lowering; optional AVX/BMI2/BEXTR extensions default
//! to false in pure cross-compile mode.

use crate::error::WasmError;

#[inline]
pub(super) fn has_bmi2() -> bool {
    false
}

#[inline]
pub(super) fn has_avx() -> bool {
    false
}

#[inline]
pub(super) fn prefer_bextr() -> bool {
    false
}

#[inline]
pub(super) fn clear_int_to_float_dst() -> bool {
    false
}

#[inline]
pub(super) fn require_simd_support() -> Result<(), WasmError> {
    Ok(())
}
