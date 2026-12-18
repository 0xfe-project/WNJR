//! Conversions at the Wasm lowering and machine adapter boundary.
use crate::{middle::ssa_ir::core::Type, value_type::ValueType};

pub(crate) fn to_wasm(ty: Type) -> ValueType {
    match ty {
        Type::I64 => ValueType::I64,
        Type::F32 => ValueType::F32,
        Type::F64 => ValueType::F64,
        Type::V128 => ValueType::V128,
        Type::Ref(rt) => ValueType::Ref(rt),
        _ => ValueType::I32,
    }
}
