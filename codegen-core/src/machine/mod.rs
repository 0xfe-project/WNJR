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
mod lower_regalloc;
mod lower_simd;
mod lower_util;
pub mod machine_ir;
mod optimize;
mod ownership;
pub mod peephole;
pub mod validate;

#[cfg(test)]
mod lower_tests;
#[cfg(test)]
mod peephole_tests;
#[cfg(test)]
mod validate_tests;

pub(crate) use lower_const_pool::ConstPoolBuilder;
pub(crate) use lower_module::LoweredMachineModule;
pub(crate) use lower_module::{
    derive_param_locs_from_types, derive_return_abi, lower_module_with_table_dispatch_modes,
    lower_single_function_with_table_dispatch_modes, LowerFunctionInput, LowerModuleInput,
};
pub(crate) use optimize::{optimize_function, optimize_module};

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
            ssa: crate::middle::wasm_adapter::WasmSsaProgram { program: ssa, stack: Default::default() },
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
