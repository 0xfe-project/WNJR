//! SSA-IR contract definitions.

pub mod builder;
pub mod core;

pub mod ir;
pub mod target;
pub mod validate;

pub use builder::SsaBuilder;
pub use core::Type as SsaType;
pub use ir::{SsaBlock, SsaEdge, SsaInst, SsaProgram, SsaTerminator, SsaValue};
pub use validate::validate_program;
