//! Wasm32 lowering for NJVM v2 `CallC` / `CallCIndirect`.
//!
//! Lowers platform-independent C calls into standard Wasm32 named imports
//! (`env.<name>`) and `Op::Call` / `Expr::Call` / `Op::CallIndirect` /
//! `Expr::CallIndirect`:
//! - Scalar/pointer/V128 params and returns map directly to Wasm32 stack values
//!   (narrow integer ABI types widen to `I32` across the Wasm boundary).
//! - `AbiType::Struct(_)` params pass their `Type::Ptr` (`i32`) buffer pointer.
//! - `AbiType::Struct(_)` returns pass `sret_dst` as an implicit leading `Type::Ptr`
//!   argument and return `()`.
//! - Variadic signatures (`fixed_args: Some(k)`) take the `k` fixed arguments
//!   followed by a trailing `Type::Ptr` `va_buf` pointer (`0` when no varargs are
//!   passed; otherwise packed on the shadow stack via `Module::stack_pointer`).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;

use crate::collections::Vec;
use crate::expr::Expr;
use crate::module::{CallCSig, ExportKind, Function, FunctionType, Import, ImportKind, Module};
use crate::op::{Catch, Op};
use crate::types::{AbiType, BinaryOp, ConstVal, MemType, Type};

/// Error returned by [`lower_module`] when lowering `CallC` / `CallCIndirect` to Wasm32.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallCLowerError {
    /// `njvm-link` only supports Wasm32 modules (`ptr_bytes == 4`).
    Wasm32TargetRequired,
    /// `CallC` references an out-of-range `Module::extern_funcs` index.
    ExternFuncOutOfRange { idx: u32, count: u32 },
    /// `CallC` / `CallCIndirect` references an out-of-range `Module::call_c_sigs` index.
    CallCSigOutOfRange { idx: u32, count: u32 },
    /// `CallCSig::fixed_args` exceeds `params.len()`.
    FixedArgsOutOfRange { fixed_args: u32, param_count: u32 },
    /// `AbiType::Void` appeared in a parameter position.
    VoidParam,
    /// Struct return requires `sret_dst: Some(_)` and `ret_local: None`.
    SretMismatch,
    /// Variadic call with >= 1 variadic argument requires `Module::stack_pointer`.
    MissingStackPointerForVarargs,
    /// `Module::stack_pointer` global index is out of range.
    StackPointerOutOfRange { idx: u32 },
}

impl core::fmt::Display for CallCLowerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CallCLowerError::Wasm32TargetRequired => {
                write!(f, "Wasm32 target (ptr_bytes == 4) is required")
            }
            CallCLowerError::ExternFuncOutOfRange { idx, count } => {
                write!(f, "extern func {idx} out of range (count {count})")
            }
            CallCLowerError::CallCSigOutOfRange { idx, count } => {
                write!(f, "call_c sig {idx} out of range (count {count})")
            }
            CallCLowerError::FixedArgsOutOfRange {
                fixed_args,
                param_count,
            } => write!(
                f,
                "call_c fixed_args {fixed_args} exceeds param count {param_count}"
            ),
            CallCLowerError::VoidParam => write!(f, "AbiType::Void cannot appear as a parameter"),
            CallCLowerError::SretMismatch => write!(f, "CallC sret_dst/ret_local mismatch"),
            CallCLowerError::MissingStackPointerForVarargs => write!(
                f,
                "variadic CallC with varargs on Wasm32 requires Module::stack_pointer"
            ),
            CallCLowerError::StackPointerOutOfRange { idx } => {
                write!(f, "Module::stack_pointer global {idx} out of range")
            }
        }
    }
}

/// Returns true if the module declares any `extern_funcs` or contains any
/// `CallC` / `CallCIndirect` op or expression.
pub fn needs_lowering(module: &Module) -> bool {
    if !module.extern_funcs.is_empty() {
        return true;
    }
    module.functions.iter().any(|f| ops_have_call_c(&f.body))
}

fn ops_have_call_c(ops: &[Op]) -> bool {
    ops.iter().any(op_has_call_c)
}

fn op_has_call_c(op: &Op) -> bool {
    match op {
        Op::CallC { .. } | Op::CallCIndirect { .. } => true,
        Op::JmpIf { cond, .. } | Op::GotoIndirect { target: cond } => expr_has_call_c(cond),
        Op::BrTable { index, .. } => expr_has_call_c(index),
        Op::Store { ptr, val, .. } => expr_has_call_c(ptr) || expr_has_call_c(val),
        Op::SimdStoreLane { ptr, vec, .. } => expr_has_call_c(ptr) || expr_has_call_c(vec),
        Op::Block { body } | Op::Loop { body } => ops_have_call_c(body),
        Op::If {
            cond,
            then_body,
            else_body,
        } => expr_has_call_c(cond) || ops_have_call_c(then_body) || ops_have_call_c(else_body),
        Op::Return { vals } | Op::Call { args: vals, .. } | Op::Throw { args: vals, .. } => {
            vals.iter().any(expr_has_call_c)
        }
        Op::Switch {
            scrutinee,
            cases,
            default,
        } => {
            expr_has_call_c(scrutinee)
                || cases.iter().any(|(_, b)| ops_have_call_c(b))
                || ops_have_call_c(default)
        }
        Op::TypeSwitch { scrutinee, cases } => {
            expr_has_call_c(scrutinee) || cases.iter().any(|(_, b)| ops_have_call_c(b))
        }
        Op::CallIndirect { callee, args, .. } => {
            expr_has_call_c(callee) || args.iter().any(expr_has_call_c)
        }
        Op::TryTable { body, catches } => {
            ops_have_call_c(body) || catches.iter().any(|c| ops_have_call_c(&c.body))
        }
        Op::Setjmp { buf, .. } => expr_has_call_c(buf),
        Op::Longjmp { buf, val } => expr_has_call_c(buf) || expr_has_call_c(val),
        Op::Await { channel, fallback } => expr_has_call_c(channel) || ops_have_call_c(fallback),
        Op::Yield { val } | Op::LocalSet { val, .. } | Op::GlobalSet { val, .. } | Op::Drop { val } => {
            expr_has_call_c(val)
        }
        Op::MemoryCopy { dest, src, len }
        | Op::MemoryInit { dest, src, len, .. } => {
            expr_has_call_c(dest) || expr_has_call_c(src) || expr_has_call_c(len)
        }
        Op::MemoryFill { dest, val, len } => {
            expr_has_call_c(dest) || expr_has_call_c(val) || expr_has_call_c(len)
        }
        Op::MemoryGrow { delta } => expr_has_call_c(delta),
        Op::Atomic {
            ptr,
            val,
            replacement,
            ..
        } => {
            ptr.as_ref().is_some_and(expr_has_call_c)
                || val.as_ref().is_some_and(expr_has_call_c)
                || replacement.as_ref().is_some_and(expr_has_call_c)
        }
        Op::Syscall { nr, args, .. } => expr_has_call_c(nr) || args.iter().any(expr_has_call_c),
        Op::Label { .. }
        | Op::Jmp { .. }
        | Op::Unreachable
        | Op::DataDrop { .. }
        | Op::MemorySize
        | Op::Const { .. }
        | Op::Nop => false,
    }
}

fn expr_has_call_c(expr: &Expr) -> bool {
    match expr {
        Expr::CallC { .. } | Expr::CallCIndirect { .. } => true,
        Expr::Binary { lhs, rhs, .. }
        | Expr::SimdBinary { lhs, rhs, .. }
        | Expr::SimdShuffle { lhs, rhs, .. } => expr_has_call_c(lhs) || expr_has_call_c(rhs),
        Expr::Unary { val, .. }
        | Expr::Convert { val, .. }
        | Expr::Load { ptr: val, .. }
        | Expr::LocalTee { val, .. }
        | Expr::MemoryGrow { delta: val }
        | Expr::SimdUnary { val, .. }
        | Expr::SimdSplat { val, .. }
        | Expr::SimdExtractLane { vec: val, .. }
        | Expr::SimdLoadExt { ptr: val, .. } => expr_has_call_c(val),
        Expr::Select {
            cond,
            then_val,
            else_val,
        } => expr_has_call_c(cond) || expr_has_call_c(then_val) || expr_has_call_c(else_val),
        Expr::SimdTernary { a, b, c, .. } => {
            expr_has_call_c(a) || expr_has_call_c(b) || expr_has_call_c(c)
        }
        Expr::SimdShift { vec, shift, .. } => expr_has_call_c(vec) || expr_has_call_c(shift),
        Expr::SimdReplaceLane { vec, val, .. } => expr_has_call_c(vec) || expr_has_call_c(val),
        Expr::SimdLoadLane { ptr, vec, .. } => expr_has_call_c(ptr) || expr_has_call_c(vec),
        Expr::Call { args, .. } => args.iter().any(expr_has_call_c),
        Expr::CallIndirect { callee, args, .. } => {
            expr_has_call_c(callee) || args.iter().any(expr_has_call_c)
        }
        Expr::Const { .. }
        | Expr::LocalGet(_)
        | Expr::GlobalGet(_)
        | Expr::MemorySize
        | Expr::LabelAddr(_)
        | Expr::ExternGlobalAddr(_) => false,
    }
}

fn is_narrow(ty: Type) -> bool {
    matches!(ty, Type::I8 | Type::U8 | Type::I16 | Type::U16)
}

fn abi_param_to_wasm_type(ty: AbiType) -> Result<Type, CallCLowerError> {
    match ty {
        AbiType::Void => Err(CallCLowerError::VoidParam),
        AbiType::I8 | AbiType::U8 | AbiType::I16 | AbiType::U16 | AbiType::I32 => Ok(Type::I32),
        AbiType::U32 => Ok(Type::U32),
        AbiType::I64 => Ok(Type::I64),
        AbiType::U64 => Ok(Type::U64),
        AbiType::F32 => Ok(Type::F32),
        AbiType::F64 => Ok(Type::F64),
        AbiType::Ptr | AbiType::Struct(_) => Ok(Type::Ptr),
        AbiType::V128 => Ok(Type::V128),
    }
}

fn abi_ret_to_wasm_results(ty: AbiType) -> Vec<Type> {
    match ty {
        AbiType::Void | AbiType::Struct(_) => Vec::new(),
        AbiType::I8 | AbiType::U8 | AbiType::I16 | AbiType::U16 | AbiType::I32 => vec![Type::I32],
        AbiType::U32 => vec![Type::U32],
        AbiType::I64 => vec![Type::I64],
        AbiType::U64 => vec![Type::U64],
        AbiType::F32 => vec![Type::F32],
        AbiType::F64 => vec![Type::F64],
        AbiType::Ptr => vec![Type::Ptr],
        AbiType::V128 => vec![Type::V128],
    }
}

fn call_c_sig_to_wasm_fn_type(sig: &CallCSig) -> Result<FunctionType, CallCLowerError> {
    let mut params = Vec::new();
    if matches!(sig.ret, AbiType::Struct(_)) {
        params.push(Type::Ptr);
    }
    if let Some(fixed) = sig.fixed_args {
        if fixed as usize > sig.params.len() {
            return Err(CallCLowerError::FixedArgsOutOfRange {
                fixed_args: fixed,
                param_count: sig.params.len() as u32,
            });
        }
        for &p in &sig.params[..fixed as usize] {
            params.push(abi_param_to_wasm_type(p)?);
        }
        params.push(Type::Ptr);
    } else {
        for &p in &sig.params {
            params.push(abi_param_to_wasm_type(p)?);
        }
    }
    let results = abi_ret_to_wasm_results(sig.ret);
    Ok(FunctionType { params, results })
}

fn intern_type(types: &mut Vec<FunctionType>, ft: FunctionType) -> u32 {
    if let Some(pos) = types.iter().position(|t| *t == ft) {
        return pos as u32;
    }
    let idx = types.len() as u32;
    types.push(ft);
    idx
}

fn find_global_type(module: &Module, idx: u32) -> Option<Type> {
    let mut cur = 0u32;
    for imp in &module.imports {
        if let ImportKind::Global(gt) = &imp.kind {
            if cur == idx {
                return Some(gt.ty);
            }
            cur += 1;
        }
    }
    let def_idx = (idx - cur) as usize;
    module.globals.get(def_idx).map(|g| g.ty.ty)
}

/// Lower all `CallC` / `CallCIndirect` instructions and `extern_funcs` in `module`
/// into standard Wasm32 named imports (`env.<name>`) and direct/indirect Wasm calls.
pub fn lower_module(module: &Module) -> Result<Module, CallCLowerError> {
    if !module.target_layout.is_wasm32() || module.target_layout.ptr_bytes != 4 {
        return Err(CallCLowerError::Wasm32TargetRequired);
    }
    if !needs_lowering(module) {
        return Ok(module.clone());
    }

    let mut out = module.clone();
    let orig_imported_funcs = out.imported_functions();
    let mut next_import_func_idx = orig_imported_funcs;
    let mut added_imports = 0u32;

    // Map each Module::extern_funcs[i] to its Wasm function index.
    let mut extern_func_wasm_idx: Vec<u32> = Vec::with_capacity(module.extern_funcs.len());
    for ef in &module.extern_funcs {
        let sig = module
            .call_c_sigs
            .get(ef.sig as usize)
            .ok_or(CallCLowerError::CallCSigOutOfRange {
                idx: ef.sig,
                count: module.call_c_sigs.len() as u32,
            })?;
        let wasm_ft = call_c_sig_to_wasm_fn_type(sig)?;

        // Reuse an existing "env".<name> function import if it has the exact same signature.
        let mut existing = None;
        let mut imp_func_idx = 0u32;
        for imp in &out.imports {
            if let ImportKind::Function(t_idx) = imp.kind {
                if imp.module == "env"
                    && imp.name == ef.name
                    && out.types.get(t_idx as usize) == Some(&wasm_ft)
                {
                    existing = Some(imp_func_idx);
                    break;
                }
                imp_func_idx += 1;
            }
        }

        if let Some(idx) = existing {
            extern_func_wasm_idx.push(idx);
        } else {
            let type_idx = intern_type(&mut out.types, wasm_ft);
            out.imports.push(Import {
                module: String::from("env"),
                name: ef.name.clone(),
                kind: ImportKind::Function(type_idx),
            });
            extern_func_wasm_idx.push(next_import_func_idx);
            next_import_func_idx += 1;
            added_imports += 1;
        }
    }

    // Shift module-level defined function references if new imports were added.
    if added_imports > 0 {
        for exp in &mut out.exports {
            if exp.kind == ExportKind::Function && exp.index >= orig_imported_funcs {
                exp.index += added_imports;
            }
        }
        if let Some(start) = &mut out.start {
            if *start >= orig_imported_funcs {
                *start += added_imports;
            }
        }
        for elem in &mut out.elements {
            for f in &mut elem.funcs {
                if *f >= orig_imported_funcs {
                    *f += added_imports;
                }
            }
        }
        for fixup in &mut out.data_label_fixups {
            if fixup.function >= orig_imported_funcs {
                fixup.function += added_imports;
            }
        }
    }

    let sp_info = match out.stack_pointer {
        Some(idx) => Some((
            idx,
            find_global_type(&out, idx).ok_or(CallCLowerError::StackPointerOutOfRange { idx })?,
        )),
        None => None,
    };

    // Rewrite all function bodies.
    let mut functions = Vec::with_capacity(out.functions.len());
    for func in out.functions {
        let mut lowerer = FnLowerer {
            call_c_sigs: &module.call_c_sigs,
            extern_funcs: &module.extern_funcs,
            extern_func_wasm_idx: &extern_func_wasm_idx,
            types: &mut out.types,
            orig_imported_funcs,
            added_imports,
            sp_info,
            params_len: func.params.len() as u32,
            locals: func.locals,
        };
        let body = lowerer.lower_ops(func.body)?;
        functions.push(Function {
            params: func.params,
            results: func.results,
            locals: lowerer.locals,
            body,
        });
    }
    out.functions = functions;
    out.extern_funcs.clear();

    Ok(out)
}

struct FnLowerer<'a> {
    call_c_sigs: &'a [CallCSig],
    extern_funcs: &'a [crate::module::ExternFunc],
    extern_func_wasm_idx: &'a [u32],
    types: &'a mut Vec<FunctionType>,
    orig_imported_funcs: u32,
    added_imports: u32,
    sp_info: Option<(u32, Type)>,
    params_len: u32,
    locals: Vec<Type>,
}

impl<'a> FnLowerer<'a> {
    fn alloc_local(&mut self, ty: Type) -> u32 {
        let idx = self.params_len + self.locals.len() as u32;
        self.locals.push(ty);
        idx
    }

    fn shift_func_idx(&self, idx: u32) -> u32 {
        if idx >= self.orig_imported_funcs {
            idx + self.added_imports
        } else {
            idx
        }
    }

    fn resolve_sig(
        &self,
        func_idx: u32,
        sig_override: Option<u32>,
    ) -> Result<(u32, &'a CallCSig), CallCLowerError> {
        let ef = self
            .extern_funcs
            .get(func_idx as usize)
            .ok_or(CallCLowerError::ExternFuncOutOfRange {
                idx: func_idx,
                count: self.extern_funcs.len() as u32,
            })?;
        let sig_idx = sig_override.unwrap_or(ef.sig);
        let sig = self
            .call_c_sigs
            .get(sig_idx as usize)
            .ok_or(CallCLowerError::CallCSigOutOfRange {
                idx: sig_idx,
                count: self.call_c_sigs.len() as u32,
            })?;
        Ok((self.extern_func_wasm_idx[func_idx as usize], sig))
    }

    fn resolve_indirect_sig(&self, sig_idx: u32) -> Result<&'a CallCSig, CallCLowerError> {
        self.call_c_sigs
            .get(sig_idx as usize)
            .ok_or(CallCLowerError::CallCSigOutOfRange {
                idx: sig_idx,
                count: self.call_c_sigs.len() as u32,
            })
    }

    fn widen_arg(arg: Expr, abi: AbiType) -> Expr {
        match abi.to_ir_type() {
            Some(t) if is_narrow(t) => Expr::Convert {
                from: t,
                to: Type::I32,
                val: Box::new(arg),
            },
            _ => arg,
        }
    }

    fn narrow_ret(expr: Expr, abi: AbiType) -> Expr {
        match abi.to_ir_type() {
            Some(t) if is_narrow(t) => Expr::Convert {
                from: Type::I32,
                to: t,
                val: Box::new(expr),
            },
            _ => expr,
        }
    }

    fn lower_ops(&mut self, ops: Vec<Op>) -> Result<Vec<Op>, CallCLowerError> {
        let mut out = Vec::with_capacity(ops.len());
        for op in ops {
            self.lower_op(op, &mut out)?;
        }
        Ok(out)
    }

    fn prepare_call_c_args(
        &mut self,
        sig: &CallCSig,
        args: Vec<Expr>,
        sret_dst: Option<Expr>,
        out: &mut Vec<Op>,
    ) -> Result<(Vec<Expr>, Option<Op>), CallCLowerError> {
        let mut lowered_args = Vec::with_capacity(args.len());
        for a in args {
            lowered_args.push(self.lower_expr(a, out)?);
        }
        let lowered_sret = match sret_dst {
            Some(dst) => Some(self.lower_expr(dst, out)?),
            None => None,
        };

        if let Some(fixed) = sig.fixed_args {
            let k = fixed as usize;
            if k > sig.params.len() || k > lowered_args.len() {
                return Err(CallCLowerError::FixedArgsOutOfRange {
                    fixed_args: fixed,
                    param_count: sig.params.len() as u32,
                });
            }
            let var_args: Vec<Expr> = lowered_args.split_off(k);
            let fixed_args = lowered_args;
            let nvar = var_args.len();

            if nvar == 0 {
                let mut call_args = Vec::with_capacity(k + 2);
                if let Some(sret) = lowered_sret {
                    call_args.push(sret);
                }
                for (a, &abi) in fixed_args.into_iter().zip(sig.params[..k].iter()) {
                    call_args.push(Self::widen_arg(a, abi));
                }
                call_args.push(Expr::Const {
                    ty: Type::Ptr,
                    val: ConstVal::I32(0),
                });
                return Ok((call_args, None));
            }

            let Some((sp_idx, sp_ty)) = self.sp_info else {
                return Err(CallCLowerError::MissingStackPointerForVarargs);
            };

            // Evaluate fixed args into locals first (preserve left-to-right order).
            let mut fixed_locals = Vec::with_capacity(k);
            for (a, &abi) in fixed_args.into_iter().zip(sig.params[..k].iter()) {
                let ty = abi_param_to_wasm_type(abi)?;
                let l = self.alloc_local(ty);
                out.push(Op::LocalSet {
                    idx: l,
                    val: Self::widen_arg(a, abi),
                });
                fixed_locals.push(l);
            }

            // Evaluate varargs into locals before modifying SP.
            let mut var_locals = Vec::with_capacity(nvar);
            let mut var_abis = Vec::with_capacity(nvar);
            for (a, &abi) in var_args.into_iter().zip(sig.params[k..].iter()) {
                let ty = abi_param_to_wasm_type(abi)?;
                let l = self.alloc_local(ty);
                out.push(Op::LocalSet {
                    idx: l,
                    val: Self::widen_arg(a, abi),
                });
                var_locals.push(l);
                var_abis.push(abi);
            }

            // Compute va_buf layout (8-byte slots, 16-byte for V128).
            let mut offsets = Vec::with_capacity(nvar);
            let mut cur_off = 0u32;
            for &abi in &var_abis {
                let (slot_size, slot_align) = match abi {
                    AbiType::V128 => (16u32, 16u32),
                    _ => (8u32, 8u32),
                };
                cur_off = (cur_off + slot_align - 1) & !(slot_align - 1);
                offsets.push(cur_off);
                cur_off += slot_size;
            }
            let va_bytes = (cur_off + 15) & !15;

            // sp = sp - va_bytes; va_buf = sp
            out.push(Op::GlobalSet {
                idx: sp_idx,
                val: Expr::binary(
                    BinaryOp::Sub,
                    Expr::GlobalGet(sp_idx),
                    Expr::Const {
                        ty: sp_ty,
                        val: ConstVal::I32(va_bytes as i32),
                    },
                    sp_ty,
                ),
            });
            let va_buf_local = self.alloc_local(Type::Ptr);
            let sp_as_ptr = if sp_ty == Type::Ptr {
                Expr::GlobalGet(sp_idx)
            } else {
                Expr::Convert {
                    from: sp_ty,
                    to: Type::Ptr,
                    val: Box::new(Expr::GlobalGet(sp_idx)),
                }
            };
            out.push(Op::LocalSet {
                idx: va_buf_local,
                val: sp_as_ptr,
            });

            // Store each vararg into va_buf.
            for ((&l, &abi), &off) in var_locals.iter().zip(var_abis.iter()).zip(offsets.iter()) {
                let mem_ty = match abi {
                    AbiType::I8
                    | AbiType::U8
                    | AbiType::I16
                    | AbiType::U16
                    | AbiType::I32
                    | AbiType::U32 => MemType::I32,
                    AbiType::I64 | AbiType::U64 => MemType::I64,
                    AbiType::F32 => MemType::F32,
                    AbiType::F64 => MemType::F64,
                    AbiType::Ptr | AbiType::Struct(_) => MemType::Ptr,
                    AbiType::V128 => MemType::V128,
                    AbiType::Void => return Err(CallCLowerError::VoidParam),
                };
                out.push(Op::Store {
                    ty: mem_ty,
                    ptr: Expr::LocalGet(va_buf_local),
                    val: Expr::LocalGet(l),
                    offset: off,
                    align: 0,
                });
            }

            let mut call_args = Vec::with_capacity(k + 2);
            if let Some(sret) = lowered_sret {
                call_args.push(sret);
            }
            for l in fixed_locals {
                call_args.push(Expr::LocalGet(l));
            }
            call_args.push(Expr::LocalGet(va_buf_local));

            let cleanup = Op::GlobalSet {
                idx: sp_idx,
                val: Expr::binary(
                    BinaryOp::Add,
                    Expr::GlobalGet(sp_idx),
                    Expr::Const {
                        ty: sp_ty,
                        val: ConstVal::I32(va_bytes as i32),
                    },
                    sp_ty,
                ),
            };
            Ok((call_args, Some(cleanup)))
        } else {
            let mut call_args = Vec::with_capacity(lowered_args.len() + 1);
            if let Some(sret) = lowered_sret {
                call_args.push(sret);
            }
            for (a, &abi) in lowered_args.into_iter().zip(sig.params.iter()) {
                call_args.push(Self::widen_arg(a, abi));
            }
            Ok((call_args, None))
        }
    }

    fn lower_op(&mut self, op: Op, out: &mut Vec<Op>) -> Result<(), CallCLowerError> {
        match op {
            Op::CallC {
                func_idx,
                sig_override,
                args,
                sret_dst,
                ret_local,
            } => {
                let (wasm_func_idx, sig) = self.resolve_sig(func_idx, sig_override)?;
                match sig.ret {
                    AbiType::Struct(_) => {
                        if sret_dst.is_none() || ret_local.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                    AbiType::Void => {
                        if sret_dst.is_some() || ret_local.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                    _ => {
                        if sret_dst.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                }
                let (call_args, cleanup) = self.prepare_call_c_args(sig, args, sret_dst, out)?;
                match ret_local {
                    Some(l) => {
                        let call_expr = Expr::Call {
                            func_idx: wasm_func_idx,
                            args: call_args,
                        };
                        out.push(Op::LocalSet {
                            idx: l,
                            val: Self::narrow_ret(call_expr, sig.ret),
                        });
                    }
                    None => {
                        out.push(Op::Call {
                            func_idx: wasm_func_idx,
                            args: call_args,
                        });
                    }
                }
                if let Some(c) = cleanup {
                    out.push(c);
                }
            }
            Op::CallCIndirect {
                sig_idx,
                callee,
                args,
                sret_dst,
                ret_local,
            } => {
                let sig = self.resolve_indirect_sig(sig_idx)?;
                match sig.ret {
                    AbiType::Struct(_) => {
                        if sret_dst.is_none() || ret_local.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                    AbiType::Void => {
                        if sret_dst.is_some() || ret_local.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                    _ => {
                        if sret_dst.is_some() {
                            return Err(CallCLowerError::SretMismatch);
                        }
                    }
                }
                let wasm_ft = call_c_sig_to_wasm_fn_type(sig)?;
                let wasm_type_idx = intern_type(self.types, wasm_ft);
                let lowered_callee = self.lower_expr(callee, out)?;
                let (call_args, cleanup) = self.prepare_call_c_args(sig, args, sret_dst, out)?;
                match ret_local {
                    Some(l) => {
                        let call_expr = Expr::CallIndirect {
                            type_idx: wasm_type_idx,
                            table_idx: 0,
                            callee: Box::new(lowered_callee),
                            args: call_args,
                        };
                        out.push(Op::LocalSet {
                            idx: l,
                            val: Self::narrow_ret(call_expr, sig.ret),
                        });
                    }
                    None => {
                        out.push(Op::CallIndirect {
                            type_idx: wasm_type_idx,
                            table_idx: 0,
                            callee: lowered_callee,
                            args: call_args,
                        });
                    }
                }
                if let Some(c) = cleanup {
                    out.push(c);
                }
            }
            Op::Call { func_idx, args } => {
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                out.push(Op::Call {
                    func_idx: self.shift_func_idx(func_idx),
                    args: new_args,
                });
            }
            Op::CallIndirect {
                type_idx,
                table_idx,
                callee,
                args,
            } => {
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                let callee = self.lower_expr(callee, out)?;
                out.push(Op::CallIndirect {
                    type_idx,
                    table_idx,
                    callee,
                    args: new_args,
                });
            }
            Op::JmpIf { cond, target } => {
                let cond = self.lower_expr(cond, out)?;
                out.push(Op::JmpIf { cond, target });
            }
            Op::BrTable {
                index,
                targets,
                default,
            } => {
                let index = self.lower_expr(index, out)?;
                out.push(Op::BrTable {
                    index,
                    targets,
                    default,
                });
            }
            Op::GotoIndirect { target } => {
                let target = self.lower_expr(target, out)?;
                out.push(Op::GotoIndirect { target });
            }
            Op::Store {
                ty,
                ptr,
                val,
                offset,
                align,
            } => {
                let ptr = self.lower_expr(ptr, out)?;
                let val = self.lower_expr(val, out)?;
                out.push(Op::Store {
                    ty,
                    ptr,
                    val,
                    offset,
                    align,
                });
            }
            Op::SimdStoreLane {
                width_bits,
                lane,
                ptr,
                vec,
                offset,
                align,
            } => {
                let ptr = self.lower_expr(ptr, out)?;
                let vec = self.lower_expr(vec, out)?;
                out.push(Op::SimdStoreLane {
                    width_bits,
                    lane,
                    ptr,
                    vec,
                    offset,
                    align,
                });
            }
            Op::Block { body } => {
                let body = self.lower_ops(body)?;
                out.push(Op::Block { body });
            }
            Op::Loop { body } => {
                let body = self.lower_ops(body)?;
                out.push(Op::Loop { body });
            }
            Op::If {
                cond,
                then_body,
                else_body,
            } => {
                let cond = self.lower_expr(cond, out)?;
                let then_body = self.lower_ops(then_body)?;
                let else_body = self.lower_ops(else_body)?;
                out.push(Op::If {
                    cond,
                    then_body,
                    else_body,
                });
            }
            Op::Return { vals } => {
                let mut new_vals = Vec::with_capacity(vals.len());
                for v in vals {
                    new_vals.push(self.lower_expr(v, out)?);
                }
                out.push(Op::Return { vals: new_vals });
            }
            Op::Switch {
                scrutinee,
                cases,
                default,
            } => {
                let scrutinee = self.lower_expr(scrutinee, out)?;
                let mut new_cases = Vec::with_capacity(cases.len());
                for (cv, body) in cases {
                    new_cases.push((cv, self.lower_ops(body)?));
                }
                let default = self.lower_ops(default)?;
                out.push(Op::Switch {
                    scrutinee,
                    cases: new_cases,
                    default,
                });
            }
            Op::TypeSwitch { scrutinee, cases } => {
                let scrutinee = self.lower_expr(scrutinee, out)?;
                let mut new_cases = Vec::with_capacity(cases.len());
                for (t, body) in cases {
                    new_cases.push((t, self.lower_ops(body)?));
                }
                out.push(Op::TypeSwitch {
                    scrutinee,
                    cases: new_cases,
                });
            }
            Op::TryTable { body, catches } => {
                let body = self.lower_ops(body)?;
                let mut new_catches = Vec::with_capacity(catches.len());
                for c in catches {
                    new_catches.push(Catch {
                        tag: c.tag,
                        bind: c.bind,
                        body: self.lower_ops(c.body)?,
                    });
                }
                out.push(Op::TryTable {
                    body,
                    catches: new_catches,
                });
            }
            Op::Throw { tag_idx, args } => {
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                out.push(Op::Throw {
                    tag_idx,
                    args: new_args,
                });
            }
            Op::Setjmp { buf, dest } => {
                let buf = self.lower_expr(buf, out)?;
                out.push(Op::Setjmp { buf, dest });
            }
            Op::Longjmp { buf, val } => {
                let buf = self.lower_expr(buf, out)?;
                let val = self.lower_expr(val, out)?;
                out.push(Op::Longjmp { buf, val });
            }
            Op::Await { channel, fallback } => {
                let channel = self.lower_expr(channel, out)?;
                let fallback = self.lower_ops(fallback)?;
                out.push(Op::Await { channel, fallback });
            }
            Op::Yield { val } => {
                let val = self.lower_expr(val, out)?;
                out.push(Op::Yield { val });
            }
            Op::LocalSet { idx, val } => {
                let val = self.lower_expr(val, out)?;
                out.push(Op::LocalSet { idx, val });
            }
            Op::GlobalSet { idx, val } => {
                let val = self.lower_expr(val, out)?;
                out.push(Op::GlobalSet { idx, val });
            }
            Op::MemoryCopy { dest, src, len } => {
                let dest = self.lower_expr(dest, out)?;
                let src = self.lower_expr(src, out)?;
                let len = self.lower_expr(len, out)?;
                out.push(Op::MemoryCopy { dest, src, len });
            }
            Op::MemoryFill { dest, val, len } => {
                let dest = self.lower_expr(dest, out)?;
                let val = self.lower_expr(val, out)?;
                let len = self.lower_expr(len, out)?;
                out.push(Op::MemoryFill { dest, val, len });
            }
            Op::MemoryInit {
                data_idx,
                dest,
                src,
                len,
            } => {
                let dest = self.lower_expr(dest, out)?;
                let src = self.lower_expr(src, out)?;
                let len = self.lower_expr(len, out)?;
                out.push(Op::MemoryInit {
                    data_idx,
                    dest,
                    src,
                    len,
                });
            }
            Op::MemoryGrow { delta } => {
                let delta = self.lower_expr(delta, out)?;
                out.push(Op::MemoryGrow { delta });
            }
            Op::Atomic {
                op,
                width,
                offset,
                ptr,
                val,
                replacement,
                dest,
            } => {
                let ptr = match ptr {
                    Some(e) => Some(self.lower_expr(e, out)?),
                    None => None,
                };
                let val = match val {
                    Some(e) => Some(self.lower_expr(e, out)?),
                    None => None,
                };
                let replacement = match replacement {
                    Some(e) => Some(self.lower_expr(e, out)?),
                    None => None,
                };
                out.push(Op::Atomic {
                    op,
                    width,
                    offset,
                    ptr,
                    val,
                    replacement,
                    dest,
                });
            }
            Op::Syscall { nr, args, dest } => {
                let nr = self.lower_expr(nr, out)?;
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                out.push(Op::Syscall {
                    nr,
                    args: new_args,
                    dest,
                });
            }
            Op::Drop { val } => {
                let val = self.lower_expr(val, out)?;
                out.push(Op::Drop { val });
            }
            other => out.push(other),
        }
        Ok(())
    }

    fn lower_expr(&mut self, expr: Expr, out: &mut Vec<Op>) -> Result<Expr, CallCLowerError> {
        Ok(match expr {
            Expr::CallC {
                func_idx,
                sig_override,
                args,
            } => {
                let (wasm_func_idx, sig) = self.resolve_sig(func_idx, sig_override)?;
                if matches!(sig.ret, AbiType::Void | AbiType::Struct(_)) {
                    return Err(CallCLowerError::SretMismatch);
                }
                let (call_args, cleanup) = self.prepare_call_c_args(sig, args, None, out)?;
                let call_expr = Expr::Call {
                    func_idx: wasm_func_idx,
                    args: call_args,
                };
                if let Some(c) = cleanup {
                    let ret_wasm_ty = abi_param_to_wasm_type(sig.ret)?;
                    let res_local = self.alloc_local(ret_wasm_ty);
                    out.push(Op::LocalSet {
                        idx: res_local,
                        val: call_expr,
                    });
                    out.push(c);
                    Self::narrow_ret(Expr::LocalGet(res_local), sig.ret)
                } else {
                    Self::narrow_ret(call_expr, sig.ret)
                }
            }
            Expr::CallCIndirect {
                sig_idx,
                callee,
                args,
            } => {
                let sig = self.resolve_indirect_sig(sig_idx)?;
                if matches!(sig.ret, AbiType::Void | AbiType::Struct(_)) {
                    return Err(CallCLowerError::SretMismatch);
                }
                let wasm_ft = call_c_sig_to_wasm_fn_type(sig)?;
                let wasm_type_idx = intern_type(self.types, wasm_ft);
                let lowered_callee = self.lower_expr(*callee, out)?;
                let (call_args, cleanup) = self.prepare_call_c_args(sig, args, None, out)?;
                let call_expr = Expr::CallIndirect {
                    type_idx: wasm_type_idx,
                    table_idx: 0,
                    callee: Box::new(lowered_callee),
                    args: call_args,
                };
                if let Some(c) = cleanup {
                    let ret_wasm_ty = abi_param_to_wasm_type(sig.ret)?;
                    let res_local = self.alloc_local(ret_wasm_ty);
                    out.push(Op::LocalSet {
                        idx: res_local,
                        val: call_expr,
                    });
                    out.push(c);
                    Self::narrow_ret(Expr::LocalGet(res_local), sig.ret)
                } else {
                    Self::narrow_ret(call_expr, sig.ret)
                }
            }
            Expr::Call { func_idx, args } => {
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                Expr::Call {
                    func_idx: self.shift_func_idx(func_idx),
                    args: new_args,
                }
            }
            Expr::CallIndirect {
                type_idx,
                table_idx,
                callee,
                args,
            } => {
                let mut new_args = Vec::with_capacity(args.len());
                for a in args {
                    new_args.push(self.lower_expr(a, out)?);
                }
                let callee = Box::new(self.lower_expr(*callee, out)?);
                Expr::CallIndirect {
                    type_idx,
                    table_idx,
                    callee,
                    args: new_args,
                }
            }
            Expr::Binary { op, lhs, rhs, ty } => Expr::Binary {
                op,
                lhs: Box::new(self.lower_expr(*lhs, out)?),
                rhs: Box::new(self.lower_expr(*rhs, out)?),
                ty,
            },
            Expr::Unary { op, val, ty } => Expr::Unary {
                op,
                val: Box::new(self.lower_expr(*val, out)?),
                ty,
            },
            Expr::Convert { from, to, val } => Expr::Convert {
                from,
                to,
                val: Box::new(self.lower_expr(*val, out)?),
            },
            Expr::Select {
                cond,
                then_val,
                else_val,
            } => Expr::Select {
                cond: Box::new(self.lower_expr(*cond, out)?),
                then_val: Box::new(self.lower_expr(*then_val, out)?),
                else_val: Box::new(self.lower_expr(*else_val, out)?),
            },
            Expr::Load {
                ty,
                ptr,
                offset,
                align,
            } => Expr::Load {
                ty,
                ptr: Box::new(self.lower_expr(*ptr, out)?),
                offset,
                align,
            },
            Expr::LocalTee { idx, val } => Expr::LocalTee {
                idx,
                val: Box::new(self.lower_expr(*val, out)?),
            },
            Expr::MemoryGrow { delta } => Expr::MemoryGrow {
                delta: Box::new(self.lower_expr(*delta, out)?),
            },
            Expr::SimdUnary { op, val } => Expr::SimdUnary {
                op,
                val: Box::new(self.lower_expr(*val, out)?),
            },
            Expr::SimdBinary { op, lhs, rhs } => Expr::SimdBinary {
                op,
                lhs: Box::new(self.lower_expr(*lhs, out)?),
                rhs: Box::new(self.lower_expr(*rhs, out)?),
            },
            Expr::SimdTernary { op, a, b, c } => Expr::SimdTernary {
                op,
                a: Box::new(self.lower_expr(*a, out)?),
                b: Box::new(self.lower_expr(*b, out)?),
                c: Box::new(self.lower_expr(*c, out)?),
            },
            Expr::SimdShift { op, vec, shift } => Expr::SimdShift {
                op,
                vec: Box::new(self.lower_expr(*vec, out)?),
                shift: Box::new(self.lower_expr(*shift, out)?),
            },
            Expr::SimdSplat { shape, val } => Expr::SimdSplat {
                shape,
                val: Box::new(self.lower_expr(*val, out)?),
            },
            Expr::SimdExtractLane {
                shape,
                signed,
                lane,
                vec,
            } => Expr::SimdExtractLane {
                shape,
                signed,
                lane,
                vec: Box::new(self.lower_expr(*vec, out)?),
            },
            Expr::SimdReplaceLane {
                shape,
                lane,
                vec,
                val,
            } => Expr::SimdReplaceLane {
                shape,
                lane,
                vec: Box::new(self.lower_expr(*vec, out)?),
                val: Box::new(self.lower_expr(*val, out)?),
            },
            Expr::SimdShuffle { lanes, lhs, rhs } => Expr::SimdShuffle {
                lanes,
                lhs: Box::new(self.lower_expr(*lhs, out)?),
                rhs: Box::new(self.lower_expr(*rhs, out)?),
            },
            Expr::SimdLoadExt {
                kind,
                ptr,
                offset,
                align,
            } => Expr::SimdLoadExt {
                kind,
                ptr: Box::new(self.lower_expr(*ptr, out)?),
                offset,
                align,
            },
            Expr::SimdLoadLane {
                width_bits,
                lane,
                ptr,
                vec,
                offset,
                align,
            } => Expr::SimdLoadLane {
                width_bits,
                lane,
                ptr: Box::new(self.lower_expr(*ptr, out)?),
                vec: Box::new(self.lower_expr(*vec, out)?),
                offset,
                align,
            },
            other => other,
        })
    }
}
