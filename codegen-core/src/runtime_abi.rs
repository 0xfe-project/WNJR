//! Pure target-side runtime ABI constants and layouts.
//!
//! Contains zero executable memory, zero host function pointers, zero signal
//! handling, and zero runtime execution logic. All offsets are computed purely
//! from target pointer width (gp_unit_bytes).

use crate::backend::BackendConfig;
use crate::error::CodegenError;
use crate::machine::machine_ir::{MachineConstId, MachineFuncId, MachineFunctionAbi};
use crate::target::TargetSpec;

pub const WASM_PAGE_SIZE: u32 = 65_536;
pub const SHARED_MEMORY_LEN_OFFSET_FROM_BASE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum NativeCallStatus {
    Ok = 0,
    Error = 1,
    Thrown = 2,
}

pub mod function_kind {
    pub const LOCAL: u32 = 0;
    pub const EXTERNAL: u32 = 1;
}

pub mod preserved {
    pub mod io {
        pub const IMM0: usize = 0;
        pub const IMM1: usize = 1;
        pub const ARG0: usize = 2;
        pub const ARG1: usize = 3;
        pub const ARG2: usize = 4;
        pub const ARG3: usize = 5;
        pub const ARG4: usize = 6;
        pub const RET0: usize = 7;
        pub const SLOT_COUNT: usize = 8;
    }

    pub mod op {
        pub const MEMORY_GROW: u32 = 0;
        pub const MEMORY_FILL: u32 = 1;
        pub const MEMORY_COPY: u32 = 2;
        pub const MEMORY_INIT: u32 = 3;
        pub const DATA_DROP: u32 = 4;
        pub const TABLE_GROW: u32 = 5;
        pub const TABLE_FILL: u32 = 6;
        pub const TABLE_COPY: u32 = 7;
        pub const TABLE_INIT: u32 = 8;
        pub const ELEM_DROP: u32 = 9;
        pub const REF_FUNC: u32 = 10;
        pub const REF_AS_NON_NULL: u32 = 11;
        pub const REF_EQ: u32 = 12;
        pub const REF_I31: u32 = 13;
        pub const I31_GET_S: u32 = 14;
        pub const I31_GET_U: u32 = 15;
        pub const ANY_CONVERT_EXTERN: u32 = 16;
        pub const EXTERN_CONVERT_ANY: u32 = 17;
        pub const STRUCT_NEW: u32 = 18;
        pub const STRUCT_NEW_DEFAULT: u32 = 19;
        pub const ARRAY_NEW: u32 = 20;
        pub const ARRAY_NEW_DEFAULT: u32 = 21;
        pub const REF_TEST: u32 = 22;
        pub const REF_CAST: u32 = 23;
        pub const STRUCT_GET: u32 = 24;
        pub const STRUCT_GET_S: u32 = 25;
        pub const STRUCT_GET_U: u32 = 26;
        pub const STRUCT_SET: u32 = 27;
        pub const ARRAY_GET: u32 = 28;
        pub const ARRAY_GET_S: u32 = 29;
        pub const ARRAY_GET_U: u32 = 30;
        pub const ARRAY_LEN: u32 = 31;
        pub const ARRAY_SET: u32 = 32;
        pub const ARRAY_NEW_FIXED: u32 = 33;
        pub const ARRAY_FILL: u32 = 34;
        pub const ARRAY_COPY: u32 = 35;
        pub const ARRAY_INIT_DATA: u32 = 36;
        pub const ARRAY_INIT_ELEM: u32 = 37;
        pub const ARRAY_NEW_DATA: u32 = 38;
        pub const ARRAY_NEW_ELEM: u32 = 39;
        pub const V128_TO_RAW: u32 = 40;
        pub const V128_FROM_RAW: u32 = 41;
        pub const EH_THROW: u32 = 42;
        pub const EH_THROW_REF: u32 = 43;
        pub const EH_ALLOC_EXN_REF: u32 = 44;
        pub const REF_ABSOLUTIZE: u32 = 45;
        pub const WAIT32: u32 = 46;
        pub const WAIT64: u32 = 47;
        pub const NOTIFY: u32 = 48;
        pub const EH_MATCH: u32 = 49;
        pub const EH_PAYLOAD: u32 = 50;
        pub const EH_CLEAR: u32 = 51;
        pub const EH_RETHROW: u32 = 52;
        pub const EH_PENDING_EXN_REF: u32 = 53;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum RuntimeCallTargetKind {
    Immediate = 0,
    FrameSlot = 1,
}

impl TryFrom<u32> for RuntimeCallTargetKind {
    type Error = CodegenError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Immediate),
            1 => Ok(Self::FrameSlot),
            _ => Err(CodegenError::internal("runtime-call entry received unknown func_idx source kind")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum RuntimeCallTypeCheckKind {
    None = 0,
    CallRef = 1,
    IndirectCall = 2,
}

impl TryFrom<u32> for RuntimeCallTypeCheckKind {
    type Error = CodegenError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::CallRef),
            2 => Ok(Self::IndirectCall),
            _ => Err(CodegenError::internal("runtime-call entry received unknown type-check kind")),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RuntimeCallFrameRegion {
    pub base_slot: u16,
    pub slots: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RuntimeCallMeta {
    pub func_idx_source: u32,
    pub func_idx_source_kind: u32,
    pub expected_type_idx: u32,
    pub type_check_kind: u32,
    pub args: RuntimeCallFrameRegion,
    pub results: RuntimeCallFrameRegion,
}

impl RuntimeCallMeta {
    #[inline]
    pub fn target_kind(self) -> Result<RuntimeCallTargetKind, CodegenError> {
        self.func_idx_source_kind.try_into()
    }

    #[inline]
    pub fn type_check_kind(self) -> Result<RuntimeCallTypeCheckKind, CodegenError> {
        self.type_check_kind.try_into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerLenAbiLayout {
    pub base_offset: u32,
    pub len_offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionViewAbiLayout {
    pub kind_offset: u32,
    pub type_canon_offset: u32,
    pub local_target_offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalCallInfoAbiLayout {
    pub entry_offset: u32,
    pub total_frame_bytes_offset: u32,
    pub frame_prefix_slots_offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedCallTableViewAbiLayout {
    pub entry_base_offset: u32,
    pub len_offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedCallTableEntryAbiLayout {
    pub type_canon_offset: u32,
    pub local_target_offset: u32,
    pub entry_offset: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeContextAbiLayout {
    pub stack_end_offset: u32,
    pub mem0_base_offset: u32,
    pub mem0_size_offset: u32,
    pub memory_views_base_offset: u32,
    pub memory_views_len_offset: u32,
    pub table_views_base_offset: u32,
    pub table_views_len_offset: u32,
    pub function_views_base_offset: u32,
    pub function_views_len_offset: u32,
    pub self_absolute_base_offset: u32,
    pub self_absolute_count_offset: u32,
    pub local_call_infos_base_offset: u32,
    pub local_call_infos_len_offset: u32,
    pub fixed_call_table_views_base_offset: u32,
    pub fixed_call_table_views_len_offset: u32,
    pub type_canon_base_offset: u32,
    pub type_canon_len_offset: u32,
    pub globals_len_offset: u32,
    pub store_offset: u32,
    pub current_module_offset: u32,
    pub globals_ptrs_inline_offset: u32,
    pub size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRuntimeAbiLayout {
    pub gp_unit_bytes: u8,
    pub pointer_len_view: PointerLenAbiLayout,
    pub function_view: FunctionViewAbiLayout,
    pub local_call_info: LocalCallInfoAbiLayout,
    pub fixed_call_table_view: FixedCallTableViewAbiLayout,
    pub fixed_call_table_entry: FixedCallTableEntryAbiLayout,
    pub context: NativeContextAbiLayout,
    pub ref_value_stride: u32,
}

#[inline]
const fn align_up(value: u32, align: u32) -> u32 {
    value.div_ceil(align) * align
}

#[inline]
pub const fn pointer_len_abi_layout(gp_unit_bytes: u8) -> PointerLenAbiLayout {
    let ptr = gp_unit_bytes as u32;
    PointerLenAbiLayout { base_offset: 0, len_offset: ptr, stride: ptr * 2 }
}

#[inline]
pub const fn function_view_abi_layout() -> FunctionViewAbiLayout {
    FunctionViewAbiLayout { kind_offset: 0, type_canon_offset: 4, local_target_offset: 8, stride: 12 }
}

#[inline]
pub const fn local_call_info_abi_layout(gp_unit_bytes: u8) -> LocalCallInfoAbiLayout {
    match gp_unit_bytes {
        4 => LocalCallInfoAbiLayout { entry_offset: 0, total_frame_bytes_offset: 4, frame_prefix_slots_offset: 8, stride: 12 },
        8 => LocalCallInfoAbiLayout { entry_offset: 0, total_frame_bytes_offset: 8, frame_prefix_slots_offset: 16, stride: 24 },
        _ => panic!("unsupported GP unit size"),
    }
}

#[inline]
pub const fn fixed_call_table_view_abi_layout(gp_unit_bytes: u8) -> FixedCallTableViewAbiLayout {
    let ptr = gp_unit_bytes as u32;
    FixedCallTableViewAbiLayout { entry_base_offset: 0, len_offset: ptr, stride: ptr * 2 }
}

#[inline]
pub const fn fixed_call_table_entry_abi_layout() -> FixedCallTableEntryAbiLayout {
    FixedCallTableEntryAbiLayout { type_canon_offset: 0, local_target_offset: 4, entry_offset: 8, stride: 16 }
}

#[inline]
pub const fn native_runtime_abi_layout(gp_unit_bytes: u8) -> NativeRuntimeAbiLayout {
    native_runtime_abi_layout_with_globals_tail(gp_unit_bytes, 0)
}

#[inline]
pub const fn native_runtime_abi_layout_with_globals_tail(gp_unit_bytes: u8, globals_ptrs_inline_override: u32) -> NativeRuntimeAbiLayout {
    match gp_unit_bytes {
        4 | 8 => {}
        _ => panic!("unsupported GP unit size"),
    }
    let ptr = gp_unit_bytes as u32;
    let pointer_len_view = pointer_len_abi_layout(gp_unit_bytes);
    let function_view = function_view_abi_layout();
    let local_call_info = local_call_info_abi_layout(gp_unit_bytes);
    let fixed_call_table_view = fixed_call_table_view_abi_layout(gp_unit_bytes);
    let fixed_call_table_entry = fixed_call_table_entry_abi_layout();
    let stack_end_offset = 0;
    let mem0_base_offset = align_up(stack_end_offset + ptr, ptr);
    let mem0_size_offset = align_up(mem0_base_offset + ptr, 8);
    let memory_views_base_offset = mem0_size_offset + 8;
    let memory_views_len_offset = memory_views_base_offset + ptr;
    let table_views_base_offset = memory_views_len_offset + ptr;
    let table_views_len_offset = table_views_base_offset + ptr;
    let function_views_base_offset = table_views_len_offset + ptr;
    let function_views_len_offset = function_views_base_offset + ptr;
    let self_absolute_base_offset = function_views_len_offset + ptr;
    let self_absolute_count_offset = self_absolute_base_offset + ptr;
    let local_call_infos_base_offset = self_absolute_count_offset + ptr;
    let local_call_infos_len_offset = local_call_infos_base_offset + ptr;
    let fixed_call_table_views_base_offset = local_call_infos_len_offset + ptr;
    let fixed_call_table_views_len_offset = fixed_call_table_views_base_offset + ptr;
    let type_canon_base_offset = fixed_call_table_views_len_offset + ptr;
    let type_canon_len_offset = type_canon_base_offset + ptr;
    let globals_len_offset = type_canon_len_offset + ptr;
    let store_offset = globals_len_offset + ptr;
    let current_module_offset = store_offset + ptr;
    let default_tail = align_up(current_module_offset + ptr, 8);
    let globals_ptrs_inline_offset = if globals_ptrs_inline_override != 0 { globals_ptrs_inline_override } else { default_tail };
    let size = globals_ptrs_inline_offset;
    NativeRuntimeAbiLayout {
        gp_unit_bytes, pointer_len_view, function_view, local_call_info, fixed_call_table_view, fixed_call_table_entry,
        context: NativeContextAbiLayout {
            stack_end_offset, mem0_base_offset, mem0_size_offset, memory_views_base_offset, memory_views_len_offset,
            table_views_base_offset, table_views_len_offset, function_views_base_offset, function_views_len_offset,
            self_absolute_base_offset, self_absolute_count_offset, local_call_infos_base_offset, local_call_infos_len_offset,
            fixed_call_table_views_base_offset, fixed_call_table_views_len_offset, type_canon_base_offset, type_canon_len_offset,
            globals_len_offset, store_offset, current_module_offset, globals_ptrs_inline_offset, size,
        },
        ref_value_stride: ptr,
    }
}

pub mod ctx_offset {
    const LAYOUT_64: super::NativeContextAbiLayout = super::native_runtime_abi_layout(8).context;
    pub const STACK_END: u32 = LAYOUT_64.stack_end_offset;
    pub const MEM0_BASE: u32 = LAYOUT_64.mem0_base_offset;
    pub const MEM0_SIZE: u32 = LAYOUT_64.mem0_size_offset;
    pub const FUNCTION_VIEWS_LEN: u32 = LAYOUT_64.function_views_len_offset;
    pub const SELF_ABSOLUTE_BASE: u32 = LAYOUT_64.self_absolute_base_offset;
    pub const SELF_ABSOLUTE_COUNT: u32 = LAYOUT_64.self_absolute_count_offset;
    pub const TYPE_CANON_BASE: u32 = LAYOUT_64.type_canon_base_offset;
}

/// Pure read-only module metadata view passed into architecture codegen.
pub trait CodegenModuleView: core::fmt::Debug {
    fn target(&self) -> TargetSpec;

    fn backend(&self) -> BackendConfig {
        self.target().backend_config()
    }

    fn memory0_is64(&self) -> Option<bool> {
        self.target().memory0_is64()
    }

    fn memory0_is_shared(&self) -> Option<bool> {
        self.target().memory0_is_shared()
    }

    fn runtime_for(&self, id: MachineFuncId) -> Option<&MachineFunctionAbi>;

    /// Optional resolved pointer to a constant-pool entry (JIT fast-path).
    /// Pure AOT/cross-compile callers return None and rely on Relocation.
    fn const_ptr(&self, _id: MachineConstId) -> Option<*const u8> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TableDispatchMode {
    Generic,
    FixedLocalOnly {
        len: u32,
    },
    Cached,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SelfAbsoluteFunctionRange {
    pub base: usize,
    pub count: usize,
}
