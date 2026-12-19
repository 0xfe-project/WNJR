//! SSA-IR contract definitions.

pub mod builder;
pub mod core;

pub mod ir;
mod slot;
pub use slot::{SlotIndex, SlotRange};
pub mod target;
pub mod validate;

pub use builder::SsaBuilder;
pub use core::Type as SsaType;
pub use ir::{
    SsaBinding, SsaBlock, SsaCallArgs, SsaCallLiveArg, SsaCallOp, SsaCallOperandLoc, SsaEdge,
    SsaInst, SsaOp, SsaOperand, SsaProgram, SsaScalarResultLoc, SsaTerminator, SsaValue,
};
pub use target::SsaTarget;
pub use validate::validate_program;
