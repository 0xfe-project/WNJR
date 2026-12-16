use crate::collections;

#[cfg(debug_assertions)]
use tracked_alloc::string::String;

use crate::vm::jit::machine::machine_ir::{
    MachineBlockId, MachineBlockParam, MachineFloatWidth, MachineReg, MachineValue,
};

use super::text_emitter::TextEmitter;

// ── Debug region ─────────────────────────────────────────────────────────────

/// One debug region within a compiled function.
///
/// Populated during code emission and consumed by the optional `ir_dump`
/// (`debug_assertions`) and `jitdump` (`debug_assertions`) debug tools. Only compiled
/// when at least one consumer is enabled (`debug_assertions`).
#[cfg(debug_assertions)]
#[derive(Clone, Debug)]
pub(crate) struct DebugRegion {
    /// Byte offset within the function text.
    pub offset: usize,
    /// Byte length of this region.
    pub len: usize,
    /// Human-readable label (e.g. "b0", "edge_3", "prologue", "return_ok").
    pub label: String,
}

// ── Edge stubs ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub(crate) struct EdgeStub {
    pub label: usize,
    pub target: MachineBlockId,
    pub params: collections::Vec<MachineBlockParam>,
    pub args: collections::Vec<MachineValue>,
    pub arg_float_widths: collections::Vec<Option<MachineFloatWidth>>,
}

// ── Patch types ──────────────────────────────────────────────────────────────

pub(crate) use codegen_core::arch::common::types::LocalPtrPatch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingLocalPtrPatch {
    pub literal_offset: usize,
    pub target_label: usize,
}

pub(crate) use codegen_core::arch::common::types::{
    ConstPoolPatch, DirectCallPatch, HostSymbol, HostSymbolPatch,
};

// ── Function artifact ────────────────────────────────────────────────────────

/// Output of compiling a single function, before linking.
#[derive(Debug)]
pub(crate) struct FunctionArtifact {
    pub text: TextEmitter,
    pub local_ptr_patches: collections::Vec<LocalPtrPatch>,
    pub direct_call_patches: collections::Vec<DirectCallPatch>,
    pub const_pool_patches: collections::Vec<ConstPoolPatch>,
    pub host_symbol_patches: collections::Vec<HostSymbolPatch>,
    /// Offset within `text` of the function's `body_local_error_label`.
    /// Used by the guard-page signal handler to redirect a faulting PC to
    /// the trap propagation tail.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    pub body_local_error_offset: usize,
    pub internal_entry_offset: usize,
    #[cfg(debug_assertions)]
    pub debug_regions: collections::Vec<DebugRegion>,
}

// ── Parallel move source ─────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
pub(crate) enum ParallelSource {
    Reg {
        reg: MachineReg,
        float_width: Option<MachineFloatWidth>,
    },
    /// Edge-level cached-local reservation with no real incoming value move.
    ReservedReg(MachineReg),
    Imm(u64),
    /// GP cycle-break temp. The `u8` is the scratch pool index
    /// allocated by `alloc_gp_scratch` and freed by `free_gp_scratch`.
    GpTemp(u8),
    /// FP cycle-break temp. The `u8` is the scratch pool index.
    FpTemp(u8, MachineFloatWidth),
    /// `v128` cycle-break temp: an FP scratch register holding a whole
    /// vector. Separate from `FpTemp` because a vector has no scalar width,
    /// and a backend that copied it with a scalar move would drop lanes.
    VecTemp(u8),
}

impl From<u64> for ParallelSource {
    fn from(value: u64) -> Self {
        Self::Imm(value)
    }
}
