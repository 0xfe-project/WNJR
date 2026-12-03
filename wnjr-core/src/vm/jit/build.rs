use crate::collections;
use tracked_alloc::sync::Arc;
use tracked_alloc::{phase_span, phase_span_with_function};

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::module::entities::FunctionSpec;

/// Minimal native stats surface for CLI/debug output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitStatsSnapshot {
    pub groups: usize,
    pub ssa_ops: usize,
    pub mir_ops: usize,
    pub bytes_emitted: usize,
    pub groups_skipped: usize,
    pub ops_skipped: usize,
    /// Number of times the module compilation pipeline has run. Incremented
    /// once per instantiation in the current implementation; with code sharing,
    /// worker instances should see zero additional compiles.
    pub compiles: usize,
}

static STATS_GROUPS: AtomicUsize = AtomicUsize::new(0);
static STATS_SSA_OPS: AtomicUsize = AtomicUsize::new(0);
static STATS_MIR_OPS: AtomicUsize = AtomicUsize::new(0);
static STATS_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Counts the number of times compile_full_functions_parallel or
/// finish_native_compile_streaming has been called. Used to verify that worker
/// instances do not recompile the module.
static COMPILE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Increment the compile counter. Called once per module compilation.
pub(crate) fn bump_compile_count() {
    COMPILE_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Read the current compile count. Used in tests to assert zero recompiles.
#[cfg(test)]
pub(crate) fn compile_count() -> usize {
    COMPILE_COUNT.load(Ordering::Relaxed)
}

pub(crate) fn set_native_stats(
    groups: usize,
    ssa_ops: usize,
    mir_ops: usize,
    bytes_emitted: usize,
) {
    STATS_GROUPS.store(groups, Ordering::Relaxed);
    STATS_SSA_OPS.store(ssa_ops, Ordering::Relaxed);
    STATS_MIR_OPS.store(mir_ops, Ordering::Relaxed);
    STATS_BYTES.store(bytes_emitted, Ordering::Relaxed);
}

#[inline]
pub fn jit_stats_snapshot() -> JitStatsSnapshot {
    JitStatsSnapshot {
        groups: STATS_GROUPS.load(Ordering::Relaxed),
        ssa_ops: STATS_SSA_OPS.load(Ordering::Relaxed),
        mir_ops: STATS_MIR_OPS.load(Ordering::Relaxed),
        bytes_emitted: STATS_BYTES.load(Ordering::Relaxed),
        groups_skipped: 0,
        ops_skipped: 0,
        compiles: COMPILE_COUNT.load(Ordering::Relaxed),
    }
}

#[cfg(debug_assertions)]
use crate::vm::jit::debug::ir_dump;
use crate::vm::jit::entities::TableDispatchMode;
use crate::vm::{jit::backend::BackendConfig, jit::entities::ModuleInst};
use crate::{
    error::WasmError,
    vm::{
        jit::arch,
        jit::arch::common::{
            helpers::page_align_function,
            types::{DirectCallPatch, DirectCallPatchSite, FunctionArtifact},
        },
        jit::instance::JitInstance,
        jit::machine::{
            derive_param_locs_from_types, derive_return_abi,
            lower_module_with_table_dispatch_modes,
            lower_single_function_with_table_dispatch_modes,
            machine_ir::{
                MachineFrameRegion, MachineFuncId, MachineFunctionAbi, MachineModuleAbi,
                MachineParamLoc, MachineReturnAbi,
            },
            optimize_function, optimize_module, ConstPoolBuilder, LowerFunctionInput,
            LowerModuleInput, LoweredMachineModule,
        },
        jit::middle::{
            frame::{plan_frame_layout, FrameLayoutPlan, FrameSlot, FrameSpan},
            prepare_function, ModuleFacts, PrepareInput,
        },
        jit::runtime::{
            code::{
                AlignedConstData, CodegenModuleView, CompiledNativeModule, NativeCode,
                NativeCodeCache, NativeRootEntry,
            },
            code_buf::CodeBuffer,
            dispatch_view::{
                NativeLocalCallInfo32, NativeLocalCallInfo64, SelfAbsoluteFunctionRange,
            },
        },
        jit::template,
        jit::wasm::{context::CompileContext, decode, semantic_ir::SemanticProgram},
    },
};

#[cfg(not(target_os = "none"))]
use crate::vm::jit::arch::common::types::LocalPtrPatch;

const COMPILE_EXPANSION_FACTOR: u32 = 160;
const OVER_BUDGET_TEMPLATE_UNSUPPORTED: &str =
    "function exceeds compiler RAM budget and is not supported by template jit";

#[inline]
fn full_optimization_for_bytecode_size(budget: u32, bytecode_size: usize) -> bool {
    if budget == u32::MAX {
        return true;
    }
    let Ok(bytecode_size) = u32::try_from(bytecode_size) else {
        return false;
    };
    bytecode_size
        .checked_mul(COMPILE_EXPANSION_FACTOR)
        .map(|estimated| estimated <= budget)
        .unwrap_or(false)
}

#[inline]
fn over_budget_template_unsupported() -> WasmError {
    WasmError::exhaustion(OVER_BUDGET_TEMPLATE_UNSUPPORTED)
}

fn decode_function_semantic(
    module: &ModuleInst,
    store: &JitInstance,
    spec: &FunctionSpec,
    backend: BackendConfig,
) -> Result<SemanticProgram, WasmError> {
    let mut semantic = decode_function_semantic_raw(module, store, spec)?;
    // The bounded-memory template decision is priced from the original body.
    // Keep that input unchanged with a finite budget. The inliner's footprint
    // model covers single-word scalar GP lowering only: 32-bit MCU backends
    // (including configurations with an unlimited compiler budget) retain
    // their ordinary function boundaries and pair-lowering costs.
    if module.config().get_compiler_ram_budget_bytes() == u32::MAX
        && backend.gp_unit_bytes == 8
        && spec.code().len() <= 256
    {
        crate::vm::jit::wasm::inline::inline_small_calls(
            &mut semantic,
            backend.call_scratch_slots,
            |callee| {
                let spec = module.functions.get(callee as usize)?.spec()?;
                // Avoid decoding large callees just to reject their expansion.
                if spec.code().len() > 128
                    || spec.locals().len() + spec.func_type().params().len() > 8
                {
                    return None;
                }
                decode_function_semantic_raw(module, store, spec).ok()
            },
        );
    }
    Ok(semantic)
}

fn decode_function_semantic_raw(
    module: &ModuleInst,
    store: &JitInstance,
    spec: &FunctionSpec,
) -> Result<SemanticProgram, WasmError> {
    let params = spec.func_type().params().len() as u16;
    let local_count = params.saturating_add(spec.locals().len() as u16);
    let results = spec.func_type().results().len() as u16;
    let mut local_types = collections::Vec::with_capacity(local_count as usize);
    local_types.extend_from_slice(spec.func_type().params());
    local_types.extend_from_slice(spec.locals());
    decode::decode_to_semantic_ir(
        spec.code(),
        CompileContext::with_value_types(
            &module.types,
            store,
            params,
            local_count,
            results,
            &local_types,
            spec.func_type().results(),
        ),
    )
    .map_err(|_err| WasmError::internal("native decode failed for function"))
}

#[derive(Clone, Debug)]
struct FunctionStaticSummary {
    id: MachineFuncId,
    frame: FrameLayoutPlan,
    param_locs: collections::Vec<MachineParamLoc>,
    result_count: u16,
    return_abi: MachineReturnAbi,
}

impl FunctionStaticSummary {
    fn abi(self) -> MachineFunctionAbi {
        let return_results = frame_return_results(self.frame, self.result_count);
        MachineFunctionAbi {
            id: self.id,
            param_locs: self.param_locs,
            frame_prefix_slots: self.frame.frame_prefix_size,
            total_frame_slots: self.frame.total_slots(),
            helper_scratch: self.frame.call_scratch.map(frame_span_region),
            return_results,
            return_abi: self.return_abi,
            init_locals: collections::Vec::new(),
        }
    }
}

fn frame_return_results(frame: FrameLayoutPlan, result_count: u16) -> Option<MachineFrameRegion> {
    (result_count > 0).then(|| frame_span_region(frame.return_results(result_count)))
}

fn frame_return_abi(return_results: Option<MachineFrameRegion>) -> MachineReturnAbi {
    return_results
        .map(|results| MachineReturnAbi::FrameFallback { results })
        .unwrap_or(MachineReturnAbi::None)
}

#[derive(Clone, Debug)]
struct FunctionEmitSummary {
    entry: NativeRootEntry,
    internal_entry_addr: usize,
    text_len: usize,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    body_local_error_addr: usize,
    #[cfg(debug_assertions)]
    debug_regions: collections::Vec<crate::vm::jit::arch::common::types::DebugRegion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingPatch {
    function_base: usize,
    patch: DirectCallPatch,
}

#[derive(Debug)]
struct StreamingCompiledModule {
    backend: BackendConfig,
    abi: MachineModuleAbi,
    aligned_consts: collections::Vec<AlignedConstData>,
}

impl StreamingCompiledModule {
    fn new(backend: BackendConfig, abi: MachineModuleAbi) -> Self {
        Self {
            backend,
            abi,
            aligned_consts: collections::Vec::new(),
        }
    }

    fn sync_consts(&mut self, const_pool: &ConstPoolBuilder) -> Result<(), WasmError> {
        while self.aligned_consts.len() < const_pool.records().len() {
            let record = const_pool
                .records()
                .get(self.aligned_consts.len())
                .ok_or_else(|| WasmError::internal("const pool record is out of range"))?;
            self.aligned_consts.push(AlignedConstData::new(record)?);
        }
        Ok(())
    }

    fn finish(self) -> CompiledNativeModule {
        CompiledNativeModule::from_streamed(self.backend, self.abi, self.aligned_consts)
    }

    #[cfg(not(target_os = "none"))]
    fn take_aligned_consts(&mut self) -> collections::Vec<AlignedConstData> {
        core::mem::take(&mut self.aligned_consts)
    }
}

impl CodegenModuleView for StreamingCompiledModule {
    fn backend(&self) -> BackendConfig {
        self.backend
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn memory0_is64(&self) -> Option<bool> {
        self.abi.memory0_is64
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    fn memory0_is_shared(&self) -> Option<bool> {
        self.abi.memory0_shared
    }

    fn runtime_for(&self, id: MachineFuncId) -> Option<&MachineFunctionAbi> {
        self.abi.functions.get(id.0 as usize)
    }

    fn const_ptr(
        &self,
        id: crate::vm::jit::machine::machine_ir::MachineConstId,
    ) -> Option<*const u8> {
        self.aligned_consts
            .get(id.0 as usize)
            .map(AlignedConstData::as_ptr)
    }
}

#[cfg(not(target_os = "none"))]
#[derive(Debug)]
// `FunctionArtifact` itself is not `Send`: its emitter can point into a shared
// `CodeBuffer`. Workers convert only owned emitters into this pointer-free form
// before crossing the result channel.
struct OwnedFunctionArtifact {
    text: collections::Vec<u8>,
    local_ptr_patches: collections::Vec<LocalPtrPatch>,
    direct_call_patches: collections::Vec<DirectCallPatch>,
    const_pool_patches: collections::Vec<crate::vm::jit::arch::common::types::ConstPoolPatch>,
    host_symbol_patches: collections::Vec<crate::vm::jit::arch::common::types::HostSymbolPatch>,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    body_local_error_offset: usize,
    internal_entry_offset: usize,
    #[cfg(debug_assertions)]
    debug_regions: collections::Vec<crate::vm::jit::arch::common::types::DebugRegion>,
}

#[cfg(not(target_os = "none"))]
impl OwnedFunctionArtifact {
    fn from_artifact(artifact: FunctionArtifact) -> Self {
        Self {
            text: artifact.text.finish(),
            local_ptr_patches: artifact.local_ptr_patches,
            direct_call_patches: artifact.direct_call_patches,
            const_pool_patches: artifact.const_pool_patches,
            host_symbol_patches: artifact.host_symbol_patches,
            #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
            body_local_error_offset: artifact.body_local_error_offset,
            internal_entry_offset: artifact.internal_entry_offset,
            #[cfg(debug_assertions)]
            debug_regions: artifact.debug_regions,
        }
    }

    fn into_artifact(self) -> FunctionArtifact {
        FunctionArtifact {
            text: crate::vm::jit::arch::common::text_emitter::TextEmitter::from_owned(self.text),
            local_ptr_patches: self.local_ptr_patches,
            direct_call_patches: self.direct_call_patches,
            const_pool_patches: self.const_pool_patches,
            host_symbol_patches: self.host_symbol_patches,
            #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
            body_local_error_offset: self.body_local_error_offset,
            internal_entry_offset: self.internal_entry_offset,
            #[cfg(debug_assertions)]
            debug_regions: self.debug_regions,
        }
    }
}

#[cfg(not(target_os = "none"))]
struct ParallelCompileJob {
    func_idx: usize,
    func_id: MachineFuncId,
    result_count: u16,
    semantic: SemanticProgram,
}

#[cfg(not(target_os = "none"))]
struct ParallelCompiledFunction {
    artifact: OwnedFunctionArtifact,
    abi: MachineFunctionAbi,
    ssa_ops: usize,
    mir_ops: usize,
}

#[cfg(not(target_os = "none"))]
enum ParallelCompileMessage {
    Function {
        func_idx: usize,
        result: Result<ParallelCompiledFunction, WasmError>,
    },
    Consts(collections::Vec<AlignedConstData>),
}

#[inline]
fn frame_span_region(span: FrameSpan) -> MachineFrameRegion {
    MachineFrameRegion {
        base_slot: span.start.0,
        slots: span.count,
    }
}

/// Patch a call target into the code buffer using this ISA's address encoding.
fn patch_code_buffer_word(
    executable: &mut crate::vm::jit::runtime::code_buf::CodeBuffer,
    code_offset: usize,
    value: usize,
) {
    #[cfg(any(
        target_arch = "aarch64",
        target_arch = "riscv64",
        target_arch = "x86_64"
    ))]
    {
        executable.patch_u64(code_offset, value as u64);
    }
    #[cfg(any())]
    {
        crate::vm::jit::arch::arm32::compile::patch_movw_movt_code_buffer(
            executable,
            code_offset,
            value as u32,
        );
    }
}

fn patch_direct_call_code_buffer(
    executable: &mut crate::vm::jit::runtime::code_buf::CodeBuffer,
    function_base: usize,
    patch: &DirectCallPatch,
    callee_addr: usize,
) -> Result<(), WasmError> {
    match patch.site {
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        DirectCallPatchSite::AddressLiteral { offset } => {
            let code_offset = function_base
                .checked_add(offset)
                .ok_or_else(|| WasmError::internal("direct-call patch offset overflow"))?;
            patch_code_buffer_word(executable, code_offset, callee_addr);
            Ok(())
        }
        #[cfg(target_arch = "x86_64")]
        DirectCallPatchSite::X64Rel32 { rel32_offset } => {
            let code_offset = function_base
                .checked_add(rel32_offset)
                .ok_or_else(|| WasmError::internal("direct-call patch offset overflow"))?;
            let next_inst_addr = (executable.as_ptr() as usize)
                .checked_add(code_offset)
                .and_then(|addr| addr.checked_add(4))
                .ok_or_else(|| WasmError::internal("direct-call patch address overflow"))?;
            let rel = (callee_addr as i64) - (next_inst_addr as i64);
            let rel32 = i32::try_from(rel).map_err(|_| {
                WasmError::internal("x86_64 direct-call target is out of rel32 range")
            })?;
            executable.patch_u32(code_offset, rel32 as u32);
            Ok(())
        }
        #[cfg(target_arch = "aarch64")]
        DirectCallPatchSite::Arm64Bl {
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
        } => patch_arm64_direct_branch_code_buffer(
            executable,
            function_base,
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
            callee_addr,
            true,
        ),
        #[cfg(target_arch = "aarch64")]
        DirectCallPatchSite::Arm64B {
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
        } => patch_arm64_direct_branch_code_buffer(
            executable,
            function_base,
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
            callee_addr,
            false,
        ),
    }
}

#[cfg(target_arch = "aarch64")]
fn patch_arm64_direct_branch_code_buffer(
    executable: &mut crate::vm::jit::runtime::code_buf::CodeBuffer,
    function_base: usize,
    inst_offset: usize,
    fallback_veneer_offset: usize,
    fallback_literal_offset: usize,
    callee_addr: usize,
    link: bool,
) -> Result<(), WasmError> {
    let fallback_literal_code_offset = function_base
        .checked_add(fallback_literal_offset)
        .ok_or_else(|| WasmError::internal("arm64 fallback literal offset overflow"))?;
    executable.patch_u64(fallback_literal_code_offset, callee_addr as u64);

    let inst_code_offset = function_base
        .checked_add(inst_offset)
        .ok_or_else(|| WasmError::internal("arm64 direct branch offset overflow"))?;
    let inst_addr = unsafe { executable.as_ptr().add(inst_code_offset) } as usize;
    let fallback_code_offset = function_base
        .checked_add(fallback_veneer_offset)
        .ok_or_else(|| WasmError::internal("arm64 fallback veneer offset overflow"))?;
    let fallback_addr = unsafe { executable.as_ptr().add(fallback_code_offset) } as usize;
    let target = if arm64_branch_delta_words(inst_addr, callee_addr).is_ok() {
        callee_addr
    } else {
        fallback_addr
    };
    let delta_words = arm64_branch_delta_words(inst_addr, target)?;
    let encoded = if link {
        arch::arm64::enc::bl(delta_words)
    } else {
        arch::arm64::enc::b(delta_words)
    };
    executable.patch_u32(inst_code_offset, encoded);
    Ok(())
}

#[cfg(target_arch = "aarch64")]
fn arm64_branch_delta_words(from_addr: usize, to_addr: usize) -> Result<i32, WasmError> {
    let delta_bytes = to_addr as isize - from_addr as isize;
    if delta_bytes & 0b11 != 0 {
        return Err(WasmError::internal(
            "arm64 direct branch target is unaligned",
        ));
    }
    let delta_words = delta_bytes / 4;
    const IMM26_WORD_MIN: isize = -(1 << 25);
    const IMM26_WORD_MAX: isize = (1 << 25) - 1;
    if !(IMM26_WORD_MIN..=IMM26_WORD_MAX).contains(&delta_words) {
        return Err(WasmError::internal(
            "arm64 direct-call veneer is out of range",
        ));
    }
    Ok(delta_words as i32)
}

fn build_static_summaries(
    module: &ModuleInst,
    store: &JitInstance,
    backend: BackendConfig,
) -> Result<(MachineModuleAbi, collections::Vec<bool>), WasmError> {
    let mut abi = MachineModuleAbi {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        memory0_is64: module.memories.first().map(|memory| memory.limits.is64),
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        memory0_shared: module
            .memories
            .first()
            .map(|memory| memory.has_guard_pages()),
        functions: (0..module.functions.len())
            .map(|index| MachineFunctionAbi {
                id: MachineFuncId(index as u32),
                ..MachineFunctionAbi::default()
            })
            .collect(),
    };
    let mut is_local_func = collections::vec![false; module.functions.len()];
    for (func_idx, func) in module.functions.iter().enumerate() {
        let Some(spec) = func.spec() else {
            continue;
        };
        let template_requested = !full_optimization_for_bytecode_size(
            module.config().get_compiler_ram_budget_bytes(),
            spec.code().len(),
        );
        if template_requested {
            let template_scan_phase =
                phase_span_with_function("template_scan", Some(func_idx as u32));
            match template::scan_function(backend, spec, !module.memories.is_empty()) {
                Ok(scan) => {
                    let frame = plan_frame_layout(
                        scan.local_count,
                        scan.max_stack_height,
                        backend.call_scratch_slots,
                    );
                    let return_results = frame_return_results(frame, scan.result_count);
                    let summary = FunctionStaticSummary {
                        id: MachineFuncId(func_idx as u32),
                        frame,
                        // Streaming template bodies read parameters from
                        // canonical frame slots, without SSA entry bindings.
                        // Both public stubs and local callers must populate
                        // those slots instead of sending register arguments.
                        param_locs: (0..spec.func_type().params().len())
                            .map(|index| MachineParamLoc::Frame {
                                param_index: index as u16,
                                slot: FrameSlot(index as u16),
                            })
                            .collect(),
                        result_count: scan.result_count,
                        return_abi: frame_return_abi(return_results),
                    };
                    abi.functions[func_idx] = summary.abi();
                    is_local_func[func_idx] = true;
                    drop(template_scan_phase);
                    continue;
                }
                Err(err) if template::is_template_unsupported(&err) => {
                    drop(template_scan_phase);
                    return Err(over_budget_template_unsupported());
                }
                Err(err) => return Err(err),
            }
        }
        let sem_scan_function_phase = phase_span_with_function("sem_scan", Some(func_idx as u32));
        let semantic = decode_function_semantic(module, store, spec, backend)?;
        let frame = plan_frame_layout(
            semantic.local_count,
            semantic.max_stack_height,
            backend.call_scratch_slots,
        );
        let result_count = spec.func_type().results().len() as u16;
        let return_results = frame_return_results(frame, result_count);
        let summary = FunctionStaticSummary {
            id: MachineFuncId(func_idx as u32),
            frame,
            param_locs: derive_param_locs_from_types(spec.func_type().params(), backend),
            result_count,
            return_abi: derive_return_abi(spec.func_type().results(), return_results, backend),
        };
        abi.functions[func_idx] = summary.abi();
        is_local_func[func_idx] = true;
        drop(sem_scan_function_phase);
    }
    Ok((abi, is_local_func))
}

fn emit_function_info_bytes(
    backend: BackendConfig,
    abi: &MachineModuleAbi,
    emitted: &[Option<FunctionEmitSummary>],
) -> collections::Vec<u8> {
    if backend.gp_unit_bytes == 8 {
        let mut bytes = collections::Vec::with_capacity(
            abi.functions.len() * core::mem::size_of::<NativeLocalCallInfo64>(),
        );
        for (func_idx, runtime) in abi.functions.iter().enumerate() {
            let info = NativeLocalCallInfo64 {
                entry: emitted
                    .get(func_idx)
                    .and_then(|slot| {
                        slot.as_ref()
                            .map(|summary| summary.internal_entry_addr as u64)
                    })
                    .unwrap_or(0),
                total_frame_bytes: u64::from(runtime.total_frame_slots) * 8,
                frame_prefix_slots: u64::from(runtime.frame_prefix_slots),
            };
            bytes.extend_from_slice(&info.entry.to_le_bytes());
            bytes.extend_from_slice(&info.total_frame_bytes.to_le_bytes());
            bytes.extend_from_slice(&info.frame_prefix_slots.to_le_bytes());
        }
        return bytes;
    }

    let mut bytes = collections::Vec::with_capacity(
        abi.functions.len() * core::mem::size_of::<NativeLocalCallInfo32>(),
    );
    for (func_idx, runtime) in abi.functions.iter().enumerate() {
        let info = NativeLocalCallInfo32 {
            entry: emitted
                .get(func_idx)
                .and_then(|slot| {
                    slot.as_ref()
                        .map(|summary| summary.internal_entry_addr as u32)
                })
                .unwrap_or(0),
            total_frame_bytes: u32::from(runtime.total_frame_slots) * 8,
            frame_prefix_slots: u32::from(runtime.frame_prefix_slots),
        };
        bytes.extend_from_slice(&info.entry.to_le_bytes());
        bytes.extend_from_slice(&info.total_frame_bytes.to_le_bytes());
        bytes.extend_from_slice(&info.frame_prefix_slots.to_le_bytes());
    }
    bytes
}

#[cfg(not(target_os = "none"))]
fn parallel_eager_worker_count(module: &ModuleInst) -> usize {
    const MIN_PARALLEL_FUNCTIONS: usize = 128;
    #[cfg(not(target_pointer_width = "32"))]
    const MAX_MACHINE_WORKERS: usize = 8;

    // Read the explicit policy before inspecting the module or probing the
    // host. Besides forcing the serial pipeline, this keeps benchmark runs
    // independent of CPU-count and cgroup detection.
    if !module.config().get_parallel_compilation() {
        return 0;
    }

    let local_functions = module
        .functions
        .iter()
        .filter_map(|function| function.spec())
        .count();
    // Keep the low-RAM/template path strictly streaming. The parallel path is
    // still eager, but retains owned text until every local function has been
    // compiled and the deterministic serial linker can publish the module.
    if local_functions < MIN_PARALLEL_FUNCTIONS
        || module
            .functions
            .iter()
            .filter_map(|function| function.spec())
            .any(|spec| {
                !full_optimization_for_bytecode_size(
                    module.config().get_compiler_ram_budget_bytes(),
                    spec.code().len(),
                )
            })
    {
        return 0;
    }

    // Rust's Linux available_parallelism cgroup probe currently faults inside
    // a riscv32 userspace process under QEMU before it can return a count. The
    // serial path remains fully eager and is also the appropriate footprint
    // policy for hosted 32-bit targets.
    #[cfg(target_pointer_width = "32")]
    {
        0
    }
    #[cfg(not(target_pointer_width = "32"))]
    {
        std::thread::available_parallelism()
            .map(|parallelism| parallelism.get().saturating_sub(1).min(MAX_MACHINE_WORKERS))
            .unwrap_or(0)
    }
}

#[cfg(not(target_os = "none"))]
fn compile_semantic_function_owned(
    backend: BackendConfig,
    job: ParallelCompileJob,
    compiled_view: &mut StreamingCompiledModule,
    const_pool: &mut ConstPoolBuilder,
    is_local_func: &[bool],
    table_dispatch_modes: &[TableDispatchMode],
    self_absolute_range: SelfAbsoluteFunctionRange,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_guard_pages: bool,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_stack_guard_pages: bool,
) -> Result<ParallelCompiledFunction, WasmError> {
    let ParallelCompileJob {
        func_idx,
        func_id,
        result_count,
        semantic,
    } = job;
    let ssa_lower_function_phase = phase_span_with_function("ssa_lower", Some(func_idx as u32));
    let prepared = prepare_function(
        PrepareInput {
            config: backend,
            function_index: Some(func_idx as u32),
        },
        ModuleFacts { is_local_func },
        semantic,
    )?;
    drop(ssa_lower_function_phase);
    let ssa_ops = prepared
        .ssa
        .blocks
        .iter()
        .map(|block| block.ops.len())
        .sum();

    let machine_lower_phase = phase_span_with_function("machine_lower_func", Some(func_idx as u32));
    let (mut machine, abi) = lower_single_function_with_table_dispatch_modes(
        backend,
        LowerFunctionInput {
            id: func_id,
            frame: prepared.frame,
            ssa: prepared.ssa,
            result_count,
        },
        &mut compiled_view.abi.functions,
        is_local_func,
        table_dispatch_modes,
        self_absolute_range,
        const_pool,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        use_guard_pages,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        use_stack_guard_pages,
    )?;
    optimize_function(&mut machine, backend);
    if backend.is_32bit_gp_target() {
        machine
            .program
            .validate_32bit_gp_target(backend.first_fp_reg(), backend)?;
    }
    let mir_ops = machine
        .program
        .blocks
        .iter()
        .map(|block| block.ops.len())
        .sum();
    drop(machine_lower_phase);

    compiled_view.sync_consts(const_pool)?;
    let arch_lower_function_phase =
        phase_span_with_function("arch_lower_func", Some(func_idx as u32));
    let artifact = arch::dispatch_compile_function(compiled_view, &machine)?;
    drop(arch_lower_function_phase);

    Ok(ParallelCompiledFunction {
        artifact: OwnedFunctionArtifact::from_artifact(artifact),
        abi,
        ssa_ops,
        mir_ops,
    })
}

#[cfg(not(target_os = "none"))]
fn compile_full_functions_parallel(
    backend: BackendConfig,
    module: &ModuleInst,
    store: &JitInstance,
    abi: &MachineModuleAbi,
    is_local_func: &[bool],
    self_absolute_range: SelfAbsoluteFunctionRange,
    worker_count: usize,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_guard_pages: bool,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_stack_guard_pages: bool,
) -> Result<
    (
        collections::Vec<Option<ParallelCompiledFunction>>,
        collections::Vec<collections::Vec<AlignedConstData>>,
    ),
    WasmError,
> {
    use std::sync::{mpsc, Arc, Mutex};

    let expected_functions = module
        .functions
        .iter()
        .filter(|function| function.spec().is_some())
        .count();
    let queue_depth = worker_count.max(1);
    let (job_tx, job_rx) = mpsc::sync_channel::<ParallelCompileJob>(queue_depth);
    let job_rx = Arc::new(Mutex::new(job_rx));
    let (result_tx, result_rx) = mpsc::channel::<ParallelCompileMessage>();
    let table_dispatch_modes = module.table_dispatch_modes();

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let job_rx = Arc::clone(&job_rx);
            let result_tx = result_tx.clone();
            // Each worker owns its ABI view and constant pool. Architecture
            // emission embeds pointers to the aligned constant allocations;
            // moving their owning boxes into the final module after the worker
            // exits leaves those addresses stable.
            let worker_abi = abi.clone();
            scope.spawn(move || {
                let mut compiled_view = StreamingCompiledModule::new(backend, worker_abi);
                let mut const_pool = ConstPoolBuilder::new();
                loop {
                    let received = {
                        let receiver = job_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        receiver.recv()
                    };
                    let Ok(job) = received else {
                        break;
                    };
                    let func_idx = job.func_idx;
                    let result = compile_semantic_function_owned(
                        backend,
                        job,
                        &mut compiled_view,
                        &mut const_pool,
                        is_local_func,
                        table_dispatch_modes,
                        self_absolute_range,
                        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                        use_guard_pages,
                        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                        use_stack_guard_pages,
                    );
                    if result_tx
                        .send(ParallelCompileMessage::Function { func_idx, result })
                        .is_err()
                    {
                        return;
                    }
                }
                let _ = result_tx.send(ParallelCompileMessage::Consts(
                    compiled_view.take_aligned_consts(),
                ));
            });
        }
        drop(result_tx);

        for (func_idx, function) in module.functions.iter().enumerate() {
            let Some(spec) = function.spec() else {
                continue;
            };
            let sem_decode_function_phase =
                phase_span_with_function("sem_decode", Some(func_idx as u32));
            let semantic = decode_function_semantic(module, store, spec, backend)?;
            drop(sem_decode_function_phase);

            job_tx
                .send(ParallelCompileJob {
                    func_idx,
                    func_id: MachineFuncId(func_idx as u32),
                    result_count: spec.func_type().results().len() as u16,
                    semantic,
                })
                .map_err(|_| WasmError::internal("parallel compiler workers stopped early"))?;
        }
        drop(job_tx);

        let mut functions = core::iter::repeat_with(|| None)
            .take(module.functions.len())
            .collect::<collections::Vec<_>>();
        let mut const_batches = collections::Vec::with_capacity(worker_count);
        let mut first_error = None;
        for _ in 0..expected_functions.saturating_add(worker_count) {
            match result_rx
                .recv()
                .map_err(|_| WasmError::internal("parallel compiler result channel closed early"))?
            {
                ParallelCompileMessage::Function { func_idx, result } => match result {
                    Ok(compiled) => {
                        let slot = functions.get_mut(func_idx).ok_or_else(|| {
                            WasmError::internal("parallel compiler function index is out of range")
                        })?;
                        *slot = Some(compiled);
                    }
                    Err(err) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                },
                ParallelCompileMessage::Consts(consts) => const_batches.push(consts),
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok((functions, const_batches))
    })
}

fn compile_full_streaming_function(
    backend: BackendConfig,
    module: &ModuleInst,
    store: &JitInstance,
    spec: &FunctionSpec,
    func_idx: usize,
    func_id: MachineFuncId,
    compiled_view: &mut StreamingCompiledModule,
    const_pool: &mut ConstPoolBuilder,
    is_local_func: &[bool],
    table_dispatch_modes: &[TableDispatchMode],
    self_absolute_range: SelfAbsoluteFunctionRange,
    groups: &mut usize,
    ssa_ops: &mut usize,
    mir_ops: &mut usize,
    executable: &mut CodeBuffer,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_guard_pages: bool,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))] use_stack_guard_pages: bool,
) -> Result<arch::common::types::FunctionArtifact, WasmError> {
    let sem_decode_function_phase = phase_span_with_function("sem_decode", Some(func_idx as u32));
    let semantic = decode_function_semantic(module, store, spec, backend)?;
    drop(sem_decode_function_phase);

    let ssa_lower_function_phase = phase_span_with_function("ssa_lower", Some(func_idx as u32));
    let prepared = prepare_function(
        PrepareInput {
            config: backend,
            function_index: Some(func_idx as u32),
        },
        ModuleFacts { is_local_func },
        semantic,
    )?;
    drop(ssa_lower_function_phase);

    *groups += 1;
    *ssa_ops += prepared
        .ssa
        .blocks
        .iter()
        .map(|block| block.ops.len())
        .sum::<usize>();

    let result_count = spec.func_type().results().len() as u16;
    let (mut machine, _abi) = lower_single_function_with_table_dispatch_modes(
        backend,
        LowerFunctionInput {
            id: func_id,
            frame: prepared.frame,
            ssa: prepared.ssa,
            result_count,
        },
        &mut compiled_view.abi.functions,
        is_local_func,
        table_dispatch_modes,
        self_absolute_range,
        const_pool,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        use_guard_pages,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        use_stack_guard_pages,
    )?;
    optimize_function(&mut machine, backend);
    if backend.is_32bit_gp_target() {
        machine
            .program
            .validate_32bit_gp_target(backend.first_fp_reg(), backend)?;
    }
    *mir_ops += machine
        .program
        .blocks
        .iter()
        .map(|block| block.ops.len())
        .sum::<usize>();

    compiled_view.sync_consts(const_pool)?;

    let arch_lower_function_phase =
        phase_span_with_function("arch_lower_func", Some(func_idx as u32));
    let artifact =
        arch::dispatch_compile_function_into_buffer(compiled_view, &machine, executable)?;
    drop(arch_lower_function_phase);
    Ok(artifact)
}

fn link_streaming_artifact(
    executable: &mut CodeBuffer,
    base_ptr: *const u8,
    func_idx: usize,
    stream_base: usize,
    scratch_base: usize,
    artifact: FunctionArtifact,
    emitted: &mut [Option<FunctionEmitSummary>],
    pending_direct_patches: &mut [collections::Vec<PendingPatch>],
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))] cache_image: &mut crate::vm::jit::disk_cache::NativeCacheImage,
) -> Result<(), WasmError> {
    let FunctionArtifact {
        text,
        local_ptr_patches,
        direct_call_patches,
        const_pool_patches,
        host_symbol_patches,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        body_local_error_offset,
        internal_entry_offset,
        #[cfg(debug_assertions)]
        debug_regions,
    } = artifact;
    #[cfg(all(debug_assertions, not(debug_assertions)))]
    let _ = debug_regions;
    let text_len = text.len();
    let function_base = if let Some(text) = text.into_owned() {
        let function_base = page_align_function(stream_base, text_len);
        let extra_padding = function_base.saturating_sub(executable.len());
        if extra_padding > 0 {
            arch::dispatch_emit_nop_padding(executable, extra_padding);
        }
        executable.emit_bytes(&text);
        function_base
    } else {
        let function_base = page_align_function(stream_base, text_len);
        let extra_padding = function_base.saturating_sub(scratch_base);
        if extra_padding > 0 {
            executable.move_region(scratch_base, scratch_base + extra_padding, text_len);
            executable.set_len(scratch_base);
            arch::dispatch_emit_nop_padding(executable, extra_padding);
            executable.set_len(function_base + text_len);
        }
        function_base
    };

    // Bail before any patch address is formed: past this point offsets are
    // turned into pointers inside the arena, which is only sound while
    // every emit above actually landed.
    if executable.exhausted() {
        return Err(crate::vm::jit::code_arena_exhausted());
    }

    for patch in &local_ptr_patches {
        let target_addr = unsafe { base_ptr.add(function_base + patch.target_offset) } as usize;
        patch_code_buffer_word(
            executable,
            function_base + patch.literal_offset,
            target_addr,
        );
    }

    let internal_entry_addr =
        unsafe { base_ptr.add(function_base + internal_entry_offset) } as usize;
    for patch in &direct_call_patches {
        let callee_idx = patch.callee.0 as usize;
        if callee_idx == func_idx {
            patch_direct_call_code_buffer(executable, function_base, patch, internal_entry_addr)?;
            continue;
        }
        if let Some(summary) = emitted.get(callee_idx).and_then(|slot| slot.as_ref()) {
            patch_direct_call_code_buffer(
                executable,
                function_base,
                patch,
                summary.internal_entry_addr,
            )?;
        } else {
            let pending = pending_direct_patches
                .get_mut(callee_idx)
                .ok_or_else(|| WasmError::internal("direct callee patch list is out of range"))?;
            pending.push(PendingPatch {
                function_base,
                patch: *patch,
            });
        }
    }

    let entry = unsafe { executable.fn_ptr::<NativeRootEntry>(function_base) };
    emitted[func_idx] = Some(FunctionEmitSummary {
        entry,
        internal_entry_addr,
        text_len,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        body_local_error_addr: unsafe { executable.ptr(function_base + body_local_error_offset) }
            as usize,
        #[cfg(debug_assertions)]
        debug_regions,
    });

    let pending = core::mem::take(
        pending_direct_patches
            .get_mut(func_idx)
            .ok_or_else(|| WasmError::internal("pending direct patch list is out of range"))?,
    );
    for patch in pending {
        let callee_addr = emitted
            .get(func_idx)
            .and_then(|slot| slot.as_ref().map(|summary| summary.internal_entry_addr))
            .ok_or_else(|| WasmError::internal("pending direct callee address is missing"))?;
        patch_direct_call_code_buffer(executable, patch.function_base, &patch.patch, callee_addr)?;
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    cache_image.capture_function(
        func_idx,
        function_base,
        text_len,
        internal_entry_offset,
        body_local_error_offset,
        &local_ptr_patches,
        &direct_call_patches,
        &const_pool_patches,
        &host_symbol_patches,
    );
    Ok(())
}

fn finish_native_compile_streaming(
    backend: BackendConfig,
    module: &ModuleInst,
    store: &JitInstance,
) -> Result<(), WasmError> {
    let self_absolute_range = store.self_absolute_range();
    let (abi, is_local_func) = build_static_summaries(module, store, backend)?;
    let mut compiled_view = StreamingCompiledModule::new(backend, abi);
    let mut const_pool = ConstPoolBuilder::new();
    let mut groups = 0usize;
    let mut ssa_ops = 0usize;
    let mut mir_ops = 0usize;
    let mut emitted: collections::Vec<Option<FunctionEmitSummary>> =
        collections::vec![None; module.functions.len()];
    let mut pending_direct_patches =
        collections::vec![collections::Vec::new(); module.functions.len()];
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let mut cache_image = crate::vm::jit::disk_cache::NativeCacheImage::default();

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    let use_guard_pages = module
        .memories
        .first()
        .map(|m| m.has_guard_pages())
        .unwrap_or(false)
        && backend.gp_unit_bytes == 8;
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    let use_stack_guard_pages = backend.gp_unit_bytes == 8;

    let arch_lower_phase = phase_span("arch_lower");

    #[cfg(not(target_os = "none"))]
    let mut parallel_compiled = {
        let worker_count = parallel_eager_worker_count(module);
        if worker_count == 0 {
            None
        } else {
            let (mut functions, const_batches) = compile_full_functions_parallel(
                backend,
                module,
                store,
                &compiled_view.abi,
                &is_local_func,
                self_absolute_range,
                worker_count,
                #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                use_guard_pages,
                #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                use_stack_guard_pages,
            )?;
            for consts in const_batches {
                compiled_view.aligned_consts.extend(consts);
            }
            for (func_idx, slot) in functions.iter_mut().enumerate() {
                let Some(compiled) = slot.as_mut() else {
                    if module.functions[func_idx].spec().is_some() {
                        return Err(WasmError::internal(
                            "parallel compiler omitted a local function",
                        ));
                    }
                    continue;
                };
                compiled_view.abi.functions[func_idx] = core::mem::take(&mut compiled.abi);
                groups += 1;
                ssa_ops += compiled.ssa_ops;
                mir_ops += compiled.mir_ops;
            }
            Some(functions)
        }
    };

    let mut executable = CodeBuffer::new(module.config()).map_err(WasmError::internal)?;
    executable.begin_write();
    executable.reset();
    let base_ptr = executable.as_ptr();

    for (func_idx, func) in module.functions.iter().enumerate() {
        let Some(spec) = func.spec() else {
            continue;
        };

        let func_id = MachineFuncId(func_idx as u32);
        let stream_base = executable.len();
        let scratch_base = page_align_function(stream_base, 0);
        let initial_padding = scratch_base.saturating_sub(stream_base);
        if initial_padding > 0 {
            arch::dispatch_emit_nop_padding(&mut executable, initial_padding);
        }

        #[cfg(not(target_os = "none"))]
        let precompiled_artifact = parallel_compiled
            .as_mut()
            .and_then(|functions| functions.get_mut(func_idx))
            .and_then(Option::take)
            .map(|compiled| compiled.artifact.into_artifact());
        #[cfg(target_os = "none")]
        let precompiled_artifact: Option<FunctionArtifact> = None;

        let template_requested = !full_optimization_for_bytecode_size(
            module.config().get_compiler_ram_budget_bytes(),
            spec.code().len(),
        );
        let artifact = if let Some(artifact) = precompiled_artifact {
            artifact
        } else if template_requested {
            let template_phase = phase_span_with_function("template_jit", Some(func_idx as u32));
            match template::compile_function_into_buffer(
                &compiled_view,
                spec,
                func_id,
                &mut executable,
                !module.memories.is_empty(),
            ) {
                Ok(artifact) => {
                    groups += 1;
                    drop(template_phase);
                    artifact
                }
                Err(err) if template::is_template_unsupported(&err) => {
                    executable.set_len(scratch_base);
                    drop(template_phase);
                    return Err(over_budget_template_unsupported());
                }
                Err(err) => return Err(err),
            }
        } else {
            compile_full_streaming_function(
                backend,
                module,
                store,
                spec,
                func_idx,
                func_id,
                &mut compiled_view,
                &mut const_pool,
                &is_local_func,
                module.table_dispatch_modes(),
                self_absolute_range,
                &mut groups,
                &mut ssa_ops,
                &mut mir_ops,
                &mut executable,
                #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                use_guard_pages,
                #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
                use_stack_guard_pages,
            )?
        };

        link_streaming_artifact(
            &mut executable,
            base_ptr,
            func_idx,
            stream_base,
            scratch_base,
            artifact,
            &mut emitted,
            &mut pending_direct_patches,
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            &mut cache_image,
        )?;
    }

    if pending_direct_patches
        .iter()
        .any(|patches| !patches.is_empty())
    {
        return Err(WasmError::internal(
            "native streaming compile finished with unresolved direct-call patches",
        ));
    }

    let function_info_table_offset = executable.len();
    let function_info_bytes = emit_function_info_bytes(backend, &compiled_view.abi, &emitted);
    executable.emit_bytes(&function_info_bytes);
    if executable.exhausted() {
        return Err(crate::vm::jit::code_arena_exhausted());
    }
    let written_len = executable.len();
    executable.finish_write(0, written_len);
    let function_info_base = unsafe { executable.as_ptr().add(function_info_table_offset) };
    drop(arch_lower_phase);

    #[cfg(debug_assertions)]
    {
        let module_name = &module.name;
        for (func_idx, entry) in emitted.iter().enumerate() {
            let Some(entry) = entry else {
                continue;
            };
            let func_base = entry.entry as *const u8;
            for region in &entry.debug_regions {
                if region.len > 0 {
                    let region_start = unsafe { func_base.add(region.offset) };
                    let code_bytes =
                        unsafe { core::slice::from_raw_parts(region_start, region.len) };
                    let symbol = tracked_alloc::format!(
                        "jit::{}::func{}::{}",
                        module_name,
                        func_idx,
                        region.label
                    );
                    crate::vm::jit::debug::jitdump::record_function(
                        region_start,
                        code_bytes,
                        &symbol,
                    );
                }
            }
        }
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        let ranges: collections::Vec<_> = emitted
            .iter()
            .filter_map(|slot| slot.as_ref())
            .map(|entry| {
                (
                    entry.entry as usize,
                    entry.entry as usize + entry.text_len,
                    entry.body_local_error_addr,
                )
            })
            .collect();
        crate::vm::jit::runtime::trap_signal::register_jit_ranges(&ranges);
    }

    let bytes: usize = emitted
        .iter()
        .filter_map(|slot| slot.as_ref().map(|entry| entry.text_len))
        .sum();
    set_native_stats(groups, ssa_ops, mir_ops, bytes);

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if !store.cross_instance_inlined() && !store.import_tag_static_catch() {
        cache_image.finish_functions(module.functions.len());
        crate::vm::jit::disk_cache::save(
            module,
            effective_memory_facts(module, backend),
            cache_image,
            &executable,
            &compiled_view.aligned_consts,
            &compiled_view.abi,
            function_info_table_offset,
        );
    }

    // The CompiledNativeModule owns the executable buffer, so instances that
    // share this compiled code share one mapping and it is released when the
    // last Arc drops.
    let compiled = Arc::new(compiled_view.finish().with_code_buffer(executable));
    compiled.publish_local_call_infos(function_info_base);

    // Collect entries and memory facts for the PrecompiledModule. Import-
    // dependent compilation (cross_instance_inlined or import_tag_static_catch)
    // prevents caching: the code is correct only for this binding of the imports.
    let entries: collections::Vec<Option<crate::vm::jit::runtime::code::NativeRootEntry>> = emitted
        .iter()
        .map(|slot| slot.as_ref().map(|e| e.entry))
        .collect();
    let memory_facts = effective_memory_facts(module, backend);
    let precompiled = crate::vm::jit::runtime::code::PrecompiledModule {
        compiled: Arc::clone(&compiled),
        entries,
        memory_facts,
    };

    // Publish only now: the CodeBuffer is finalized and owned by `compiled`,
    // the const pool moved into it, the function-info table is published and
    // the trap ranges are registered. First writer wins; an occupied slot is
    // never overwritten. Code whose compile depended on how this instance's
    // imports are bound is never published.
    if !store.cross_instance_inlined() && !store.import_tag_static_catch() {
        let mut slot = store.module().code_cache.lock();
        if slot.is_none() {
            *slot = Some(precompiled);
        }
    }

    for (func_idx, func) in module.functions.iter().enumerate() {
        let Some(spec) = func.spec() else {
            continue;
        };
        let mut code = NativeCode::new(Arc::clone(&compiled), MachineFuncId(func_idx as u32));
        code = code.with_entry(
            emitted
                .get(func_idx)
                .and_then(|slot| slot.as_ref().map(|entry| entry.entry)),
        );
        spec.set_native_code(code, NativeCodeCache::compiled());
    }

    Ok(())
}

fn finish_native_compile(
    backend: BackendConfig,
    module: &ModuleInst,
    groups: usize,
    ssa_ops: usize,
    lowered: LoweredMachineModule,
    #[cfg(debug_assertions)] dump_lir_inputs: Option<&[ir_dump::DumpFunctionLir]>,
) -> Result<(), WasmError> {
    let mir_ops: usize = lowered
        .module
        .functions
        .iter()
        .map(|f| f.program.blocks.iter().map(|b| b.ops.len()).sum::<usize>())
        .sum();
    let arch_lower_phase = phase_span("arch_lower");
    let mut compiled = Arc::new(CompiledNativeModule::new(
        backend,
        lowered.module,
        lowered.abi,
    )?);
    let entries = arch::dispatch_compile_module(module, &compiled)?;
    drop(arch_lower_phase);

    let bytes: usize = entries
        .iter()
        .filter_map(|e| e.as_ref().map(|e| e.text_len))
        .sum();
    set_native_stats(groups, ssa_ops, mir_ops, bytes);

    #[cfg(debug_assertions)]
    if ir_dump::dump_enabled() {
        let code_slices: collections::Vec<(u32, &[u8])> = entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                entry.as_ref().map(|e| {
                    // On Thumb-2 builds `e.entry` carries the interworking
                    // bit (LSB=1) so callers BLX correctly. The raw text
                    // starts at the masked address; reading from the tagged
                    // pointer would shift every function by one byte.
                    let ptr = (e.entry as usize & !1usize) as *const u8;
                    let len = e.text_len;
                    (idx as u32, unsafe { core::slice::from_raw_parts(ptr, len) })
                })
            })
            .collect();
        let dump_regions: collections::Vec<ir_dump::DumpFunctionRegions> = entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                entry.as_ref().map(|e| ir_dump::DumpFunctionRegions {
                    func_idx: idx as u32,
                    regions: e.debug_regions.clone(),
                })
            })
            .collect();
        let _ = ir_dump::write_module_dump(
            &module.name,
            module.functions.len(),
            dump_lir_inputs.unwrap_or(&[]),
            compiled.module(),
            compiled.abi(),
            &code_slices,
            &dump_regions,
        );
    }

    // Nothing consumes MachineIR after codegen, so it never survives into
    // the runtime module.
    if let Some(compiled_mut) = Arc::get_mut(&mut compiled) {
        compiled_mut.strip_machine_ir_for_runtime();
    }

    for (func_idx, func) in module.functions.iter().enumerate() {
        let Some(spec) = func.spec() else {
            continue;
        };
        let mut code = NativeCode::new(Arc::clone(&compiled), MachineFuncId(func_idx as u32));
        let native_entry = entries.get(func_idx).and_then(|e| e.as_ref());
        code = code.with_entry(native_entry.map(|e| e.entry));
        spec.set_native_code(code, NativeCodeCache::compiled());
    }

    Ok(())
}

/// The memory facts lowering reads from an instance: the guard-page decision
/// of finish_native_compile_streaming and MachineModuleAbi::memory0_shared of
/// build_static_summaries, computed the same way.
#[allow(unused_variables)]
fn effective_memory_facts(
    module: &ModuleInst,
    backend: BackendConfig,
) -> crate::vm::jit::runtime::code::EffectiveMemoryFacts {
    crate::vm::jit::runtime::code::EffectiveMemoryFacts {
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        use_guard_pages: module
            .memories
            .first()
            .map(|m| m.has_guard_pages())
            .unwrap_or(false)
            && backend.gp_unit_bytes == 8,
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        use_guard_pages: false,
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        memory0_shared: module
            .memories
            .first()
            .map(|memory| memory.has_guard_pages()),
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        memory0_shared: None,
    }
}

pub(crate) fn ensure_module_compiled(store: &JitInstance) -> Result<(), WasmError> {
    let backend = arch::backend_config();
    let module = store.module();

    // Reuse the module's published code when the memory facts lowering read
    // from the instance match this instance's. Published code never depends
    // on import bindings (see the write side in
    // finish_native_compile_streaming), so nothing else has to match.
    if let Some(precompiled) = module.code_cache.lock().clone() {
        if precompiled.compiled.backend() == backend
            && precompiled.memory_facts == effective_memory_facts(module, backend)
        {
            for (func_idx, func) in module.functions.iter().enumerate() {
                let Some(spec) = func.spec() else {
                    continue;
                };
                if spec.has_native_code() {
                    continue;
                }
                let entry = precompiled.entries.get(func_idx).copied().flatten();
                let code = NativeCode::new(
                    Arc::clone(&precompiled.compiled),
                    MachineFuncId(func_idx as u32),
                )
                .with_entry(entry);
                spec.set_native_code(code, NativeCodeCache::compiled());
            }
            return Ok(());
        }
    }

    // No cached code or mismatch. Check if already compiled by this instance.
    let all_compiled = module
        .functions
        .iter()
        .filter_map(|func| func.spec())
        .all(|spec| {
            spec.get_native_code()
                .map(|code| code.compiled().backend() == backend)
                .unwrap_or(false)
        });
    if all_compiled {
        return Ok(());
    }

    #[cfg(debug_assertions)]
    let ir_dump_enabled = ir_dump::dump_enabled();
    #[cfg(not(debug_assertions))]
    let ir_dump_enabled = false;
    // The batch pipeline exists to hold whole-module IR for the dump; without
    // a dump requested, compilation streams.
    if !ir_dump_enabled {
        bump_compile_count();
        return finish_native_compile_streaming(backend, module, store);
    }
    bump_compile_count();

    let mut groups = 0usize;
    let mut ssa_ops = 0usize;
    // Module facts for the middle's final-SSA cache-signal derivation. A function
    // is local exactly when it has a spec (the same predicate
    // `build_static_summaries` uses); the batch path derives it directly from the
    // has-spec flags rather than re-running that scan. Table modes are the
    // module's current dispatch modes.
    let is_local_func: collections::Vec<bool> = module
        .functions
        .iter()
        .map(|func| func.spec().is_some())
        .collect();
    let mut prepared_functions: collections::Vec<LowerFunctionInput> = collections::Vec::new();
    for (func_idx, func) in module.functions.iter().enumerate() {
        let Some(spec) = func.spec() else {
            continue;
        };
        let sem_decode_function_phase =
            phase_span_with_function("sem_decode", Some(func_idx as u32));
        let semantic = decode_function_semantic(module, store, spec, backend)?;
        drop(sem_decode_function_phase);

        let ssa_lower_function_phase = phase_span_with_function("ssa_lower", Some(func_idx as u32));
        let prepared = prepare_function(
            PrepareInput {
                config: backend,
                function_index: Some(func_idx as u32),
            },
            ModuleFacts {
                is_local_func: &is_local_func,
            },
            semantic,
        )?;
        drop(ssa_lower_function_phase);
        groups += 1;
        ssa_ops += prepared
            .ssa
            .blocks
            .iter()
            .map(|block| block.ops.len())
            .sum::<usize>();
        let func_id = MachineFuncId(func_idx as u32);
        let result_count = spec.func_type().results().len() as u16;
        prepared_functions.push(LowerFunctionInput {
            id: func_id,
            frame: prepared.frame,
            ssa: prepared.ssa,
            result_count,
        });
    }

    #[cfg(debug_assertions)]
    let dump_lir_inputs = if ir_dump::dump_enabled() {
        Some(
            prepared_functions
                .iter()
                .map(|prepared| ir_dump::DumpFunctionLir {
                    func_idx: prepared.id.0,
                    ssa: prepared.ssa.clone(),
                })
                .collect::<collections::Vec<_>>(),
        )
    } else {
        None
    };

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    let use_guard_pages = module
        .memories
        .first()
        .map(|m| m.has_guard_pages())
        .unwrap_or(false);
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    let use_guard_pages = use_guard_pages && backend.gp_unit_bytes == 8;
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    let use_stack_guard_pages = backend.gp_unit_bytes == 8;
    let mut lowered = lower_module_with_table_dispatch_modes(
        LowerModuleInput {
            backend,
            functions: prepared_functions,
            #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
            use_guard_pages,
            #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
            use_stack_guard_pages,
        },
        module.table_dispatch_modes(),
        store.self_absolute_range(),
    )?;
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        lowered.abi.memory0_is64 = module.memories.first().map(|memory| memory.limits.is64);
        lowered.abi.memory0_shared = module
            .memories
            .first()
            .map(|memory| memory.has_guard_pages());
    }
    let module_opt_phase = phase_span("module_opt");
    optimize_module(&mut lowered.module);
    if backend.is_32bit_gp_target() {
        lowered
            .module
            .validate_32bit_gp_target(backend.first_fp_reg())?;
    }
    drop(module_opt_phase);

    finish_native_compile(
        backend,
        module,
        groups,
        ssa_ops,
        lowered,
        #[cfg(debug_assertions)]
        dump_lir_inputs.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    use tracked_alloc::string::String;
    use tracked_alloc::{rc::Rc, sync::Arc};

    use super::ensure_module_compiled;
    use crate::collections;
    use crate::{
        module::{
            entities::FunctionSpec,
            type_context::TypeContext,
            type_defs::{CompositeType, DefType, FunctionType},
        },
        utils::limits::Limits,
        value_type::ValueType,
        vm::{
            jit::entities::FunctionInst, jit::entities::ModuleInst,
            jit::instance::tests::store as test_store,
        },
    };

    fn func_def(
        params: collections::Vec<ValueType>,
        results: collections::Vec<ValueType>,
    ) -> Arc<DefType> {
        Arc::new(DefType {
            composite: CompositeType::Func(Arc::new(FunctionType::new(params, results))),
            supertypes: collections::vec![],
            is_final: true,
            rec_group: None,
        })
    }

    #[test]
    fn semantic_call_expansion_precedes_both_frame_plans() {
        use crate::vm::jit::wasm::semantic_ir::SemanticOpKind;
        for budget in [u32::MAX, 65_536] {
            let mut module = ModuleInst::new(
                crate::config::Config::new().compiler_ram_budget_bytes(budget),
                #[cfg(debug_assertions)]
                String::from("inline-test"),
                TypeContext::new(collections::vec![func_def(
                    collections::vec![ValueType::I32],
                    collections::vec![ValueType::I32],
                )]),
            );
            let ty = Arc::new(FunctionType::new(
                collections::vec![ValueType::I32],
                collections::vec![ValueType::I32],
            ));
            for (index, code) in [
                &[0x20, 0x00, 0x41, 0x01, 0x6a, 0x0b][..],
                &[0x20, 0x00, 0x10, 0x00, 0x0b][..],
            ]
            .into_iter()
            .enumerate()
            {
                let mut spec = FunctionSpec::new(Arc::clone(&ty), index as u32);
                spec.set_code(code.into());
                module.functions.push(FunctionInst::Local {
                    spec,
                    type_index: 0,
                });
            }
            let store = test_store(module);
            let module = store.module();
            let spec = module.functions[1].spec().unwrap();
            let raw = super::decode_function_semantic_raw(&module, &store, spec).unwrap();
            assert!(raw
                .ops
                .iter()
                .any(|op| matches!(op.kind, SemanticOpKind::CallDirect { .. })));
            let backend = crate::vm::jit::arch::backend_config();
            let mut pair_backend = backend;
            pair_backend.gp_unit_bytes = 4;
            assert_eq!(
                super::decode_function_semantic(&module, &store, spec, pair_backend).unwrap(),
                raw
            );
            let semantic = super::decode_function_semantic(&module, &store, spec, backend).unwrap();
            if backend.gp_unit_bytes == 8 && budget == u32::MAX {
                assert_eq!(semantic.local_count, 2);
                assert!(!semantic
                    .ops
                    .iter()
                    .any(|op| matches!(op.kind, SemanticOpKind::CallDirect { .. })));
            } else {
                assert_eq!(semantic, raw);
            }
            semantic.validate().unwrap();
            let (abi, facts) = super::build_static_summaries(&module, &store, backend).unwrap();
            let prepared = crate::vm::jit::middle::prepare_function(
                crate::vm::jit::middle::PrepareInput {
                    config: backend,
                    function_index: Some(1),
                },
                crate::vm::jit::middle::ModuleFacts {
                    is_local_func: &facts,
                },
                semantic,
            )
            .unwrap();
            assert_eq!(
                abi.functions[1].total_frame_slots,
                prepared.frame.total_slots()
            );
        }
    }

    #[test]
    fn compiles_all_local_functions_once() {
        let types = TypeContext::new(collections::vec![
            func_def(collections::vec![], collections::vec![]),
            func_def(collections::vec![ValueType::I32], collections::vec![]),
        ]);
        let mut module = ModuleInst::new(
            crate::config::Config::new(),
            #[cfg(debug_assertions)]
            String::from("m"),
            types,
        );
        let mut spec0 = FunctionSpec::new(
            Arc::new(FunctionType::new(collections::vec![], collections::vec![])),
            0,
        );
        spec0.set_code((&[0x0b][..]).into());
        let mut spec1 = FunctionSpec::new(
            Arc::new(FunctionType::new(
                collections::vec![ValueType::I32],
                collections::vec![],
            )),
            1,
        );
        spec1.set_code((&[0x20, 0x00, 0x1a, 0x0b][..]).into());
        module.functions.push(FunctionInst::Local {
            spec: spec0,
            type_index: 0,
        });
        module.functions.push(FunctionInst::Local {
            spec: spec1,
            type_index: 1,
        });
        let store = test_store(module);

        ensure_module_compiled(&store).expect("native compile should succeed");

        let first = store.module().functions[0]
            .spec()
            .and_then(|spec| spec.get_native_code())
            .expect("first native code");
        let second = store.module().functions[1]
            .spec()
            .and_then(|spec| spec.get_native_code())
            .expect("second native code");

        assert!(Arc::ptr_eq(first.compiled_rc(), second.compiled_rc()));
        assert_eq!(first.func_id().0, 0);
        assert_eq!(second.func_id().0, 1);
    }

    #[test]
    fn compiles_function_with_f64_local() {
        // (func (param f64) (result f64) (local.get 0))
        // Bytecode: local.get 0, end
        let types = TypeContext::new(collections::vec![func_def(
            collections::vec![ValueType::F64],
            collections::vec![ValueType::F64],
        )]);
        let mut module = ModuleInst::new(
            crate::config::Config::new(),
            #[cfg(debug_assertions)]
            String::from("m"),
            types,
        );
        let mut spec = FunctionSpec::new(
            Arc::new(FunctionType::new(
                collections::vec![ValueType::F64],
                collections::vec![ValueType::F64],
            )),
            0,
        );
        spec.set_code((&[0x20, 0x00, 0x0b][..]).into());
        module.functions.push(FunctionInst::Local {
            spec,
            type_index: 0,
        });
        let store = test_store(module);

        ensure_module_compiled(&store).expect("f64 local function should compile");
    }

    #[test]
    fn compiles_function_with_f32_local_and_add() {
        // (func (param f32 f32) (result f32) (f32.add (local.get 0) (local.get 1)))
        // Bytecode: local.get 0, local.get 1, f32.add, end
        let types = TypeContext::new(collections::vec![func_def(
            collections::vec![ValueType::F32, ValueType::F32],
            collections::vec![ValueType::F32],
        )]);
        let mut module = ModuleInst::new(
            crate::config::Config::new(),
            #[cfg(debug_assertions)]
            String::from("m"),
            types,
        );
        let mut spec = FunctionSpec::new(
            Arc::new(FunctionType::new(
                collections::vec![ValueType::F32, ValueType::F32],
                collections::vec![ValueType::F32],
            )),
            0,
        );
        spec.set_code((&[0x20, 0x00, 0x20, 0x01, 0x92, 0x0b][..]).into());
        module.functions.push(FunctionInst::Local {
            spec,
            type_index: 0,
        });
        let store = test_store(module);

        ensure_module_compiled(&store).expect("f32 add function should compile");
    }

    #[test]
    fn compiles_function_with_f32_local_in_if() {
        // (func (param f32) (param i32) (result f32)
        //   (if (result f32) (local.get 1)
        //     (then (local.get 0))
        //     (else (f32.const 0))
        //   ))
        // Bytecode:
        //   local.get 1     ;; 0x20 0x01
        //   if (result f32)  ;; 0x04 0x7d
        //   local.get 0     ;; 0x20 0x00
        //   else             ;; 0x05
        //   f32.const 0     ;; 0x43 0x00 0x00 0x00 0x00
        //   end              ;; 0x0b
        //   end              ;; 0x0b
        let types = TypeContext::new(collections::vec![func_def(
            collections::vec![ValueType::F32, ValueType::I32],
            collections::vec![ValueType::F32],
        )]);
        let mut module = ModuleInst::new(
            crate::config::Config::new(),
            #[cfg(debug_assertions)]
            String::from("m"),
            types,
        );
        let mut spec = FunctionSpec::new(
            Arc::new(FunctionType::new(
                collections::vec![ValueType::F32, ValueType::I32],
                collections::vec![ValueType::F32],
            )),
            0,
        );
        spec.set_code(
            (&[
                0x20, 0x01, // local.get 1
                0x04, 0x7d, // if (result f32)
                0x20, 0x00, // local.get 0
                0x05, // else
                0x43, 0x00, 0x00, 0x00, 0x00, // f32.const 0
                0x0b, // end
                0x0b, // end (function)
            ][..])
                .into(),
        );
        module.functions.push(FunctionInst::Local {
            spec,
            type_index: 0,
        });
        let store = test_store(module);

        ensure_module_compiled(&store).expect("f32 if/else function should compile");
    }

    #[test]
    fn compiles_f32_kahan_sum_style_loop() {
        // Reduced from `float_exprs.wast` `f32.kahan_sum`.
        //
        // The important shape is:
        // - three F32 locals
        // - nested `local.tee` on F32 values
        // - a loop backedge guarded by `br_if`
        // - a live F32 value carried through the block right up to the
        //   terminator
        //
        // Native ARM64 compilation was previously failing here with:
        // "missing float-width tracking for machine reg ... at bN terminator".
        let ty = Arc::new(FunctionType::new(
            collections::vec![ValueType::I32, ValueType::I32],
            collections::vec![ValueType::F32],
        ));
        let types = TypeContext::new(collections::vec![func_def(
            collections::vec![ValueType::I32, ValueType::I32],
            collections::vec![ValueType::F32],
        )]);
        let mut module = ModuleInst::new(
            crate::config::Config::new(),
            #[cfg(any(debug_assertions, debug_assertions))]
            String::from("m"),
            types,
        );
        let mut spec = FunctionSpec::new(Arc::clone(&ty), 0);
        spec.set_locals(collections::vec![
            ValueType::F32,
            ValueType::F32,
            ValueType::F32
        ]);
        spec.set_code(
            (&[
                0x02, 0x40, // block
                0x03, 0x40, // loop
                0x20, 0x00, // local.get 0
                0x2a, 0x02, 0x00, // f32.load align=2 offset=0
                0x20, 0x04, // local.get 4
                0x93, // f32.sub
                0x22, 0x04, // local.tee 4
                0x20, 0x03, // local.get 3
                0x92, // f32.add
                0x22, 0x02, // local.tee 2
                0x20, 0x03, // local.get 3
                0x93, // f32.sub
                0x20, 0x04, // local.get 4
                0x93, // f32.sub
                0x21, 0x04, // local.set 4
                0x20, 0x00, // local.get 0
                0x41, 0x04, // i32.const 4
                0x6a, // i32.add
                0x21, 0x00, // local.set 0
                0x20, 0x02, // local.get 2
                0x21, 0x03, // local.set 3
                0x20, 0x01, // local.get 1
                0x41, 0x7f, // i32.const -1
                0x6a, // i32.add
                0x22, 0x01, // local.tee 1
                0x0d, 0x00, // br_if 0
                0x0b, // end loop
                0x0b, // end block
                0x20, 0x02, // local.get 2
                0x0b, // end
            ][..])
                .into(),
        );
        module.functions.push(FunctionInst::Local {
            spec,
            type_index: 0,
        });
        module.memories.push(
            crate::vm::jit::test_support::heap_memory(
                &crate::config::Config::new(),
                Limits::new(1, Some(1)).unwrap(),
            )
            .expect("test memory within runtime limits"),
        );
        let store = test_store(module);

        ensure_module_compiled(&store).expect("f32 kahan-style loop should compile");
    }
}
