use crate::collections;

#[cfg(debug_assertions)]
use tracked_alloc::string::String;

use crate::machine::machine_ir::{
    MachineBlockId, MachineBlockParam, MachineConstId, MachineFloatWidth, MachineFuncId,
    MachineReg, MachineValue,
};
use crate::object::RuntimeHelperKind;

use super::text_emitter::TextEmitter;

#[cfg(debug_assertions)]
#[derive(Clone, Debug)]
pub struct DebugRegion {
    pub offset: usize,
    pub len: usize,
    pub label: String,
}

#[derive(Clone, Debug)]
pub(crate) struct EdgeStub {
    pub label: usize,
    pub target: MachineBlockId,
    pub params: collections::Vec<MachineBlockParam>,
    pub args: collections::Vec<MachineValue>,
    pub arg_float_widths: collections::Vec<Option<MachineFloatWidth>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalPtrPatch {
    pub literal_offset: usize,
    pub target_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingLocalPtrPatch {
    pub literal_offset: usize,
    pub target_label: usize,
}

/// Process-independent identity of a runtime helper symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum HostSymbol {
    RaiseTrap,
    RuntimeCallEntry,
    PreservedEntry,
    MemoryFillEntry,
    MemoryCopyEntry,
    Memset,
    Memmove,
}

impl HostSymbol {
    #[inline]
    pub const fn into_runtime_helper(self) -> RuntimeHelperKind {
        match self {
            Self::RaiseTrap => RuntimeHelperKind::RaiseTrap,
            Self::RuntimeCallEntry => RuntimeHelperKind::RuntimeCallEntry,
            Self::PreservedEntry => RuntimeHelperKind::PreservedEntry,
            Self::MemoryFillEntry => RuntimeHelperKind::MemoryFillEntry,
            Self::MemoryCopyEntry => RuntimeHelperKind::MemoryCopyEntry,
            Self::Memset => RuntimeHelperKind::Memset,
            Self::Memmove => RuntimeHelperKind::Memmove,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConstPoolPatch {
    pub literal_offset: usize,
    pub const_id: MachineConstId,
    pub old_address: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostSymbolPatch {
    pub literal_offset: usize,
    pub symbol: HostSymbol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectCallPatch {
    pub callee: MachineFuncId,
    pub site: DirectCallPatchSite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectCallPatchSite {
    AddressLiteral {
        offset: usize,
    },
    X64Rel32 {
        rel32_offset: usize,
    },
    Arm64Bl {
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
    },
    Arm64B {
        inst_offset: usize,
        fallback_veneer_offset: usize,
        fallback_literal_offset: usize,
    },
}

impl DirectCallPatch {
    pub const fn address_literal(offset: usize, callee: MachineFuncId) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::AddressLiteral { offset },
        }
    }

    pub const fn x64_rel32(rel32_offset: usize, callee: MachineFuncId) -> Self {
        Self {
            callee,
            site: DirectCallPatchSite::X64Rel32 { rel32_offset },
        }
    }

    pub const fn arm64_bl(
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

    pub const fn arm64_b(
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

/// Relocation target emitted by native C-ABI MachineIR lowering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeRelocTarget {
    LocalFunc(MachineFuncId),
    ExternFunc(u32),
    ExternGlobal(u32),
}

/// Abstract relocation patch emitted by a native C-ABI function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRelocPatch {
    pub offset: usize,
    pub kind: crate::object::RelocKind,
    pub target: NativeRelocTarget,
    pub addend: i64,
}

/// Per-function C-ABI context when compiling a Native64 MachineFunction
/// through the shared architecture backend.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NativeFunctionEmitContext<'a> {
    pub meta: &'a crate::machine::NativeMachineFunctionMeta,
    pub abi_structs: &'a [njvm_ir::AbiStructLayout],
    pub call_c_sigs: &'a [njvm_ir::CallCSig],
    pub entry_params: &'a [MachineBlockParam],
}

/// Output of compiling a single function, before object/module linking.
#[derive(Debug)]
pub struct FunctionArtifact {
    pub text: TextEmitter,
    pub local_ptr_patches: collections::Vec<LocalPtrPatch>,
    pub direct_call_patches: collections::Vec<DirectCallPatch>,
    pub const_pool_patches: collections::Vec<ConstPoolPatch>,
    pub host_symbol_patches: collections::Vec<HostSymbolPatch>,
    pub native_relocs: collections::Vec<NativeRelocPatch>,
    pub body_local_error_offset: usize,
    pub internal_entry_offset: usize,
    #[cfg(debug_assertions)]
    pub debug_regions: collections::Vec<DebugRegion>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ParallelSource {
    Reg {
        reg: MachineReg,
        float_width: Option<MachineFloatWidth>,
    },
    ReservedReg(MachineReg),
    Imm(u64),
    GpTemp(u8),
    FpTemp(u8, MachineFloatWidth),
    VecTemp(u8),
}

impl From<u64> for ParallelSource {
    fn from(value: u64) -> Self {
        Self::Imm(value)
    }
}
