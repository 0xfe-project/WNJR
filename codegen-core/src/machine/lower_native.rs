//! Shared SSA-IR -> MachineIR lowering for Native64 modules.
//!
//! Takes a validated `NativeSsaModule` (produced by `native::lower_module_to_ssa`),
//! runs the shared middle optimizer and shared `lower_module_with_table_dispatch_modes`,
//! and returns a `LoweredNativeMachineModule` whose functions carry the exact same
//! `MachineModule` / `MachineFunction` / `MachineBlock` / `MachineInst` IR used by
//! the Wasm frontend.
//!
//! When a public SSA function has more block parameters or simultaneously live
//! values than the target's dynamic register budget (for example, C functions with
//! dozens of locals), a small pre-lowering spilling pass demotes values into
//! `NativeFrameAddr`-relative frame slots using only public SSA instructions
//! (`NativeFrameAddr`, `NativeLoad*`, `NativeStore*`) — no Wasm adapter ops.

use crate::collections::{vec, Vec};
use crate::error::WasmError;
use crate::machine::machine_ir::{MachineFuncId, MachineModule, MachineModuleAbi};
use crate::machine::{
    lower_module_with_table_dispatch_modes, optimize_module, LowerFunctionInput, LowerModuleInput,
};
use crate::middle::frame::FrameLayoutPlan;
use crate::middle::ssa_ir::core::{AddressSpace, Type as SsaType};
use crate::middle::ssa_ir::ir::{
    Program, SsaBinding, SsaBlock, SsaCallArgs, SsaCallOp, SsaCallOperandLoc, SsaEdge, SsaInst,
    SsaInstView, SsaOp, SsaOperand, SsaScalarResultLoc, SsaTerminator, SsaValue,
};
use crate::middle::ssa_ir::validate_program;
use crate::middle::wasm_adapter::WasmSsaProgram;
use crate::native::{NativeSsaFunction, NativeSsaModule, Plan};
use crate::runtime_abi::SelfAbsoluteFunctionRange;
use crate::sir::primitive_op::PrimitiveOpKind as P;
use crate::target::TargetSpec;
use alloc::collections::BTreeMap;
use njvm_ir::{AbiStructLayout, CallCSig};

/// Metadata for one lowered native function alongside its `MachineFunction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeMachineFunctionMeta {
    pub id: MachineFuncId,
    pub name: alloc::string::String,
    pub exported: bool,
    pub signature: CallCSig,
    pub abi_plan: Plan,
    /// User-declared frame bytes (`__wcc_frame_<N>`).
    pub user_frame_bytes: u32,
    /// Total native frame bytes including any SSA spill slots placed above `user_frame_bytes`.
    pub total_frame_bytes: u32,
    /// Formal parameter spill slot offsets (relative to native frame base) if entry params
    /// were spilled into the native frame during pre-lowering.
    pub param_spill_offsets: Vec<Option<u32>>,
    /// True when whole-function regalloc2 handled call clobbers directly (via callee-saved
    /// registers or spill slots), so `NativeCallC` does not need to bulk-save/restore all
    /// volatile registers around every call site.
    pub regalloc_handled_call_clobbers: bool,
}

/// Complete Native64 module lowered through the shared MachineIR pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredNativeMachineModule {
    pub target: TargetSpec,
    pub module: MachineModule,
    pub abi: MachineModuleAbi,
    pub functions: Vec<NativeMachineFunctionMeta>,
    pub export_aliases: Vec<(u32, alloc::string::String)>,
    pub extern_funcs: Vec<alloc::string::String>,
    pub extern_globals: Vec<alloc::string::String>,
    pub abi_structs: Vec<AbiStructLayout>,
    pub call_c_sigs: Vec<CallCSig>,
}

/// Lower a validated `NativeSsaModule` through the shared SSA optimizer and
/// shared `lower_module_with_table_dispatch_modes` into `MachineModule`.
pub fn lower_native_ssa_module(
    native_ssa: &NativeSsaModule,
    level: crate::OptimizationLevel,
) -> Result<LoweredNativeMachineModule, WasmError> {
    let mut physical_backend = native_ssa.target.backend_config();
    physical_backend.optimization_level = level;

    // Virtual-register backend config for Native64 lowering: gives lower_module a large
    // virtual GP/FP bank so SSA-to-MachineIR lowering never has to pre-spill values to
    // the stack. Real physical register assignment and selective spilling are then
    // performed by unified regalloc2 (Fastalloc at O0/O1, Ion at O2/O3).
    let mut virtual_backend = physical_backend;
    let use_virtual_regalloc =
        physical_backend.gp_unit_bytes == 8 && level != crate::OptimizationLevel::O0;
    if use_virtual_regalloc {
        // Reserve 128 virtual GP regs and 64 virtual FP regs (well within u8/u16 limits).
        virtual_backend.gp_volatile_dynamic = 120;
        virtual_backend.gp_preserved_dynamic = 8;
        virtual_backend.gp_internal_scratch = 2;
        virtual_backend.gp_dynamic_budget = 130;
        virtual_backend.fp_volatile_dynamic = 56;
        virtual_backend.fp_preserved_dynamic = 8;
        virtual_backend.fp_dynamic_budget = 64;
    }

    let gp_budget = usize::from(virtual_backend.allocatable_gp_dynamic_budget());
    let fp_budget = usize::from(virtual_backend.allocatable_fp_dynamic_budget());

    let mut inputs = Vec::with_capacity(native_ssa.functions.len());
    let mut metas = Vec::with_capacity(native_ssa.functions.len());

    let mut programs: Vec<Program> = native_ssa
        .functions
        .iter()
        .map(|f| f.program.clone())
        .collect();
    for p in &programs {
        validate_program(p)?;
    }
    if level.pass_schedule().supports(crate::Pass::Inlining) && programs.len() > 1 {
        crate::middle::ssa_passes::inline_small_ssa_functions(&mut programs);
    }

    for (func, mut program) in native_ssa.functions.iter().zip(programs.into_iter()) {
        validate_program(&program)?;
        crate::middle::optimize_ssa_program_for_machine(&mut program, level);
        validate_program(&program)?;

        // Only fall back to pre-lowering spilling if a gigantic function exceeds even
        // the expanded virtual register bank (128 GP / 64 FP live simultaneously).
        let (spilled_program, total_frame_bytes, param_spill_offsets) =
            legalize_native_ssa_for_reg_budget(
                program,
                func.frame_bytes,
                gp_budget,
                fp_budget,
            )?;
        validate_program(&spilled_program)?;

        let result_count = u16::try_from(spilled_program.result_types.len())
            .map_err(|_| WasmError::invalid("native SSA result count exceeds u16"))?;
        let param_count = spilled_program
            .blocks
            .get(spilled_program.entry.as_usize())
            .map_or(0, |b| b.params.len()) as u16;
        let frame = crate::middle::frame::plan_frame_layout(param_count, 0, 0);

        inputs.push(LowerFunctionInput {
            id: MachineFuncId(func.func_index),
            frame,
            result_count,
            ssa: WasmSsaProgram {
                program: spilled_program,
                stack: Default::default(),
            },
        });
        metas.push(NativeMachineFunctionMeta {
            id: MachineFuncId(func.func_index),
            name: func.name.clone(),
            exported: func.exported,
            signature: func.signature.clone(),
            abi_plan: func.abi_plan.clone(),
            user_frame_bytes: func.frame_bytes,
            total_frame_bytes,
            param_spill_offsets,
            regalloc_handled_call_clobbers: false,
        });
    }

    let local_plans: Vec<Plan> = metas.iter().map(|m| m.abi_plan.clone()).collect();
    let mut lowered = crate::machine::lower_module::lower_module_with_native_local_calls(
        LowerModuleInput {
            backend: virtual_backend,
            functions: inputs,
            use_guard_pages: false,
            use_stack_guard_pages: false,
        },
        &local_plans,
    )?;

    // Run shared MachineIR peepholes, unified regalloc2 (virtual -> real physical regs,
    // Fastalloc at O0/O1, Ion at O2/O3), and preserved-clobber collection.
    lowered.module.config = physical_backend;
    for (func, meta) in lowered.module.functions.iter_mut().zip(metas.iter_mut()) {
        let spill_base = (meta.total_frame_bytes + 15) & !15;
        let outcome = crate::machine::optimize_function_with_regalloc(
            func,
            physical_backend,
            crate::machine::RegallocRunConfig {
                max_gp_regs: None,
                max_fp_regs: None,
                spill_area: crate::machine::SpillArea::NativeFrame {
                    base_offset: spill_base,
                },
                is_native: true,
                input_config: use_virtual_regalloc.then_some(virtual_backend),
            },
        );
        if use_virtual_regalloc && !outcome.record.whole_function {
            return Err(WasmError::internal(
                "whole-function regalloc2 failed on virtual-register native function",
            ));
        }
        if outcome.spill_frame_bytes > 0 {
            meta.total_frame_bytes = spill_base.saturating_add(outcome.spill_frame_bytes);
        }
        if !outcome.entry_param_spills.is_empty() {
            for (dst, src) in meta
                .param_spill_offsets
                .iter_mut()
                .zip(outcome.entry_param_spills.iter())
            {
                if dst.is_none() && src.is_some() {
                    *dst = *src;
                }
            }
        }
        meta.regalloc_handled_call_clobbers = outcome.record.whole_function;
    }
    lowered.module.functions.shrink_to_fit();
    lowered.module.consts.shrink_to_fit();

    Ok(LoweredNativeMachineModule {
        target: native_ssa.target,
        module: lowered.module,
        abi: lowered.abi,
        functions: metas,
        export_aliases: native_ssa.export_aliases.clone(),
        extern_funcs: native_ssa.extern_funcs.clone(),
        extern_globals: native_ssa.extern_globals.clone(),
        abi_structs: native_ssa.abi_structs.clone(),
        call_c_sigs: native_ssa.call_c_sigs.clone(),
    })
}

fn is_fp_ssa_type(ty: SsaType) -> bool {
    matches!(ty, SsaType::F32 | SsaType::F64 | SsaType::V128)
}

fn needs_reg_budget_spilling(program: &Program, gp_budget: usize, fp_budget: usize) -> bool {
    // Reserve 2 GP and 2 FP regs for transient operands/temporaries inside ops.
    let safe_gp = gp_budget.saturating_sub(2);
    let safe_fp = fp_budget.saturating_sub(2);

    for block in &program.blocks {
        let mut gp_params = 0usize;
        let mut fp_params = 0usize;
        for &p in &block.params {
            if is_fp_ssa_type(program.value_types[p.0 as usize]) {
                fp_params += 1;
            } else {
                gp_params += 1;
            }
        }
        if gp_params > safe_gp || fp_params > safe_fp {
            return true;
        }
        // Also check peak simultaneous live values inside the block conservatively:
        // if a block has many live values or any CallC/CallDirect with live values
        // crossing it, spilling to native frame slots guarantees lowering succeeds.
        let mut live_gp = gp_params;
        let mut live_fp = fp_params;
        let mut max_gp = gp_params;
        let mut max_fp = fp_params;
        // Count last-use index per value in this block.
        let mut last_use: BTreeMap<SsaValue, usize> = BTreeMap::new();
        for (i, inst) in block.ops.iter().enumerate() {
            visit_inst_uses(inst, program, block, |v| {
                last_use.insert(v, i);
            });
        }
        let term_idx = block.ops.len();
        visit_term_uses(&block.terminator, |v| {
            last_use.insert(v, term_idx);
        });
        for &p in &block.params {
            if !last_use.contains_key(&p) {
                if is_fp_ssa_type(program.value_types[p.0 as usize]) {
                    live_fp = live_fp.saturating_sub(1);
                } else {
                    live_gp = live_gp.saturating_sub(1);
                }
            }
        }
        for (i, inst) in block.ops.iter().enumerate() {
            if let SsaInstView::Call(call) = block.view(i, program) {
                let arg_count = match call {
                    SsaCallOp::CallDirect { args, .. }
                    | SsaCallOp::CallIndirect { args, .. }
                    | SsaCallOp::CallRef { args, .. }
                    | SsaCallOp::CallC { args, .. }
                    | SsaCallOp::CallCIndirect { args, .. } => args.live_suffix.len(),
                };
                if arg_count + 2 > safe_gp {
                    return true;
                }
            }
            if inst.result.is_some() && last_use.contains_key(&inst.result) {
                if is_fp_ssa_type(program.value_types[inst.result.0 as usize]) {
                    live_fp += 1;
                    max_fp = max_fp.max(live_fp);
                } else {
                    live_gp += 1;
                    max_gp = max_gp.max(live_gp);
                }
            }
            // Release values whose last use is i.
            visit_inst_uses(inst, program, block, |v| {
                if last_use.get(&v).copied() == Some(i) {
                    // Only decrement once per value by removing from map.
                }
            });
            // Exact release pass:
            let mut freed = Vec::new();
            for (&v, &lu) in &last_use {
                if lu == i {
                    freed.push(v);
                }
            }
            for v in freed {
                last_use.remove(&v);
                if is_fp_ssa_type(program.value_types[v.0 as usize]) {
                    live_fp = live_fp.saturating_sub(1);
                } else {
                    live_gp = live_gp.saturating_sub(1);
                }
            }
            if max_gp > safe_gp || max_fp > safe_fp {
                return true;
            }
        }
    }
    false
}

fn visit_inst_uses(
    inst: &SsaInst,
    program: &Program,
    block: &SsaBlock,
    mut f: impl FnMut(SsaValue),
) {
    match inst.view(program, block) {
        SsaInstView::Adapter => {}
        SsaInstView::Value { args, .. } => {
            for op in args.iter() {
                if let Some(v) = op.as_value() {
                    f(v);
                }
            }
        }
        SsaInstView::Call(call) => match call {
            SsaCallOp::CallDirect { args, .. } => {
                for a in &args.live_suffix {
                    f(a.value);
                }
            }
            SsaCallOp::CallIndirect { args, index, .. } => {
                for a in &args.live_suffix {
                    f(a.value);
                }
                if let SsaCallOperandLoc::Live { value, .. } = index {
                    f(*value);
                }
            }
            SsaCallOp::CallRef {
                args, callee_ref, ..
            } => {
                for a in &args.live_suffix {
                    f(a.value);
                }
                if let SsaCallOperandLoc::Live { value, .. } = callee_ref {
                    f(*value);
                }
            }
            SsaCallOp::CallC { args, abi, .. } => {
                for a in &args.live_suffix {
                    f(a.value);
                }
                if let Some(s) = abi.sret_dst {
                    f(s);
                }
            }
            SsaCallOp::CallCIndirect {
                callee_ptr,
                abi,
                args,
                ..
            } => {
                for a in &args.live_suffix {
                    f(a.value);
                }
                if let SsaCallOperandLoc::Live { value, .. } = callee_ptr {
                    f(*value);
                }
                if let Some(s) = abi.sret_dst {
                    f(s);
                }
            }
        },
    }
}

fn visit_term_uses(term: &SsaTerminator, mut f: impl FnMut(SsaValue)) {
    fn visit_edge(edge: &SsaEdge, f: &mut impl FnMut(SsaValue)) {
        for b in &edge.bindings {
            f(b.value);
        }
    }
    match term {
        SsaTerminator::Goto(e) => visit_edge(e, &mut f),
        SsaTerminator::Branch {
            cond,
            then_edge,
            else_edge,
        } => {
            f(*cond);
            visit_edge(then_edge, &mut f);
            visit_edge(else_edge, &mut f);
        }
        SsaTerminator::BrTable { index, entries } => {
            f(*index);
            for e in entries {
                visit_edge(e, &mut f);
            }
        }
        SsaTerminator::ReturnScalar { result, .. } => {
            if let SsaScalarResultLoc::Live { value, .. } = result {
                f(*value);
            }
        }
        SsaTerminator::Return { .. }
        | SsaTerminator::TrapUnreachable
        | SsaTerminator::EhThrow { .. }
        | SsaTerminator::EhThrowRef { .. } => {}
        SsaTerminator::TailCallDirect { args, .. } => {
            for a in &args.live_suffix {
                f(a.value);
            }
        }
        SsaTerminator::TailCallIndirect { args, index, .. } => {
            for a in &args.live_suffix {
                f(a.value);
            }
            if let SsaCallOperandLoc::Live { value, .. } = index {
                f(*value);
            }
        }
        SsaTerminator::TailCallRef {
            args, callee_ref, ..
        } => {
            for a in &args.live_suffix {
                f(a.value);
            }
            if let SsaCallOperandLoc::Live { value, .. } = callee_ref {
                f(*value);
            }
        }
    }
}

fn native_ptr_type() -> SsaType {
    SsaType::Ptr {
        address_space: AddressSpace::Native,
        bits: 64,
    }
}

fn load_op_for_type(ty: SsaType) -> P {
    match ty {
        SsaType::I1 | SsaType::I8 | SsaType::I16 | SsaType::I32 => P::NativeLoadI32 { offset: 0 },
        SsaType::I64 => P::NativeLoadI64 { offset: 0 },
        SsaType::F32 => P::NativeLoadF32 { offset: 0 },
        SsaType::F64 => P::NativeLoadF64 { offset: 0 },
        SsaType::Ptr { .. } => P::NativeLoadPtr { offset: 0 },
        SsaType::V128 => P::NativeLoadV128 { offset: 0 },
        SsaType::Ref(_) => P::NativeLoadI64 { offset: 0 },
    }
}

fn store_op_for_type(ty: SsaType) -> P {
    match ty {
        SsaType::I1 | SsaType::I8 | SsaType::I16 | SsaType::I32 => P::NativeStoreI32 { offset: 0 },
        SsaType::I64 => P::NativeStoreI64 { offset: 0 },
        SsaType::F32 => P::NativeStoreF32 { offset: 0 },
        SsaType::F64 => P::NativeStoreF64 { offset: 0 },
        SsaType::Ptr { .. } => P::NativeStorePtr { offset: 0 },
        SsaType::V128 => P::NativeStoreV128 { offset: 0 },
        SsaType::Ref(_) => P::NativeStoreI64 { offset: 0 },
    }
}

fn intern_prim(pool: &mut Vec<P>, kind: P) -> Result<u32, WasmError> {
    if let Some(pos) = pool.iter().position(|k| k == &kind) {
        return Ok(pos as u32);
    }
    let idx = pool.len();
    if idx + usize::from(SsaOp::PRIMITIVE_BASE) > usize::from(u16::MAX) {
        return Err(WasmError::internal("SSA primitive pool overflow during native spill"));
    }
    pool.push(kind);
    Ok(idx as u32)
}

/// Legalize a public SSA program so every block stays within the target's
/// dynamic register budget.
///
/// When the program already fits comfortably within `(gp_budget, fp_budget)`,
/// it is returned unchanged with zero overhead. Otherwise, every SSA value and
/// block parameter is assigned a 16-byte slot in the function's native stack
/// frame above `user_frame_bytes`; operands are reloaded immediately before
/// each instruction and results are stored immediately after, using standard
/// public SSA `NativeFrameAddr` + `NativeLoad*` / `NativeStore*` ops.
fn legalize_native_ssa_for_reg_budget(
    program: Program,
    user_frame_bytes: u32,
    gp_budget: usize,
    fp_budget: usize,
) -> Result<(Program, u32, Vec<Option<u32>>), WasmError> {
    let entry_param_count = program
        .blocks
        .get(program.entry.as_usize())
        .map_or(0, |b| b.params.len());
    if !needs_reg_budget_spilling(&program, gp_budget, fp_budget) {
        return Ok((program, user_frame_bytes, vec![None; entry_param_count]));
    }

    // Assign a 16-byte aligned frame slot to every original SSA value.
    let mut next_offset = (user_frame_bytes + 15) & !15;
    let orig_val_count = program.value_types.len();
    let mut val_slot: Vec<u32> = Vec::with_capacity(orig_val_count);
    for _ in 0..orig_val_count {
        val_slot.push(next_offset);
        next_offset = next_offset
            .checked_add(16)
            .ok_or_else(|| WasmError::internal("native spill frame overflow"))?;
    }

    // Build a fresh public SSA program with empty non-entry block params (values
    // flow across edges through their assigned frame slots).
    let mut out = Program {
        entry: program.entry,
        blocks: Vec::with_capacity(program.blocks.len()),
        result_types: program.result_types.clone(),
        value_types: Vec::new(),
        const_pool: program.const_pool.clone(),
        primitive_pool: program.primitive_pool.clone(),
        call_ops: Vec::new(),
        try_scopes: program.try_scopes.clone(),
        block_try_scope: program.block_try_scope.clone(),
    };

    let alloc_val = |out: &mut Program, ty: SsaType| -> SsaValue {
        let id = SsaValue(out.value_types.len() as u32);
        out.value_types.push(ty);
        id
    };

    let emit_load_slot = |out: &mut Program,
                          ops: &mut Vec<SsaInst>,
                          slot_off: u32,
                          ty: SsaType|
     -> Result<SsaValue, WasmError> {
        let addr_op = intern_prim(&mut out.primitive_pool, P::NativeFrameAddr { offset: slot_off })?;
        let ptr_val = alloc_val(out, native_ptr_type());
        ops.push(SsaInst::primitive(
            addr_op,
            ptr_val,
            [SsaOperand::NONE, SsaOperand::NONE],
            0,
        ));
        let load_op = intern_prim(&mut out.primitive_pool, load_op_for_type(ty))?;
        let dst = alloc_val(out, ty);
        ops.push(SsaInst::primitive(
            load_op,
            dst,
            [SsaOperand::value(ptr_val), SsaOperand::NONE],
            0,
        ));
        Ok(dst)
    };

    let emit_store_slot = |out: &mut Program,
                           ops: &mut Vec<SsaInst>,
                           slot_off: u32,
                           val: SsaValue,
                           ty: SsaType|
     -> Result<(), WasmError> {
        let addr_op = intern_prim(&mut out.primitive_pool, P::NativeFrameAddr { offset: slot_off })?;
        let ptr_val = alloc_val(out, native_ptr_type());
        ops.push(SsaInst::primitive(
            addr_op,
            ptr_val,
            [SsaOperand::NONE, SsaOperand::NONE],
            0,
        ));
        let store_op = intern_prim(&mut out.primitive_pool, store_op_for_type(ty))?;
        ops.push(SsaInst::primitive(
            store_op,
            SsaValue::NONE,
            [SsaOperand::value(ptr_val), SsaOperand::value(val)],
            0,
        ));
        Ok(())
    };

    let mut param_spill_offsets = vec![None; entry_param_count];
    if let Some(entry_blk) = program.blocks.get(program.entry.as_usize()) {
        for (i, &p) in entry_blk.params.iter().enumerate() {
            param_spill_offsets[i] = Some(val_slot[p.0 as usize]);
        }
    }

    // Reserve a scratch copy area for parallel edge copies (in case an edge has
    // cycles like (a, b) <- (b, a)).
    let max_edge_bindings = program
        .blocks
        .iter()
        .map(|b| match &b.terminator {
            SsaTerminator::Goto(e) => e.bindings.len(),
            SsaTerminator::Branch {
                then_edge,
                else_edge,
                ..
            } => then_edge.bindings.len().max(else_edge.bindings.len()),
            SsaTerminator::BrTable { entries, .. } => {
                entries.iter().map(|e| e.bindings.len()).max().unwrap_or(0)
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0);
    let edge_scratch_base = next_offset;
    next_offset = next_offset
        .checked_add((max_edge_bindings as u32) * 16)
        .ok_or_else(|| WasmError::internal("native edge scratch overflow"))?;

    let max_call_args = program
        .call_ops
        .iter()
        .map(|c| match c {
            SsaCallOp::CallDirect { args, .. }
            | SsaCallOp::CallIndirect { args, .. }
            | SsaCallOp::CallRef { args, .. }
            | SsaCallOp::CallC { args, .. }
            | SsaCallOp::CallCIndirect { args, .. } => usize::from(args.total_params),
        })
        .max()
        .unwrap_or(0);
    let call_arg_area_base = next_offset;
    next_offset = next_offset
        .checked_add((max_call_args as u32) * 16)
        .ok_or_else(|| WasmError::internal("native call arg staging overflow"))?;

    // Helper to emit parallel edge copies into target block param slots.
    let emit_edge_copies = |out: &mut Program,
                            ops: &mut Vec<SsaInst>,
                            bindings: &[SsaBinding]|
     -> Result<(), WasmError> {
        // 1. Copy sources to scratch slots so parallel semantics are preserved.
        let mut active = Vec::new();
        for (idx, b) in bindings.iter().enumerate() {
            let src_slot = val_slot[b.value.0 as usize];
            let dst_slot = val_slot[b.param.0 as usize];
            if src_slot == dst_slot {
                continue;
            }
            let ty = program.value_types[b.value.0 as usize];
            let tmp_slot = edge_scratch_base + (idx as u32) * 16;
            let loaded = emit_load_slot(out, ops, src_slot, ty)?;
            emit_store_slot(out, ops, tmp_slot, loaded, ty)?;
            active.push((tmp_slot, dst_slot, ty));
        }
        // 2. Copy scratch slots to destination param slots.
        for (tmp_slot, dst_slot, ty) in active {
            let loaded = emit_load_slot(out, ops, tmp_slot, ty)?;
            emit_store_slot(out, ops, dst_slot, loaded, ty)?;
        }
        Ok(())
    };

    // We may need split trampoline blocks for conditional branches / BrTable
    // edges that carry non-empty bindings.
    let mut trampoline_blocks: Vec<SsaBlock> = Vec::new();
    let base_block_count = program.blocks.len() as u32;

    for block in &program.blocks {
        let mut new_ops: Vec<SsaInst> = Vec::new();
        let mut new_extra: Vec<SsaOperand> = Vec::new();

        for (inst_idx, &inst) in block.ops.iter().enumerate() {
            match block.view(inst_idx, &program) {
                SsaInstView::Adapter => {
                    return Err(WasmError::internal(
                        "unexpected adapter op in public native SSA",
                    ));
                }
                SsaInstView::Value { op, result, args } => {
                    let mut reloaded = Vec::with_capacity(args.len());
                    for operand in args.iter() {
                        match operand.as_value() {
                            Some(v) => {
                                let ty = program.value_types[v.0 as usize];
                                let r = emit_load_slot(&mut out, &mut new_ops, val_slot[v.0 as usize], ty)?;
                                reloaded.push(SsaOperand::value(r));
                            }
                            None => reloaded.push(operand),
                        }
                    }
                    let new_res = if result.is_some() {
                        alloc_val(&mut out, program.value_types[result.0 as usize])
                    } else {
                        SsaValue::NONE
                    };
                    let a0 = reloaded.first().copied().unwrap_or(SsaOperand::NONE);
                    let a1 = reloaded.get(1).copied().unwrap_or(SsaOperand::NONE);
                    let extra_idx = if reloaded.len() > 2 {
                        let start = new_extra.len();
                        new_extra.extend_from_slice(&reloaded[2..]);
                        u16::try_from(start)
                            .map_err(|_| WasmError::internal("SSA extra_args overflow"))?
                    } else {
                        0
                    };
                    let pool_idx = intern_prim(&mut out.primitive_pool, op.clone())?;
                    new_ops.push(SsaInst::primitive(pool_idx, new_res, [a0, a1], extra_idx));
                    if result.is_some() {
                        let ty = program.value_types[result.0 as usize];
                        emit_store_slot(&mut out, &mut new_ops, val_slot[result.0 as usize], new_res, ty)?;
                    }
                }
                SsaInstView::Call(call) => {
                    // Reload call args on demand: when a call has more live args than
                    // the register budget, pass excess args via NativeFrameAddr spill slots
                    // in SsaCallOperandLoc/FrameSlot? Even simpler: keep all args in
                    // SsaCallArgs::live_suffix when they fit, and in lower_call_c_local /
                    // lower_call_c allow NativeFrameAddr-spilled args via FrameSlot!
                    // For now, check if we can reload directly:
                    let reload_call_args = |call_args: &SsaCallArgs,
                                                out: &mut Program,
                                                ops: &mut Vec<SsaInst>|
                     -> Result<SsaCallArgs, WasmError> {
                        for a in &call_args.live_suffix {
                            let ty = program.value_types[a.value.0 as usize];
                            let r = emit_load_slot(out, ops, val_slot[a.value.0 as usize], ty)?;
                            let dst_off = call_arg_area_base + u32::from(a.param_index) * 16;
                            emit_store_slot(out, ops, dst_off, r, ty)?;
                        }
                        let base_slot = u16::try_from(call_arg_area_base / 16)
                            .map_err(|_| WasmError::internal("native call arg slot overflow"))?;
                        Ok(SsaCallArgs {
                            frame_base: crate::middle::frame::FrameSlot(base_slot),
                            total_params: call_args.total_params,
                            param_types: call_args.param_types.clone(),
                            stack_prefix_count: call_args.total_params,
                            live_suffix: Vec::new(),
                        })
                    };

                    let new_call = match call {
                        SsaCallOp::CallDirect {
                            callee,
                            args,
                            results,
                            result_types,
                        } => SsaCallOp::CallDirect {
                            callee: *callee,
                            args: reload_call_args(args, &mut out, &mut new_ops)?,
                            results: *results,
                            result_types: result_types.clone(),
                        },
                        SsaCallOp::CallC {
                            extern_func_idx,
                            abi,
                            args,
                            results,
                            result_types,
                        } => {
                            let sret_dst = if let Some(s) = abi.sret_dst {
                                let ty = program.value_types[s.0 as usize];
                                Some(emit_load_slot(&mut out, &mut new_ops, val_slot[s.0 as usize], ty)?)
                            } else {
                                None
                            };
                            let new_args = reload_call_args(args, &mut out, &mut new_ops)?;
                            let mut new_abi = abi.clone();
                            new_abi.sret_dst = sret_dst;
                            SsaCallOp::CallC {
                                extern_func_idx: *extern_func_idx,
                                abi: new_abi,
                                args: new_args,
                                results: *results,
                                result_types: result_types.clone(),
                            }
                        }
                        SsaCallOp::CallCIndirect {
                            callee_ptr,
                            abi,
                            args,
                            results,
                            result_types,
                        } => {
                            let new_callee = match callee_ptr {
                                SsaCallOperandLoc::Live { value, ty, slot } => {
                                    let vty = program.value_types[value.0 as usize];
                                    let r = emit_load_slot(
                                        &mut out,
                                        &mut new_ops,
                                        val_slot[value.0 as usize],
                                        vty,
                                    )?;
                                    SsaCallOperandLoc::Live {
                                        value: r,
                                        ty: *ty,
                                        slot: *slot,
                                    }
                                }
                                other => other.clone(),
                            };
                            let sret_dst = if let Some(s) = abi.sret_dst {
                                let ty = program.value_types[s.0 as usize];
                                Some(emit_load_slot(&mut out, &mut new_ops, val_slot[s.0 as usize], ty)?)
                            } else {
                                None
                            };
                            let new_args = reload_call_args(args, &mut out, &mut new_ops)?;
                            let mut new_abi = abi.clone();
                            new_abi.sret_dst = sret_dst;
                            SsaCallOp::CallCIndirect {
                                callee_ptr: new_callee,
                                abi: new_abi,
                                args: new_args,
                                results: *results,
                                result_types: result_types.clone(),
                            }
                        }
                        SsaCallOp::CallIndirect { .. } | SsaCallOp::CallRef { .. } => {
                            return Err(WasmError::internal(
                                "Wasm indirect/ref call in native SSA legalization",
                            ));
                        }
                    };
                    let call_idx = out.call_ops.len() as u32;
                    if call_idx > u16::MAX as u32 {
                        return Err(WasmError::internal("SSA call_ops overflow"));
                    }
                    out.call_ops.push(new_call);
                    if inst.result.is_some() {
                        let ty = program.value_types[inst.result.0 as usize];
                        let new_res = alloc_val(&mut out, ty);
                        new_ops.push(SsaInst::call_result(call_idx, new_res));
                        emit_store_slot(
                            &mut out,
                            &mut new_ops,
                            val_slot[inst.result.0 as usize],
                            new_res,
                            ty,
                        )?;
                    } else {
                        new_ops.push(SsaInst::call(call_idx));
                    }
                }
            }
        }

        let make_trampoline = |edge: &SsaEdge,
                               out: &mut Program,
                               trampolines: &mut Vec<SsaBlock>|
         -> Result<SsaEdge, WasmError> {
            if edge.bindings.is_empty() {
                return Ok(SsaEdge {
                    target: edge.target,
                    bindings: Vec::new(),
                });
            }
            let tramp_id = crate::middle::ssa_ir::target::SsaTarget(
                base_block_count + trampolines.len() as u32,
            );
            let mut tramp_ops = Vec::new();
            emit_edge_copies(out, &mut tramp_ops, &edge.bindings)?;
            trampolines.push(SsaBlock {
                id: tramp_id,
                params: Vec::new(),
                ops: tramp_ops,
                extra_args: Vec::new(),
                terminator: SsaTerminator::Goto(SsaEdge {
                    target: edge.target,
                    bindings: Vec::new(),
                }),
            });
            Ok(SsaEdge {
                target: tramp_id,
                bindings: Vec::new(),
            })
        };

        let new_term = match &block.terminator {
            SsaTerminator::Goto(edge) => {
                emit_edge_copies(&mut out, &mut new_ops, &edge.bindings)?;
                SsaTerminator::Goto(SsaEdge {
                    target: edge.target,
                    bindings: Vec::new(),
                })
            }
            SsaTerminator::Branch {
                cond,
                then_edge,
                else_edge,
            } => {
                let cond_ty = program.value_types[cond.0 as usize];
                let new_cond =
                    emit_load_slot(&mut out, &mut new_ops, val_slot[cond.0 as usize], cond_ty)?;
                let new_then = make_trampoline(then_edge, &mut out, &mut trampoline_blocks)?;
                let new_else = make_trampoline(else_edge, &mut out, &mut trampoline_blocks)?;
                SsaTerminator::Branch {
                    cond: new_cond,
                    then_edge: new_then,
                    else_edge: new_else,
                }
            }
            SsaTerminator::BrTable { index, entries } => {
                let idx_ty = program.value_types[index.0 as usize];
                let new_idx =
                    emit_load_slot(&mut out, &mut new_ops, val_slot[index.0 as usize], idx_ty)?;
                let mut new_entries = Vec::with_capacity(entries.len());
                for e in entries {
                    new_entries.push(make_trampoline(e, &mut out, &mut trampoline_blocks)?);
                }
                SsaTerminator::BrTable {
                    index: new_idx,
                    entries: new_entries,
                }
            }
            SsaTerminator::ReturnScalar { result, results } => match result {
                SsaScalarResultLoc::Live { value, ty, slot } => {
                    let vty = program.value_types[value.0 as usize];
                    let new_val =
                        emit_load_slot(&mut out, &mut new_ops, val_slot[value.0 as usize], vty)?;
                    SsaTerminator::ReturnScalar {
                        result: SsaScalarResultLoc::Live {
                            value: new_val,
                            ty: *ty,
                            slot: *slot,
                        },
                        results: *results,
                    }
                }
                SsaScalarResultLoc::Stack { slot, ty } => SsaTerminator::ReturnScalar {
                    result: SsaScalarResultLoc::Stack {
                        slot: *slot,
                        ty: *ty,
                    },
                    results: *results,
                },
            },
            SsaTerminator::Return { results } => SsaTerminator::Return { results: *results },
            SsaTerminator::TrapUnreachable => SsaTerminator::TrapUnreachable,
            other => other.clone(),
        };

        out.blocks.push(SsaBlock {
            id: block.id,
            params: Vec::new(),
            ops: new_ops,
            extra_args: new_extra,
            terminator: new_term,
        });
    }

    for tb in trampoline_blocks {
        out.blocks.push(tb);
        if !out.block_try_scope.is_empty() {
            out.block_try_scope.push(None);
        }
    }

    let total_frame_bytes = (next_offset + 15) & !15;
    Ok((out, total_frame_bytes, param_spill_offsets))
}
