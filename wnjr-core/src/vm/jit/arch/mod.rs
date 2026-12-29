//! Thin host-JIT bridge over `codegen_core::arch`.
//!
//! All ISA backends (x86_64, arm64, riscv64), instruction encoding, and
//! machine-code emission live solely in `codegen-core`. This module only
//! provides the host-target `TargetSpec`, runtime host-symbol resolution,
//! `CodeBuffer` linking, and the native eval entry point.

use crate::collections;
use tracked_alloc::sync::Arc;

use crate::{
    error::WasmError,
    module::{entities::FunctionSpec, type_defs::FunctionType},
    vm::{
        jit::backend::BackendConfig,
        jit::entities::ModuleInst,
        jit::machine::machine_ir::{MachineFuncId, MachineFunction},
        jit::runtime::{
            code::{CodegenModuleView, CompiledNativeModule, NativeCode, NativeRootEntry},
            code_buf::CodeBuffer,
            StoreAccess,
        },
        value::Value,
    },
};

pub(crate) use codegen_core::arch::common;
#[cfg(debug_assertions)]
use codegen_core::arch::common::types::DebugRegion;
use codegen_core::arch::common::types::{FunctionArtifact, HostSymbol};

mod eval;
#[cfg(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "riscv64"
))]
mod shared_64;

/// Return the host `TargetSpec` for Wasm JIT compilation.
#[inline]
pub(crate) const fn host_wasm_target(
    memory0_is64: Option<bool>,
    memory0_is_shared: Option<bool>,
) -> codegen_core::TargetSpec {
    #[cfg(target_arch = "x86_64")]
    let arch = codegen_core::TargetArch::X86_64;
    #[cfg(target_arch = "aarch64")]
    let arch = codegen_core::TargetArch::AArch64;
    #[cfg(target_arch = "riscv64")]
    let arch = codegen_core::TargetArch::Riscv64;

    #[cfg(target_os = "macos")]
    let os = codegen_core::TargetOs::Darwin;
    #[cfg(target_os = "ios")]
    let os = codegen_core::TargetOs::Ios;
    #[cfg(target_os = "windows")]
    let os = codegen_core::TargetOs::Windows;
    #[cfg(target_os = "none")]
    let os = codegen_core::TargetOs::None;
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "none"
    )))]
    let os = codegen_core::TargetOs::Linux;

    let use_guard_pages = cfg!(any(target_arch = "aarch64", target_arch = "x86_64"))
        && !cfg!(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "none"
        ));

    codegen_core::TargetSpec::wasm_jit(
        arch,
        os,
        match memory0_is64 {
            Some(v) => v,
            None => false,
        },
        match memory0_is_shared {
            Some(v) => v,
            None => false,
        },
        use_guard_pages,
    )
}

#[inline]
pub(crate) fn backend_config() -> BackendConfig {
    let mut config = host_wasm_target(None, None).backend_config();
    config.globals_tail_offset =
        core::mem::size_of::<super::runtime::context::NativeContext>() as u32;
    config
}

#[inline]
pub const fn active_native_backend_name() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
    #[cfg(target_arch = "riscv64")]
    {
        "riscv64"
    }
    #[cfg(target_arch = "x86_64")]
    {
        "x86_64"
    }
}

extern "C" {
    fn memset(dest: *mut core::ffi::c_void, value: i32, len: usize) -> *mut core::ffi::c_void;
    fn memmove(
        dest: *mut core::ffi::c_void,
        src: *const core::ffi::c_void,
        len: usize,
    ) -> *mut core::ffi::c_void;
}

/// Resolve a `codegen_core` runtime helper `HostSymbol` to its in-process address.
/// Resolve a `codegen_core::RuntimeHelperKind` to its in-process address.
pub(crate) fn resolve_runtime_helper(helper: codegen_core::RuntimeHelperKind) -> u64 {
    use codegen_core::RuntimeHelperKind as H;
    match helper {
        H::RaiseTrap | H::BoundsTrap => resolve_host_symbol(HostSymbol::RaiseTrap),
        H::RuntimeCallEntry => resolve_host_symbol(HostSymbol::RuntimeCallEntry),
        H::PreservedEntry => resolve_host_symbol(HostSymbol::PreservedEntry),
        H::MemoryFillEntry => resolve_host_symbol(HostSymbol::MemoryFillEntry),
        H::MemoryCopyEntry => resolve_host_symbol(HostSymbol::MemoryCopyEntry),
        H::Memset => resolve_host_symbol(HostSymbol::Memset),
        H::Memmove => resolve_host_symbol(HostSymbol::Memmove),
    }
}

pub(crate) fn resolve_host_symbol(symbol: HostSymbol) -> u64 {
    match symbol {
        HostSymbol::RaiseTrap => {
            crate::vm::jit::runtime::trap::raise_trap as *const () as usize as u64
        }
        HostSymbol::RuntimeCallEntry => {
            crate::vm::jit::runtime::runtime_call::call_runtime_entry_ptr() as usize as u64
        }
        HostSymbol::PreservedEntry => {
            crate::vm::jit::runtime::preserved::preserved_entry as *const () as usize as u64
        }
        #[cfg(target_arch = "aarch64")]
        HostSymbol::MemoryFillEntry => {
            crate::vm::jit::runtime::preserved::memory_fill_entry as *const () as usize as u64
        }
        #[cfg(not(target_arch = "aarch64"))]
        HostSymbol::MemoryFillEntry => 0,
        #[cfg(target_arch = "aarch64")]
        HostSymbol::MemoryCopyEntry => {
            crate::vm::jit::runtime::preserved::memory_copy_entry as *const () as usize as u64
        }
        #[cfg(not(target_arch = "aarch64"))]
        HostSymbol::MemoryCopyEntry => 0,
        HostSymbol::Memset => memset as *const () as usize as u64,
        HostSymbol::Memmove => memmove as *const () as usize as u64,
    }
}

pub(crate) struct CompiledArchEntry {
    pub entry: NativeRootEntry,
    pub text_len: usize,
    #[cfg(debug_assertions)]
    pub debug_regions: collections::Vec<DebugRegion>,
}

pub(crate) fn dispatch_compile_module(
    module: &ModuleInst,
    compiled: &Arc<CompiledNativeModule>,
) -> Result<collections::Vec<Option<CompiledArchEntry>>, WasmError> {
    shared_64::compile_module_64(module, compiled)
}

pub(crate) fn dispatch_compile_function_into_buffer(
    compiled: &dyn CodegenModuleView,
    function: &MachineFunction,
    _executable: &mut CodeBuffer,
) -> Result<FunctionArtifact, WasmError> {
    Ok(codegen_core::arch::compile_function(compiled, function)?)
}

#[cfg(not(target_os = "none"))]
pub(crate) fn dispatch_compile_function(
    compiled: &dyn CodegenModuleView,
    function: &MachineFunction,
) -> Result<FunctionArtifact, WasmError> {
    Ok(codegen_core::arch::compile_function(compiled, function)?)
}

pub(crate) fn dispatch_compile_template_function_into_buffer(
    compiled: &dyn CodegenModuleView,
    spec: &FunctionSpec,
    func_id: MachineFuncId,
    _executable: &mut CodeBuffer,
    has_memory: bool,
) -> Result<FunctionArtifact, WasmError> {
    #[cfg(target_arch = "aarch64")]
    {
        crate::vm::jit::template::compile_template_for_backend::<
            codegen_core::arch::arm64::backend::Arm64Backend,
        >(compiled, spec, func_id, has_memory)
    }
    #[cfg(target_arch = "x86_64")]
    {
        crate::vm::jit::template::compile_template_for_backend::<
            codegen_core::arch::x86_64::backend::X86_64Backend,
        >(compiled, spec, func_id, has_memory)
    }
    #[cfg(target_arch = "riscv64")]
    {
        crate::vm::jit::template::compile_template_for_backend::<
            codegen_core::arch::riscv64::backend::Riscv64Backend,
        >(compiled, spec, func_id, has_memory)
    }
}

pub(crate) fn dispatch_emit_nop_padding(buf: &mut CodeBuffer, bytes: usize) {
    let mut pad = collections::Vec::with_capacity(bytes);
    codegen_core::arch::emit_nop_padding_for(host_wasm_target(None, None).arch, &mut pad, bytes);
    buf.emit_bytes(&pad);
}

#[inline]
pub(crate) fn dispatch_eval(
    access: &mut StoreAccess<'_>,
    local_index: u32,
    func_type: &FunctionType,
    code: &NativeCode,
    args: &[Value],
) -> Result<collections::Vec<Value>, WasmError> {
    eval::eval(
        access,
        local_index,
        func_type,
        code,
        args,
        active_native_backend_name(),
    )
}
