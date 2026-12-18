//! NJVM-IR v2: typed, structured intermediate representation, verifier, and
//! target-independent pre-lowering passes (`no_std + alloc`).

#![no_std]

extern crate alloc;

pub(crate) mod collections {
    pub(crate) use tracked_alloc::{vec, Vec};
}

pub mod builder;
pub mod computed_goto;
pub mod expr;
pub mod module;
pub mod op;
pub mod opt;
pub mod setjmp;
pub mod types;
pub mod verify;

pub use builder::{FunctionBuilder, ModuleBuilder};
pub use computed_goto::{lower_function, lower_module, ComputedGotoError, Dispatch, Lowered};
pub use expr::Expr;
pub use module::{
    AbiField, AbiStructLayout, CallCSig, DataLabelFixup, DataSegment, ElementSegment, Export,
    ExportKind, ExternFunc, ExternGlobal, Function, FunctionType, Global, GlobalType, Import,
    ImportKind, InitExpr, MemoryType, Module, SegmentMode, TableType, Tag,
};
pub use op::{Catch, LabelId, Op};
pub use types::{
    AbiStructId, AbiType, AtomicOp, BinaryOp, ConstVal, Endian, MemType, SimdBinaryOp,
    SimdLaneShape, SimdLoadKind, SimdShiftOp, SimdTernaryOp, SimdUnaryOp, TargetKind,
    TargetLayout, Type, UnaryOp,
};
pub use verify::{verify_module, OpName, OpPath, VerifyError, VerifyErrorKind};
