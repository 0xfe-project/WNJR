pub(crate) use codegen_core::machine::{
    derive_param_locs_from_types, derive_return_abi, lower_module_with_table_dispatch_modes,
    lower_single_function_with_table_dispatch_modes, machine_ir, optimize_function,
    optimize_module, peephole, ConstPoolBuilder, LowerFunctionInput, LowerModuleInput,
    LoweredMachineModule,
};
