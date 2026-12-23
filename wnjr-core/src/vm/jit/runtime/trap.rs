use crate::error::WasmError;
use codegen_core::arch::common::helpers::trap_error;
use crate::vm::jit::machine::machine_ir::MachineTrapKind;

use super::{
    common::{set_ctx_error, NativeCallStatus},
    context::NativeContext,
};

/// Trap entry point called from generated code. Sets `ctx.error` to the
/// appropriate trap error and returns nonzero.
///
/// # Safety
///
/// `ctx` must point to a valid `NativeContext`.
pub(crate) unsafe extern "C" fn raise_trap(ctx: *mut NativeContext, kind: u64) -> u32 {
    let Some(ctx) = (unsafe { ctx.as_mut() }) else {
        return NativeCallStatus::Error as u32;
    };
    let error: WasmError = match kind {
        0 => trap_error(MachineTrapKind::Unreachable).into(),
        1 => trap_error(MachineTrapKind::MemoryOutOfBounds).into(),
        2 => trap_error(MachineTrapKind::TableOutOfBounds).into(),
        3 => trap_error(MachineTrapKind::InvalidFunctionReference).into(),
        4 => trap_error(MachineTrapKind::IndirectCallTypeMismatch).into(),
        5 => trap_error(MachineTrapKind::IntegerDivideByZero).into(),
        6 => trap_error(MachineTrapKind::IntegerOverflow).into(),
        7 => trap_error(MachineTrapKind::InvalidConversion).into(),
        8 => trap_error(MachineTrapKind::StackOverflow).into(),
        9 => trap_error(MachineTrapKind::UndefinedElement).into(),
        10 => trap_error(MachineTrapKind::UninitializedElement).into(),
        _ => WasmError::trap("native call failed"),
    };
    set_ctx_error(ctx, error);
    NativeCallStatus::Error as u32
}
