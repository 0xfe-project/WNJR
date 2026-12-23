//! Linux Native64 ABI classification and NJVM-IR to shared SSA-IR lowering.
//!
//! All machine code generation for NJVM Native64 goes through the unified
//! shared SSA -> MachineIR -> regalloc2 -> arch emitter pipeline
//! (`codegen_core::compile_artifact`). The standalone legacy native emitter
//! has been removed.

mod abi;
pub mod ssa_lower;

use crate::{
    collections::{vec, Vec},
    target::*,
    CodegenError,
};
use njvm_ir::{AbiType, CallCSig, Function, TargetLayout, Type};

pub use abi::{classify, Argument, Piece, Place, Plan};
pub use ssa_lower::{
    lower_block_to_ssa, lower_function_to_ssa, lower_module_to_ssa, njvm_type_to_ssa,
    NativeSsaFunction, NativeSsaModule,
};

pub(super) fn bad(msg: &'static str) -> CodegenError {
    CodegenError::invalid(msg)
}

pub(super) type Result<T> = core::result::Result<T, CodegenError>;

pub(super) fn abi_type(t: Type) -> AbiType {
    match t {
        Type::I8 => AbiType::I8,
        Type::U8 => AbiType::U8,
        Type::I16 => AbiType::I16,
        Type::U16 => AbiType::U16,
        Type::I32 => AbiType::I32,
        Type::U32 => AbiType::U32,
        Type::I64 => AbiType::I64,
        Type::U64 => AbiType::U64,
        Type::F32 => AbiType::F32,
        Type::F64 => AbiType::F64,
        Type::Ptr => AbiType::Ptr,
        Type::V128 => AbiType::V128,
    }
}

pub(super) fn function_signature(f: &Function) -> CallCSig {
    CallCSig {
        params: f.params.iter().copied().map(abi_type).collect(),
        ret: f.results.first().copied().map_or(AbiType::Void, abi_type),
        fixed_args: None,
    }
}

pub(super) fn lane_size(bits: u8, lane: u8) -> Result<u32> {
    if !matches!(bits, 8 | 16 | 32 | 64) || lane >= 128 / bits {
        return Err(bad("invalid SIMD lane"));
    }
    Ok(u32::from(bits) / 8)
}
