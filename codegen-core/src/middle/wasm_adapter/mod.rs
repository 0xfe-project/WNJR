//! Wasm-specific stack, frame, and cache representation.
#[doc(hidden)]
pub mod frame;
pub(crate) mod cache_requirements;
pub(crate) mod stack_op;
pub(crate) mod state;
pub(crate) use frame::{CellId, CellInfo, EntryCacheRequirement, FrameSlot, FrameSpan};
pub(crate) use stack_op::{decode_stack, StackOp};
pub(crate) use state::{WasmSsaProgram, WasmStackState};

/// Convert a Wasm frontend type at the lowering boundary into shared SSA type.
pub(crate) fn from_wasm(ty: crate::value_type::ValueType) -> crate::middle::ssa_ir::core::Type {
    use crate::middle::ssa_ir::core::Type;
    match ty {
        crate::value_type::ValueType::I32 => Type::I32,
        crate::value_type::ValueType::I64 => Type::I64,
        crate::value_type::ValueType::F32 => Type::F32,
        crate::value_type::ValueType::F64 => Type::F64,
        crate::value_type::ValueType::V128 => Type::V128,
        crate::value_type::ValueType::Ref(rt) => Type::Ref(rt),
        crate::value_type::ValueType::Unknown => Type::I32,
    }
}
