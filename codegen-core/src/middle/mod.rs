//! Middle layer: semantic Wasm IR to prepared SSA-IR.
//!
//! Ownership model:
//! - `cfg.rs` builds the explicit semantic CFG
//! - `joint_plan/` decides cache and spill policy
//! - `rewrite/` materializes the final SSA-IR

pub(crate) mod cell;
pub mod frame;
pub mod ssa_ir {
    pub use super::shared_ssa::*;
    pub use super::shared_ssa::Program as SsaProgram;
    pub mod ir {
        pub use super::super::shared_ssa::ir::*;
        pub use super::super::shared_ssa::Program as SsaProgram;
    }
}
#[path = "ssa_ir/mod.rs"]
mod shared_ssa;
pub(crate) mod wasm_types;

mod budget;
mod cfg;
mod cleanup;
mod counter_forward;
mod discipline;
mod final_signals;
mod joint_plan;
mod optimize;

pub(crate) fn optimize_ssa_program_for_machine(
    program: &mut ssa_ir::SsaProgram,
    level: crate::OptimizationLevel,
) {
    optimize::optimize_program(program, level);
}

#[doc(hidden)]
pub fn optimize_ssa_program(program: &mut ssa_ir::SsaProgram, level: crate::OptimizationLevel) {
    optimize::optimize_program(program, level);
}
mod rewrite;
mod sink_plan;

#[cfg(test)]
mod tests;

use crate::collections;
use tracked_alloc::phase_span_with_function;

use crate::{backend::BackendConfig, error::WasmError, sir::semantic_ir::SemanticProgram};

use self::{
    frame::{plan_frame_layout, FrameLayoutPlan},
    joint_plan::JointPlanner,
    ssa_ir::{ir::SsaProgram, target::SsaTarget},
    wasm_adapter::{WasmSsaProgram, WasmStackState},
};

/// Preparation input bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrepareInput {
    pub config: BackendConfig,
    pub function_index: Option<u32>,
}

/// Module-level facts the middle-end reads but semantic decode does not carry.
/// Threaded into [`prepare_function`] for the residency solver's call-class
/// split: a direct call to a local JIT body is survivable for preserved-class
/// nominated residents, everything else is a cache barrier.
///
/// INVARIANT (design §5.b): the prepared SSA is DERIVED from module facts and
/// must be RECOMPUTED, never cached, when those facts change (`instance.rs`
/// clears native code on a table-mutation revert; the recompile re-runs
/// `prepare_function`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ModuleFacts<'a> {
    /// Per-function-index locality: is callee `i` a locally-JIT-compiled
    /// function (vs an imported/host function)?
    pub is_local_func: &'a [bool],
}

/// Shared frontend output consumed by interpreter and native backends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreparedFunction {
    pub frame: FrameLayoutPlan,
    pub ssa: WasmSsaProgram,
}

pub(crate) fn prepare_function(
    input: PrepareInput,
    facts: ModuleFacts<'_>,
    semantic: SemanticProgram,
) -> Result<PreparedFunction, WasmError> {
    semantic.validate()?;
    semantic.ensure_prepare_supported()?;

    let frame = plan_frame_layout(
        semantic.local_count,
        semantic.max_stack_height,
        input.config.call_scratch_slots,
    );

    if semantic.ops.is_empty() {
        return Ok(PreparedFunction {
            frame,
            ssa: empty_program(&semantic, frame),
        });
    }

    let cfg_phase = phase_span_with_function("cfg_lower", input.function_index);
    let semantic_cfg = cfg::build_semantic_cfg(&semantic);
    drop(cfg_phase);

    let joint_plan_phase = phase_span_with_function("joint_plan", input.function_index);
    let planner = JointPlanner::build(
        &semantic,
        &semantic_cfg,
        frame,
        input.config,
        facts.is_local_func,
    )?;
    let preferred_preserved: collections::Vec<bool> =
        planner.preferred_preserved().iter().copied().collect();
    drop(joint_plan_phase);

    let rewrite_cfg = rewrite::RewriteCfg::from_semantic_cfg(&semantic_cfg);
    drop(semantic_cfg);

    let ssa_emit_phase = phase_span_with_function("ssa_emit", input.function_index);
    let mut ssa = rewrite::rewrite_function(semantic, &rewrite_cfg, planner, frame, input.config)?;
    drop(ssa_emit_phase);
    // Nothing past rewrite_function reads semantic_cfg, so release the compact
    // rewrite CFG before running cleanup / optimize / sink / validate.
    drop(rewrite_cfg);

    let ssa_cleanup_phase = phase_span_with_function("ssa_cleanup", input.function_index);
    cleanup::cleanup_program(&mut ssa);
    drop(ssa_cleanup_phase);

    let ssa_opt_phase = phase_span_with_function("ssa_opt", input.function_index);
    optimize::optimize_program(&mut ssa, input.config.optimization_level);
    counter_forward::forward_bounded_counters(&mut ssa);
    drop(ssa_opt_phase);

    let ssa_sink_phase = phase_span_with_function("ssa_sink", input.function_index);
    sink_plan::plan_sinks(&mut ssa);
    drop(ssa_sink_phase);

    // Derive the machine-facing entry requirement rows over the FINAL SSA (the
    // exact program the machine lowers, after cleanup merges + optimize +
    // sink). Deriving them at plan time is unfaithful: a goto-successor merge
    // folds a slot's first-touch across the block boundary a per-plan-block
    // row cannot see. The preserved-class bit is different: it is the solver's
    // own nomination (the residency was priced with it and the plan's call
    // survival obeys it), so it is published from the plan, not re-derived.
    ssa.stack.block_entry_cache_requirements = final_signals::derive_entry_cache_requirements(&ssa);
    ssa.stack.preferred_preserved = preferred_preserved;

    shrink_prepared_ssa_storage(&mut ssa);

    let ssa_validate_phase = phase_span_with_function("ssa_validate", input.function_index);
    ssa.validate()?;
    drop(ssa_validate_phase);

    Ok(PreparedFunction {
        frame,
        ssa,
    })
}

fn shrink_prepared_ssa_storage(ssa: &mut WasmSsaProgram) {
    ssa.blocks.shrink_to_fit();
    for block in &mut ssa.blocks {
        block.params.shrink_to_fit();
        block.ops.shrink_to_fit();
        block.extra_args.shrink_to_fit();
    }
    ssa.stack.cell_types.shrink_to_fit();
    ssa.result_types.shrink_to_fit();
    ssa.stack.cell_info.shrink_to_fit();
    ssa.stack.block_entry_cached_cells.shrink_to_fit();
    for slots in &mut ssa.stack.block_entry_cached_cells {
        slots.shrink_to_fit();
    }
    ssa.stack.block_entry_cache_requirements.shrink_to_fit();
    for reqs in &mut ssa.stack.block_entry_cache_requirements {
        reqs.shrink_to_fit();
    }
    ssa.value_types.shrink_to_fit();
    ssa.stack.value_sink_cell.shrink_to_fit();
    ssa.const_pool.shrink_to_fit();
    ssa.primitive_pool.shrink_to_fit();
    ssa.call_ops.shrink_to_fit();
}

fn empty_program(semantic: &SemanticProgram, frame: FrameLayoutPlan) -> WasmSsaProgram {
    WasmSsaProgram {
        program: SsaProgram {
            entry: SsaTarget(0),
            blocks: collections::Vec::new(),
            result_types: semantic
                .result_types
                .iter()
                .copied()
                .map(crate::middle::wasm_adapter::from_wasm)
                .collect(),
            value_types: collections::Vec::new(),
            const_pool: collections::Vec::new(),
            primitive_pool: collections::Vec::new(),
            call_ops: collections::Vec::new(),
            try_scopes: collections::Vec::new(),
            block_try_scope: collections::Vec::new(),
        },
        stack: WasmStackState {
            cell_types: semantic
                .local_types
                .iter()
                .copied()
                .map(crate::middle::wasm_adapter::from_wasm)
                .collect(),
            cell_info: collections::vec![Default::default(); semantic.local_count as usize],
            block_entry_cached_cells: collections::Vec::new(),
            block_entry_cache_requirements: collections::Vec::new(),
            preferred_preserved: collections::Vec::new(),
            cell_homes: (0..semantic.local_count)
                .map(|i| frame.local_slot(i))
                .collect(),
            value_sink_cell: collections::Vec::new(),
        },
    }
}

pub(crate) mod wasm_adapter;
