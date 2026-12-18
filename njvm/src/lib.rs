//! Native NJVM v2 frontend. No Wasm representation or runtime is involved.
#![no_std]
pub use codegen_core::OptimizationLevel;
use codegen_core::{native, CodegenError, CompiledObject, TargetSpec};
use njvm_ir::{AbiType, CallCSig, ExternFunc, Module, Op};

/// Compile a flat module to a single relocatable text section. Entry points use
/// the target C ABI. The caller owns the libc jmp_buf passed to Setjmp/Longjmp.
pub fn compile(target: TargetSpec, input: &Module) -> Result<CompiledObject, CodegenError> {
    compile_with_optimization(target, input, OptimizationLevel::O0)
}

/// Compile a relocatable native object using the selected optimization policy.
pub fn compile_with_optimization(
    target: TargetSpec,
    input: &Module,
    level: OptimizationLevel,
) -> Result<CompiledObject, CodegenError> {
    let mut m = njvm_ir::computed_goto::lower_module(input)
        .map_err(|_| CodegenError::invalid("invalid computed goto"))?;
    njvm_ir::verify_module(&m).map_err(|_| CodegenError::invalid("invalid NJVM module"))?;
    // No wrapper around setjmp: the saved PC and SP must belong to this frame.
    let mut libc = [None, None];
    for f in &mut m.functions {
        for op in core::mem::take(&mut f.body) {
            let (buf, val, dest) = match op {
                Op::Setjmp { buf, dest } => (buf, None, Some(dest)),
                Op::Longjmp { buf, val } => (buf, Some(val), None),
                _ => {
                    f.body.push(op);
                    continue;
                }
            };
            let long = val.is_some();
            let func_idx = *libc[long as usize].get_or_insert_with(|| {
                let sig = m.call_c_sigs.len() as u32;
                let mut signature = CallCSig {
                    params: Default::default(),
                    ret: if long { AbiType::Void } else { AbiType::I32 },
                    fixed_args: None,
                };
                signature.params.push(AbiType::Ptr);
                if long {
                    signature.params.push(AbiType::I32)
                }
                m.call_c_sigs.push(signature);
                let id = m.extern_funcs.len() as u32;
                m.extern_funcs.push(ExternFunc {
                    name: if long { "longjmp" } else { "setjmp" }.into(),
                    sig,
                });
                id
            });
            f.body.push(Op::CallC {
                func_idx,
                sig_override: None,
                args: core::iter::once(buf).chain(val).collect(),
                sret_dst: None,
                ret_local: dest,
            });
            if long {
                f.body.push(Op::Unreachable)
            }
        }
    }
    let opt_level = match level {
        OptimizationLevel::O0 => njvm_ir::opt::Level::O0,
        OptimizationLevel::O1 => njvm_ir::opt::Level::O1,
        OptimizationLevel::O2 => njvm_ir::opt::Level::O2,
        OptimizationLevel::O3 => njvm_ir::opt::Level::O3,
    };
    njvm_ir::opt::optimize_module(&mut m, opt_level);
    native::compile_module_with_optimization(target, &m, level)
}

