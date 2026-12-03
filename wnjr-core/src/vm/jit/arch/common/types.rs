use crate::collections;

#[cfg(debug_assertions)]
use tracked_alloc::string::String;

use crate::vm::jit::machine::machine_ir::{
    MachineBlockId, MachineBlockParam, MachineFloatWidth, MachineFuncId, MachineReg, MachineValue,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalPtrPatch {
    pub literal_offset: usize,
    pub target_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingLocalPtrPatch {
    pub literal_offset: usize,
    pub target_label: usize,
}

/// Process-independent identity of a host helper whose absolute address is
/// embedded in x86_64 native text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum HostSymbol {
    RaiseTrap,
    RuntimeCallEntry,
    PreservedEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConstPoolPatch {
    pub literal_offset: usize,
    pub const_id: crate::vm::jit::machine::machine_ir::MachineConstId,
    pub old_address: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HostSymbolPatch {
    pub literal_offset: usize,
    pub symbol: HostSymbol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirectCallPatch {
    pub callee: MachineFuncId,
    pub site: DirectCallPatchSite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectCallPatchSite {
    /// A raw callee address written into the instruction stream. arm64
    /// and x86_64 patch their direct branch encodings in place instead.
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    AddressLiteral { offset: usize },
    /// The rel32 displacement field of an x86_64 near `call`/`jmp`. All
    /// function text links into one code buffer, so rel32 always reaches;
    /// the patcher fails loudly if it ever does not.
    #[cfg(target_arch = "x86_64")]
    X64Rel32 { rel32_offset: usize },
    #[cfg(target_arch = "aarch64")]
    Arm64Bl {
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
    },
    #[cfg(target_arch = "aarch64")]
    Arm64B {
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
    },
}

impl DirectCallPatch {
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    pub(crate) const fn address_literal(offset: usize, callee: MachineFuncId) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::AddressLiteral { offset },
        }
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) const fn x64_rel32(rel32_offset: usize, callee: MachineFuncId) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::X64Rel32 { rel32_offset },
        }
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) const fn arm64_bl(
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
        callee: MachineFuncId,
    ) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::Arm64Bl {
                inst_offset,
                fallback_veneer_offset,
                fallback_literal_offset,
            },
        }
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) const fn arm64_b(
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
        callee: MachineFuncId,
    ) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::Arm64B {
                inst_offset,
                fallback_veneer_offset,
                fallback_literal_offset,
            },
        }
    }
}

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
