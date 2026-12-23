//! Machine layer: SSA-IR → MachineIR lowering and transforms.
//!
//! This layer sits between the middle layer (`middle/`) and the architecture
//! backends (`arch/`). It owns:
//! - `machine_ir/` — the MachineIR contract definitions consumed by `arch/`
//! - `lower_*` modules — the lowering passes that transform SSA-IR into MachineIR
//! - MachineIR transforms (peephole optimization, validation)

mod block_lists;
mod call_abi;
mod gp32;
#[cfg(any())]
pub mod low32_liveness;
mod lower_cache_layout;
mod lower_call;
mod lower_cells;
mod lower_const_pool;
mod lower_context;
mod lower_i64;
mod lower_i64_gp64;
mod lower_inst;
mod lower_leaf_arith;
mod lower_leaf_special;
mod lower_module;
mod lower_native;
mod lower_regalloc;
mod lower_simd;
mod lower_util;
pub mod machine_ir;
mod optimize;
mod ownership;
pub mod peephole;
pub mod regalloc;
pub mod validate;

#[cfg(test)]
mod lower_tests;
#[cfg(test)]
mod peephole_tests;
#[cfg(test)]
mod validate_tests;

pub use lower_const_pool::ConstPoolBuilder;
pub use lower_module::LoweredMachineModule;
pub use lower_native::{lower_native_ssa_module, LoweredNativeMachineModule, NativeMachineFunctionMeta};
pub use lower_module::{
    derive_param_locs_from_types, derive_return_abi, lower_module_with_table_dispatch_modes,
    lower_single_function_with_table_dispatch_modes, LowerFunctionInput, LowerModuleInput,
};
pub use optimize::{optimize_function, optimize_function_with_regalloc, optimize_module};
pub use regalloc::{FunctionRegallocRecord, RegallocOutcome, RegallocRunConfig, SpillArea};

/// Compile a standalone SSA function through shared lowering and object emission.
/// The SSA uses the selected target's ABI and may not reference other functions.
pub fn compile_ssa_to_object(
    target: crate::target::TargetSpec,
    level: crate::OptimizationLevel,
    frame: crate::middle::frame::FrameLayoutPlan,
    mut ssa: crate::middle::ssa_ir::SsaProgram,
) -> Result<crate::object::CompiledObject, crate::error::CodegenError> {
    use machine_ir::MachineFuncId;
    crate::middle::ssa_ir::validate_program(&ssa)?;
    if !ssa.call_ops.is_empty()
        || ssa.blocks.iter().any(|block| {
            matches!(
                block.terminator,
                crate::middle::ssa_ir::SsaTerminator::TailCallDirect { .. }
                    | crate::middle::ssa_ir::SsaTerminator::TailCallIndirect { .. }
                    | crate::middle::ssa_ir::SsaTerminator::TailCallRef { .. }
            )
        })
    {
        return Err(crate::error::CodegenError::invalid(
            "standalone SSA compilation does not support calls",
        ));
    }
    let result_count = u16::try_from(ssa.result_types.len())
        .map_err(|_| crate::error::CodegenError::invalid("SSA result count exceeds u16"))?;
    let mut backend = target.backend_config();
    backend.optimization_level = level;
    crate::middle::optimize_ssa_program_for_machine(&mut ssa, level);
    let mut lowered = lower_module_with_table_dispatch_modes(
        LowerModuleInput {
            backend,
            functions: crate::collections::vec![LowerFunctionInput {
                id: MachineFuncId(0),
                frame,
                result_count,
                ssa: crate::middle::wasm_adapter::WasmSsaProgram {
                    program: ssa,
                    stack: Default::default()
                },
            }],
            use_guard_pages: false,
            use_stack_guard_pages: false,
        },
        &[],
        crate::runtime_abi::SelfAbsoluteFunctionRange::default(),
    )?;
    optimize_module(&mut lowered.module);
    crate::arch::compile_module_to_object(target, &lowered.module, &lowered.abi)
}

/// Lower one already-validated SSA program through the production MachineIR path.
#[doc(hidden)]
pub fn lower_ssa_for_testing(
    backend: crate::backend::BackendConfig,
    id: machine_ir::MachineFuncId,
    frame: crate::middle::frame::FrameLayoutPlan,
    mut ssa: crate::middle::ssa_ir::SsaProgram,
    result_count: u16,
) -> Result<machine_ir::MachineFunction, crate::error::WasmError> {
    crate::middle::ssa_ir::validate_program(&ssa)?;
    crate::middle::optimize_ssa_program_for_machine(&mut ssa, backend.optimization_level);
    let mut runtime =
        crate::collections::vec![machine_ir::MachineFunctionAbi::default(); id.0 as usize + 1];
    let local_functions = crate::collections::vec![false; runtime.len()];
    let mut const_pool = ConstPoolBuilder::new();
    let (mut function, _) = lower_module::lower_single_function_with_table_dispatch_modes(
        backend,
        LowerFunctionInput {
            id,
            frame,
            ssa: crate::middle::wasm_adapter::WasmSsaProgram {
                program: ssa,
                stack: Default::default(),
            },
            result_count,
        },
        &mut runtime,
        &local_functions,
        &[],
        crate::runtime_abi::SelfAbsoluteFunctionRange::default(),
        &mut const_pool,
        false,
        false,
    )?;
    optimize_function(&mut function, backend);
    Ok(function)
}
