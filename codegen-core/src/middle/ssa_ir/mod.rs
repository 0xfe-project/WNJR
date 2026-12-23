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
    SsaBinding, SsaBlock, SsaCallArgs, SsaCallCAbi, SsaCallLiveArg, SsaCallOp, SsaCallOperandLoc,
    SsaEdge, SsaInst, SsaOp, SsaOperand, Program, SsaScalarResultLoc, SsaTerminator, SsaValue,
};
pub use target::SsaTarget;
pub use validate::validate_program;
