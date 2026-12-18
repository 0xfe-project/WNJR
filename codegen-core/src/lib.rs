#![no_std]
#![allow(dead_code, unused_imports, unused_variables, clippy::all)]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod collections;
pub mod compile;
pub mod error;
pub mod native;
pub mod object;
pub mod optimization;
pub mod regalloc2_adapter;
pub mod runtime_abi;
pub mod simd_op;
pub mod target;
pub mod value_type;

pub mod arch;
pub mod backend;
pub mod machine;
pub mod middle;
pub mod sir;

pub use backend::BackendConfig;
pub use error::{CodegenError, CodegenErrorKind};
pub use object::{
    CompiledObject, ExternSymbol, ExternSymbolId, ExternSymbolKind, RelocKind, RelocTarget,
    Relocation, RuntimeHelperKind, SectionData, SectionId, SectionKind, SymbolDef, SymbolId,
    SymbolKind, SymbolLinkage, TrapSite,
};
pub use optimization::{
    OptimizationLevel, Pass, PassSchedule, PassSet, PgoProfile, RegisterAllocator,
};
pub use target::{ExecMode, SymbolPrefix, TargetAbi, TargetArch, TargetOs, TargetSpec};
