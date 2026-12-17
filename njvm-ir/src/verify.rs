//! NJVM-IR v2 verifier.
//!
//! [`verify_module`] must accept a module before any transform runs on it. It
//! never panics on bad input; every failure is a [`VerifyError`] naming the
//! function, the op position and the reason.

use alloc::collections::BTreeMap;

use crate::collections::{vec, Vec};

use super::expr::Expr;
use super::module::{CallCSig, Function, FunctionType, ImportKind, Module};
use super::op::{LabelId, Op};
use super::types::{
    AbiStructId, AbiType, AtomicOp, BinaryOp, ConstVal, Endian, MemType, SimdBinaryOp,
    SimdLaneShape, SimdShiftOp, SimdUnaryOp, TargetKind, TargetLayout, Type, UnaryOp,
};

/// A position in a function body.
pub type OpPath = Vec<usize>;

/// A verification failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyError {
    /// Function index (unified index space, imports first; 0 for module-level errors).
    pub func: u32,
    /// Path of the offending op (empty for module-level errors).
    pub at: OpPath,
    pub kind: VerifyErrorKind,
}

/// The operator named by [`VerifyErrorKind::IllegalOp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpName {
    Binary(BinaryOp),
    Unary(UnaryOp),
    SimdUnary(SimdUnaryOp),
    SimdBinary(SimdBinaryOp),
    SimdShift(SimdShiftOp),
}

/// Why verification failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyErrorKind {
    /// An expression has type `got`; one of `expected` was required.
    TypeMismatch {
        expected: Vec<Type>,
        got: Type,
    },
    /// A constant's value does not fit its declared type.
    ConstMismatch {
        ty: Type,
        val: ConstVal,
    },
    /// The operator is not defined for this type.
    IllegalOp {
        op: OpName,
        ty: Type,
    },
    /// Local index `idx` is not below `count` (params + locals).
    LocalOutOfRange {
        idx: u32,
        count: u32,
    },
    GlobalOutOfRange {
        idx: u32,
        count: u32,
    },
    /// `GlobalSet` on an immutable global, or store directly to an immutable `ExternGlobal`.
    ImmutableGlobal {
        idx: u32,
    },
    FuncOutOfRange {
        idx: u32,
        count: u32,
    },
    /// A type index is not below `Module::types.len()`. 
    TypeOutOfRange {
        idx: u32,
        count: u32,
    },
    TableOutOfRange {
        idx: u32,
        count: u32,
    },
    TagOutOfRange {
        idx: u32,
        count: u32,
    },
    /// Call or throw arguments do not match the callee's or tag's params.
    ArgMismatch {
        expected: Vec<Type>,
        got: Vec<Type>,
    },
    /// A call used as an expression must have exactly one result.
    CallResultArity {
        results: Vec<Type>,
    },
    /// `Return` values do not match the function's results.
    ReturnMismatch {
        expected: Vec<Type>,
        got: Vec<Type>,
    },
    /// Control reaches the end of a function that has results.
    MissingReturn,
    /// A jump names a label not declared in this function.
    UndeclaredLabel {
        label: LabelId,
    },
    /// `label` was already declared at `first`.
    DuplicateLabel {
        label: LabelId,
        first: OpPath,
    },
    /// A `Label` declares params; the operand stack must be empty at labels.
    LabelParams {
        label: LabelId,
    },
    /// The CFG is irreducible.
    Irreducible {
        label: Option<LabelId>,
        target: OpPath,
    },
    /// A jump from outside a `TryTable` body to a label inside it.
    JumpIntoTry {
        label: LabelId,
    },
    /// A catch clause's `bind` locals do not have the types of its tag's params.
    CatchBind {
        expected: Vec<Type>,
        got: Vec<Type>,
    },
    /// A pre-lowering computed-goto marker is still present.
    UnloweredComputedGoto,
    /// An atomic op is missing an operand it needs, or carries one it does not.
    AtomicShape {
        op: AtomicOp,
    },
    /// An atomic access width no wasm instruction has.
    AtomicWidth {
        width: u8,
    },

    // ─────────────────────────────────────────────────────────────────────────
    // NJVM v2 verification errors
    // ─────────────────────────────────────────────────────────────────────────
    /// `Module::target_layout` has inconsistent `ptr_bytes` / `ptr_align` / `long_bytes`. 
    InvalidTargetLayout {
        reason: &'static str,
    },
    /// `Op::Syscall` is only legal on Linux targets.
    DisallowedSyscall {
        target: TargetKind,
    },
    /// `Op::Syscall` received more than 6 arguments.
    SyscallArgCount {
        got: usize,
    },
    ExternFuncOutOfRange {
        idx: u32,
        count: u32,
    },
    ExternGlobalOutOfRange {
        idx: u32,
        count: u32,
    },
    CallCSigOutOfRange {
        idx: u32,
        count: u32,
    },
    AbiStructOutOfRange {
        id: AbiStructId,
        count: u32,
    },
    /// Declarative `AbiStructLayout` contains a recursive self-reference cycle.
    AbiStructCycle {
        id: AbiStructId,
    },
    /// `AbiStructLayout` has invalid alignment, non-monotonic offsets, Void field, or out-of-bounds field.
    AbiStructInvalidLayout {
        id: AbiStructId,
    },
    CallCFixedArgsOutOfRange {
        fixed_args: u32,
        param_count: u32,
    },
    /// `Struct` return missing `sret_dst`, non-`Struct` return providing `sret_dst`, or `Struct`/`Void` `ret_local` mismatch.
    CallCSretMismatch,
    CallCArgMismatch {
        arg_index: u32,
        expected: AbiType,
        got: Type,
    },
    SimdLaneOutOfRange {
        lane: u8,
        max_lanes: u8,
    },
    SimdTypeMismatch {
        expected: Type,
        got: Type,
    },
    /// Wasm32 backend requires `target_layout.ptr_bytes == 4`.
    Wasm32TargetRequired,
}

impl core::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "function {} at {:?}: {:?}",
            self.func, self.at, self.kind
        )
    }
}

fn mod_err(kind: VerifyErrorKind) -> VerifyError {
    VerifyError {
        func: 0,
        at: Vec::new(),
        kind,
    }
}

/// Verify module header, declarative tables, and every defined function of `module`.
pub fn verify_module(module: &Module) -> Result<(), VerifyError> {
    verify_target_layout(&module.target_layout).map_err(mod_err)?;
    verify_abi_structs(module).map_err(mod_err)?;
    verify_call_c_sigs(module).map_err(mod_err)?;
    verify_extern_funcs(module).map_err(mod_err)?;
    verify_extern_globals(module).map_err(mod_err)?;

    if let Some(fixup) = module.data_label_fixups.first() {
        return Err(VerifyError {
            func: fixup.function,
            at: Vec::new(),
            kind: VerifyErrorKind::UnloweredComputedGoto,
        });
    }
    let env = Env::new(module);
    for (i, func) in module.functions.iter().enumerate() {
        let idx = env.imported_funcs + i as u32;
        verify_function(&env, idx, func).map_err(|(at, kind)| VerifyError {
            func: idx,
            at,
            kind,
        })?;
    }
    Ok(())
}

fn verify_target_layout(layout: &TargetLayout) -> Result<(), VerifyErrorKind> {
    match layout.endian {
        Endian::Little => {}
    }
    match layout.target {
        TargetKind::Wasm32 => {
            if layout.ptr_bytes != 4 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Wasm32 requires ptr_bytes == 4",
                });
            }
            if layout.ptr_align != 4 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Wasm32 requires ptr_align == 4",
                });
            }
            if layout.long_bytes != 4 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Wasm32 requires long_bytes == 4",
                });
            }
        }
        TargetKind::LinuxX86_64
        | TargetKind::LinuxArm64
        | TargetKind::DarwinArm64
        | TargetKind::IosArm64 => {
            if layout.ptr_bytes != 8 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Native64 targets require ptr_bytes == 8",
                });
            }
            if layout.ptr_align != 8 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Native64 targets require ptr_align == 8",
                });
            }
            if layout.long_bytes != 8 {
                return Err(VerifyErrorKind::InvalidTargetLayout {
                    reason: "Native64 LP64 targets require long_bytes == 8",
                });
            }
        }
    }
    Ok(())
}

fn abi_type_size(module: &Module, ty: AbiType) -> Option<u32> {
    match ty {
        AbiType::Void => None,
        AbiType::I8 | AbiType::U8 => Some(1),
        AbiType::I16 | AbiType::U16 => Some(2),
        AbiType::I32 | AbiType::U32 | AbiType::F32 => Some(4),
        AbiType::I64 | AbiType::U64 | AbiType::F64 => Some(8),
        AbiType::Ptr => Some(module.target_layout.ptr_bytes as u32),
        AbiType::V128 => Some(16),
        AbiType::Struct(sid) => module.abi_structs.get(sid.0 as usize).map(|s| s.size),
    }
}

fn verify_abi_structs(module: &Module) -> Result<(), VerifyErrorKind> {
    let count = module.abi_structs.len() as u32;
    // 1. Validate alignment, field references, and cycle detection.
    for (idx, st) in module.abi_structs.iter().enumerate() {
        let id = AbiStructId(idx as u32);
        if st.align == 0 || !st.align.is_power_of_two() {
            return Err(VerifyErrorKind::AbiStructInvalidLayout { id });
        }
        for f in &st.fields {
            match f.ty {
                AbiType::Void => return Err(VerifyErrorKind::AbiStructInvalidLayout { id }),
                AbiType::Struct(child) => {
                    if child.0 >= count {
                        return Err(VerifyErrorKind::AbiStructOutOfRange { id: child, count });
                    }
                }
                _ => {}
            }
        }
    }

    // 2. Cycle detection via 3-color DFS.
    let mut state = vec![0u8; module.abi_structs.len()];
    fn dfs(module: &Module, idx: usize, state: &mut [u8]) -> Result<(), VerifyErrorKind> {
        state[idx] = 1;
        for f in &module.abi_structs[idx].fields {
            if let AbiType::Struct(child) = f.ty {
                let c = child.0 as usize;
                match state[c] {
                    1 => return Err(VerifyErrorKind::AbiStructCycle { id: child }),
                    0 => dfs(module, c, state)?,
                    _ => {}
                }
            }
        }
        state[idx] = 2;
        Ok(())
    }
    for i in 0..module.abi_structs.len() {
        if state[i] == 0 {
            dfs(module, i, &mut state)?;
        }
    }

    // 3. Validate monotonic offsets and field bounds.
    for (idx, st) in module.abi_structs.iter().enumerate() {
        let id = AbiStructId(idx as u32);
        let mut prev_offset = 0u32;
        for (fi, f) in st.fields.iter().enumerate() {
            if fi > 0 && f.offset < prev_offset {
                return Err(VerifyErrorKind::AbiStructInvalidLayout { id });
            }
            prev_offset = f.offset;
            let Some(fsize) = abi_type_size(module, f.ty) else {
                return Err(VerifyErrorKind::AbiStructInvalidLayout { id });
            };
            let Some(end) = f.offset.checked_add(fsize) else {
                return Err(VerifyErrorKind::AbiStructInvalidLayout { id });
            };
            if end > st.size {
                return Err(VerifyErrorKind::AbiStructInvalidLayout { id });
            }
        }
    }
    Ok(())
}

fn verify_call_c_sigs(module: &Module) -> Result<(), VerifyErrorKind> {
    let struct_count = module.abi_structs.len() as u32;
    for sig in &module.call_c_sigs {
        if let Some(fixed) = sig.fixed_args {
            if fixed as usize > sig.params.len() {
                return Err(VerifyErrorKind::CallCFixedArgsOutOfRange {
                    fixed_args: fixed,
                    param_count: sig.params.len() as u32,
                });
            }
        }
        for &p in &sig.params {
            if let AbiType::Struct(id) = p {
                if id.0 >= struct_count {
                    return Err(VerifyErrorKind::AbiStructOutOfRange {
                        id,
                        count: struct_count,
                    });
                }
            }
        }
        if let AbiType::Struct(id) = sig.ret {
            if id.0 >= struct_count {
                return Err(VerifyErrorKind::AbiStructOutOfRange {
                    id,
                    count: struct_count,
                });
            }
        }
    }
    Ok(())
}

fn verify_extern_funcs(module: &Module) -> Result<(), VerifyErrorKind> {
    let sig_count = module.call_c_sigs.len() as u32;
    for ef in &module.extern_funcs {
        if ef.sig >= sig_count {
            return Err(VerifyErrorKind::CallCSigOutOfRange {
                idx: ef.sig,
                count: sig_count,
            });
        }
    }
    Ok(())
}

fn verify_extern_globals(module: &Module) -> Result<(), VerifyErrorKind> {
    for eg in &module.extern_globals {
        if eg.align == 0 || !eg.align.is_power_of_two() {
            return Err(VerifyErrorKind::InvalidTargetLayout {
                reason: "ExternGlobal align must be a power of two >= 1",
            });
        }
    }
    Ok(())
}

type Fail = (OpPath, VerifyErrorKind);

/// Module-level index spaces.
struct Env<'m> {
    module: &'m Module,
    imported_funcs: u32,
    import_funcs: Vec<u32>,
    globals: Vec<(Type, bool)>,
    tables: u32,
    tags: Vec<&'m [Type]>,
}

impl<'m> Env<'m> {
    fn new(module: &'m Module) -> Self {
        let mut import_funcs = Vec::new();
        let mut globals = Vec::new();
        let mut tables = 0u32;
        let mut tags: Vec<&'m [Type]> = Vec::new();
        for imp in &module.imports {
            match &imp.kind {
                ImportKind::Function(t) => import_funcs.push(*t),
                ImportKind::Global(g) => globals.push((g.ty, g.mutable)),
                ImportKind::Table(_) => tables += 1,
                ImportKind::Tag(t) => tags.push(&t.params),
                ImportKind::Memory(_) => {}
            }
        }
        globals.extend(module.globals.iter().map(|g| (g.ty.ty, g.ty.mutable)));
        tables += module.tables.len() as u32;
        tags.extend(module.tags.iter().map(|t| t.params.as_slice()));
        Env {
            module,
            imported_funcs: import_funcs.len() as u32,
            import_funcs,
            globals,
            tables,
            tags,
        }
    }

    fn layout(&self) -> TargetLayout {
        self.module.target_layout
    }

    fn mem_addr_types(&self) -> &'static [Type] {
        if self.layout().ptr_bytes == 4 {
            &MEM_ADDR_WASM32
        } else {
            &MEM_ADDR_NATIVE64
        }
    }

    fn addr_types(&self) -> &'static [Type] {
        if self.layout().ptr_bytes == 4 {
            &ADDR_WASM32
        } else {
            &MEM_ADDR_NATIVE64
        }
    }

    fn i32_like_types(&self) -> &'static [Type] {
        if self.layout().ptr_bytes == 4 {
            &I32_LIKE_WASM32
        } else {
            &I32_LIKE_NATIVE64
        }
    }

    fn func_count(&self) -> u32 {
        self.imported_funcs + self.module.functions.len() as u32
    }

    fn func_sig(&self, idx: u32) -> Result<FunctionType, VerifyErrorKind> {
        if let Some(&t) = self.import_funcs.get(idx as usize) {
            return self.type_at(t).cloned();
        }
        match self
            .module
            .functions
            .get((idx - self.imported_funcs) as usize)
        {
            Some(f) => Ok(f.signature()),
            None => Err(VerifyErrorKind::FuncOutOfRange {
                idx,
                count: self.func_count(),
            }),
        }
    }

    fn type_at(&self, idx: u32) -> Result<&'m FunctionType, VerifyErrorKind> {
        self.module
            .types
            .get(idx as usize)
            .ok_or(VerifyErrorKind::TypeOutOfRange {
                idx,
                count: self.module.types.len() as u32,
            })
    }

    fn call_c_sig(&self, idx: u32) -> Result<&'m CallCSig, VerifyErrorKind> {
        self.module
            .call_c_sigs
            .get(idx as usize)
            .ok_or(VerifyErrorKind::CallCSigOutOfRange {
                idx,
                count: self.module.call_c_sigs.len() as u32,
            })
    }

    fn extern_func_sig(
        &self,
        func_idx: u32,
        sig_override: Option<u32>,
    ) -> Result<&'m CallCSig, VerifyErrorKind> {
        let ef = self
            .module
            .extern_funcs
            .get(func_idx as usize)
            .ok_or(VerifyErrorKind::ExternFuncOutOfRange {
                idx: func_idx,
                count: self.module.extern_funcs.len() as u32,
            })?;
        let sig_idx = sig_override.unwrap_or(ef.sig);
        self.call_c_sig(sig_idx)
    }
}

fn is_int(t: Type) -> bool {
    matches!(
        t,
        Type::I8
            | Type::U8
            | Type::I16
            | Type::U16
            | Type::I32
            | Type::U32
            | Type::I64
            | Type::U64
            | Type::Ptr
    )
}

fn is_wide_int(t: Type, layout: TargetLayout) -> bool {
    matches!(t, Type::I64 | Type::U64) || (t == Type::Ptr && layout.ptr_bytes == 8)
}

fn is_float(t: Type) -> bool {
    matches!(t, Type::F32 | Type::F64)
}

const I32_LIKE_WASM32: [Type; 3] = [Type::I32, Type::U32, Type::Ptr];
const I32_LIKE_NATIVE64: [Type; 2] = [Type::I32, Type::U32];
const ADDR_WASM32: [Type; 2] = [Type::Ptr, Type::I32];
const MEM_ADDR_WASM32: [Type; 4] = [Type::Ptr, Type::I32, Type::I64, Type::U64];
const MEM_ADDR_NATIVE64: [Type; 1] = [Type::Ptr];
const INTS: [Type; 9] = [
    Type::I8,
    Type::U8,
    Type::I16,
    Type::U16,
    Type::I32,
    Type::U32,
    Type::I64,
    Type::U64,
    Type::Ptr,
];

fn const_fits(ty: Type, val: ConstVal, layout: TargetLayout) -> bool {
    match val {
        ConstVal::I32(_) => {
            matches!(
                ty,
                Type::I8 | Type::U8 | Type::I16 | Type::U16 | Type::I32 | Type::U32
            ) || (ty == Type::Ptr && layout.ptr_bytes == 4)
        }
        ConstVal::I64(_) => {
            matches!(ty, Type::I64 | Type::U64) || (ty == Type::Ptr && layout.ptr_bytes == 8)
        }
        ConstVal::F32(_) => ty == Type::F32,
        ConstVal::F64(_) => ty == Type::F64,
        ConstVal::V128(_) => ty == Type::V128,
    }
}

fn load_type(m: MemType) -> Type {
    match m {
        MemType::I8 => Type::I8,
        MemType::U8 => Type::U8,
        MemType::I16 => Type::I16,
        MemType::U16 => Type::U16,
        MemType::I32 => Type::I32,
        MemType::I64 => Type::I64,
        MemType::F32 => Type::F32,
        MemType::F64 => Type::F64,
        MemType::Ptr => Type::Ptr,
        MemType::V128 => Type::V128,
    }
}

fn store_types(m: MemType, layout: TargetLayout) -> &'static [Type] {
    match m {
        MemType::I8 | MemType::U8 => &[Type::I8, Type::U8, Type::I32, Type::U32],
        MemType::I16 | MemType::U16 => &[Type::I16, Type::U16, Type::I32, Type::U32],
        MemType::I32 => {
            if layout.ptr_bytes == 4 {
                &I32_LIKE_WASM32
            } else {
                &I32_LIKE_NATIVE64
            }
        }
        MemType::I64 => {
            if layout.ptr_bytes == 8 {
                &[Type::I64, Type::U64, Type::Ptr]
            } else {
                &[Type::I64, Type::U64]
            }
        }
        MemType::Ptr => {
            if layout.ptr_bytes == 4 {
                &[Type::Ptr, Type::I32, Type::U32]
            } else {
                &[Type::Ptr, Type::I64, Type::U64]
            }
        }
        MemType::F32 => &[Type::F32],
        MemType::F64 => &[Type::F64],
        MemType::V128 => &[Type::V128],
    }
}

fn binary_ok(op: BinaryOp, ty: Type) -> bool {
    if ty == Type::V128 {
        return false;
    }
    use BinaryOp::*;
    match op {
        Add | Sub | Mul | Div | Lt | Le | Gt | Ge | Eq | Ne => true,
        Rem | And | Or | Xor | Shl | Shr | Rotl | Rotr => is_int(ty),
        Min | Max | Copysign => is_float(ty),
    }
}

fn is_comparison(op: BinaryOp) -> bool {
    use BinaryOp::*;
    matches!(op, Lt | Le | Gt | Ge | Eq | Ne)
}

fn unary_ok(op: UnaryOp, ty: Type) -> bool {
    if ty == Type::V128 {
        return false;
    }
    use UnaryOp::*;
    match op {
        Neg | Abs => true,
        Not | Clz | Ctz | Popcnt => is_int(ty),
        Sqrt | Ceil | Floor | Trunc | Nearest => is_float(ty),
    }
}

fn simd_unary_result(op: SimdUnaryOp) -> Option<Type> {
    use SimdLaneShape::*;
    use SimdUnaryOp::*;
    match op {
        V128Not
        | PopcntI8x16
        | TruncSatF32x4S
        | TruncSatF32x4U
        | ConvertI32x4S
        | ConvertI32x4U
        | DemoteF64x2Zero
        | PromoteLowF32x4 => Some(Type::V128),
        V128AnyTrue => Some(Type::I32),
        AllTrue(s) | Bitmask(s) => s.is_int().then_some(Type::I32),
        Abs(_) | Neg(_) => Some(Type::V128),
        Sqrt(s) | Ceil(s) | Floor(s) | Trunc(s) | Nearest(s) => s.is_float().then_some(Type::V128),
        ExtendLowS(s) | ExtendHighS(s) | ExtendLowU(s) | ExtendHighU(s) => {
            matches!(s, I16x8 | I32x4 | I64x2).then_some(Type::V128)
        }
    }
}

fn simd_binary_ok(op: SimdBinaryOp) -> bool {
    use SimdBinaryOp::*;
    use SimdLaneShape::*;
    match op {
        V128And
        | V128AndNot
        | V128Or
        | V128Xor
        | Add(_)
        | Sub(_)
        | Eq(_)
        | Ne(_)
        | SwizzleI8x16
        | NarrowI8x16S
        | NarrowI8x16U
        | NarrowI16x8S
        | NarrowI16x8U
        | DotI32x4I16x8S => true,
        Mul(s) => !matches!(s, I8x16),
        Div(s) | MinF(s) | MaxF(s) | PMin(s) | PMax(s) | LtF(s) | LeF(s) | GtF(s) | GeF(s) => {
            s.is_float()
        }
        MinS(s) | MinU(s) | MaxS(s) | MaxU(s) | LtU(s) | LeU(s) | GtU(s) | GeU(s) => {
            matches!(s, I8x16 | I16x8 | I32x4)
        }
        AddSatS(s) | AddSatU(s) | SubSatS(s) | SubSatU(s) => matches!(s, I8x16 | I16x8),
        LtS(s) | LeS(s) | GtS(s) | GeS(s) => s.is_int(),
    }
}

fn simd_shift_ok(op: SimdShiftOp) -> bool {
    match op {
        SimdShiftOp::Shl(s) | SimdShiftOp::ShrS(s) | SimdShiftOp::ShrU(s) => s.is_int(),
    }
}

fn simd_lane_scalar_type(shape: SimdLaneShape) -> Type {
    match shape {
        SimdLaneShape::I8x16 | SimdLaneShape::I16x8 | SimdLaneShape::I32x4 => Type::I32,
        SimdLaneShape::I64x2 => Type::I64,
        SimdLaneShape::F32x4 => Type::F32,
        SimdLaneShape::F64x2 => Type::F64,
    }
}

fn simd_lane_accepts_scalar(shape: SimdLaneShape, got: Type) -> bool {
    match shape {
        SimdLaneShape::I8x16 => matches!(got, Type::I8 | Type::U8 | Type::I32 | Type::U32),
        SimdLaneShape::I16x8 => matches!(got, Type::I16 | Type::U16 | Type::I32 | Type::U32),
        SimdLaneShape::I32x4 => matches!(got, Type::I32 | Type::U32),
        SimdLaneShape::I64x2 => matches!(got, Type::I64 | Type::U64),
        SimdLaneShape::F32x4 => got == Type::F32,
        SimdLaneShape::F64x2 => got == Type::F64,
    }
}

fn simd_width_max_lanes(width_bits: u8) -> Option<u8> {
    match width_bits {
        8 => Some(16),
        16 => Some(8),
        32 => Some(4),
        64 => Some(2),
        _ => None,
    }
}

/// The child bodies of an op.
fn child_bodies(op: &Op) -> Vec<&[Op]> {
    let mut v: Vec<&[Op]> = Vec::new();
    match op {
        Op::Block { body } | Op::Loop { body } => v.push(body),
        Op::If {
            then_body,
            else_body,
            ..
        } => {
            v.push(then_body);
            v.push(else_body);
        }
        Op::Switch { cases, default, .. } => {
            v.extend(cases.iter().map(|(_, b)| b.as_slice()));
            v.push(default);
        }
        Op::TypeSwitch { cases, .. } => v.extend(cases.iter().map(|(_, b)| b.as_slice())),
        Op::TryTable { body, catches } => {
            v.push(body);
            v.extend(catches.iter().map(|c| c.body.as_slice()));
        }
        Op::Await { fallback, .. } => v.push(fallback),
        _ => {}
    }
    v
}

struct LabelInfo {
    at: OpPath,
    tries: Vec<u32>,
}

struct FnCx<'a, 'm> {
    env: &'a Env<'m>,
    func: &'a Function,
    labels: BTreeMap<LabelId, LabelInfo>,
    next_try: u32,
}

fn verify_function(env: &Env<'_>, _idx: u32, func: &Function) -> Result<(), Fail> {
    let mut cx = FnCx {
        env,
        func,
        labels: BTreeMap::new(),
        next_try: 0,
    };
    let mut tries = Vec::new();
    cx.collect_labels(&func.body, &Vec::new(), &mut tries)?;
    cx.next_try = 0;
    cx.check_body(&func.body, &Vec::new(), &mut tries)?;
    Cfg::build(&cx).check(func, env.layout().is_wasm32())
}

impl FnCx<'_, '_> {
    fn local_count(&self) -> u32 {
        (self.func.params.len() + self.func.locals.len()) as u32
    }

    fn local(&self, idx: u32) -> Result<Type, VerifyErrorKind> {
        let p = self.func.params.len();
        let i = idx as usize;
        if i < p {
            Ok(self.func.params[i])
        } else if let Some(&t) = self.func.locals.get(i - p) {
            Ok(t)
        } else {
            Err(VerifyErrorKind::LocalOutOfRange {
                idx,
                count: self.local_count(),
            })
        }
    }

    fn global(&self, idx: u32) -> Result<(Type, bool), VerifyErrorKind> {
        self.env
            .globals
            .get(idx as usize)
            .copied()
            .ok_or(VerifyErrorKind::GlobalOutOfRange {
                idx,
                count: self.env.globals.len() as u32,
            })
    }

    fn collect_labels(
        &mut self,
        body: &[Op],
        base: &OpPath,
        tries: &mut Vec<u32>,
    ) -> Result<(), Fail> {
        for (i, op) in body.iter().enumerate() {
            let at = {
                let mut p = base.clone();
                p.push(i);
                p
            };
            if let Op::Label { id, params } = op {
                if let Some(first) = self.labels.get(id) {
                    return Err((
                        at,
                        VerifyErrorKind::DuplicateLabel {
                            label: *id,
                            first: first.at.clone(),
                        },
                    ));
                }
                if !params.is_empty() {
                    return Err((at, VerifyErrorKind::LabelParams { label: *id }));
                }
                self.labels.insert(
                    *id,
                    LabelInfo {
                        at: at.clone(),
                        tries: tries.clone(),
                    },
                );
            }
            self.for_children(op, &at, tries, |cx, b, p, t| cx.collect_labels(b, p, t))?;
        }
        Ok(())
    }

    fn for_children(
        &mut self,
        op: &Op,
        at: &OpPath,
        tries: &mut Vec<u32>,
        mut f: impl FnMut(&mut Self, &[Op], &OpPath, &mut Vec<u32>) -> Result<(), Fail>,
    ) -> Result<(), Fail> {
        for (c, b) in child_bodies(op).into_iter().enumerate() {
            let mut p = at.clone();
            p.push(c);
            let is_try_body = matches!(op, Op::TryTable { .. }) && c == 0;
            if is_try_body {
                tries.push(self.next_try);
                self.next_try += 1;
            }
            let r = f(self, b, &p, tries);
            if is_try_body {
                tries.pop();
            }
            r?;
        }
        Ok(())
    }

    fn check_body(&mut self, body: &[Op], base: &OpPath, tries: &mut Vec<u32>) -> Result<(), Fail> {
        for (i, op) in body.iter().enumerate() {
            let at = {
                let mut p = base.clone();
                p.push(i);
                p
            };
            self.check_op(op, tries).map_err(|k| (at.clone(), k))?;
            self.for_children(op, &at, tries, |cx, b, p, t| cx.check_body(b, p, t))?;
        }
        Ok(())
    }

    fn target(&self, label: LabelId, tries: &[u32]) -> Result<(), VerifyErrorKind> {
        let info = self
            .labels
            .get(&label)
            .ok_or(VerifyErrorKind::UndeclaredLabel { label })?;
        if !tries.starts_with(&info.tries) {
            return Err(VerifyErrorKind::JumpIntoTry { label });
        }
        Ok(())
    }

    fn expect(&self, e: &Expr, allowed: &[Type]) -> Result<Type, VerifyErrorKind> {
        let t = self.expr(e)?;
        if allowed.contains(&t) {
            Ok(t)
        } else {
            Err(VerifyErrorKind::TypeMismatch {
                expected: allowed.to_vec(),
                got: t,
            })
        }
    }

    fn expect_v128(&self, e: &Expr) -> Result<(), VerifyErrorKind> {
        let got = self.expr(e)?;
        if got == Type::V128 {
            Ok(())
        } else {
            Err(VerifyErrorKind::SimdTypeMismatch {
                expected: Type::V128,
                got,
            })
        }
    }

    fn check_extern_global_writable(&self, ptr: &Expr) -> Result<(), VerifyErrorKind> {
        if let Expr::ExternGlobalAddr(idx) = ptr {
            let eg = self
                .env
                .module
                .extern_globals
                .get(*idx as usize)
                .ok_or(VerifyErrorKind::ExternGlobalOutOfRange {
                    idx: *idx,
                    count: self.env.module.extern_globals.len() as u32,
                })?;
            if !eg.mutable {
                return Err(VerifyErrorKind::ImmutableGlobal { idx: *idx });
            }
        }
        Ok(())
    }

    fn args(&self, args: &[Expr], params: &[Type]) -> Result<(), VerifyErrorKind> {
        let got = args
            .iter()
            .map(|a| self.expr(a))
            .collect::<Result<Vec<_>, _>>()?;
        if got != params {
            return Err(VerifyErrorKind::ArgMismatch {
                expected: params.to_vec(),
                got,
            });
        }
        Ok(())
    }

    fn call(&self, func_idx: u32, args: &[Expr]) -> Result<FunctionType, VerifyErrorKind> {
        let sig = self.env.func_sig(func_idx)?;
        self.args(args, &sig.params)?;
        Ok(sig)
    }

    fn call_indirect(
        &self,
        type_idx: u32,
        table_idx: u32,
        callee: &Expr,
        args: &[Expr],
    ) -> Result<FunctionType, VerifyErrorKind> {
        if table_idx >= self.env.tables {
            return Err(VerifyErrorKind::TableOutOfRange {
                idx: table_idx,
                count: self.env.tables,
            });
        }
        let sig = self.env.type_at(type_idx)?;
        self.expect(callee, self.env.i32_like_types())?;
        self.args(args, &sig.params)?;
        Ok(sig.clone())
    }

    fn check_call_c_args(&self, sig: &CallCSig, args: &[Expr]) -> Result<(), VerifyErrorKind> {
        if args.len() != sig.params.len() {
            let expected = sig
                .params
                .iter()
                .map(|p| match p {
                    AbiType::Struct(_) => Type::Ptr,
                    other => other.to_ir_type().unwrap_or(Type::I32),
                })
                .collect();
            let got = args
                .iter()
                .map(|a| self.expr(a))
                .collect::<Result<Vec<_>, _>>()?;
            return Err(VerifyErrorKind::ArgMismatch { expected, got });
        }
        for (i, (arg, &param)) in args.iter().zip(sig.params.iter()).enumerate() {
            let got = self.expr(arg)?;
            let ok = match param {
                AbiType::Struct(_) => got == Type::Ptr,
                AbiType::Void => false,
                other => other.to_ir_type() == Some(got),
            };
            if !ok {
                return Err(VerifyErrorKind::CallCArgMismatch {
                    arg_index: i as u32,
                    expected: param,
                    got,
                });
            }
        }
        Ok(())
    }

    fn check_call_c_op(
        &self,
        sig: &CallCSig,
        args: &[Expr],
        sret_dst: Option<&Expr>,
        ret_local: Option<u32>,
    ) -> Result<(), VerifyErrorKind> {
        self.check_call_c_args(sig, args)?;
        match sig.ret {
            AbiType::Struct(_) => {
                if ret_local.is_some() {
                    return Err(VerifyErrorKind::CallCSretMismatch);
                }
                let Some(dst) = sret_dst else {
                    return Err(VerifyErrorKind::CallCSretMismatch);
                };
                self.expect(dst, &[Type::Ptr])?;
            }
            AbiType::Void => {
                if sret_dst.is_some() || ret_local.is_some() {
                    return Err(VerifyErrorKind::CallCSretMismatch);
                }
            }
            other => {
                if sret_dst.is_some() {
                    return Err(VerifyErrorKind::CallCSretMismatch);
                }
                if let Some(l) = ret_local {
                    let expected = other.to_ir_type().unwrap();
                    let got = self.local(l)?;
                    if got != expected {
                        return Err(VerifyErrorKind::TypeMismatch {
                            expected: vec![expected],
                            got,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn check_call_c_expr(&self, sig: &CallCSig, args: &[Expr]) -> Result<Type, VerifyErrorKind> {
        self.check_call_c_args(sig, args)?;
        match sig.ret {
            AbiType::Void => Err(VerifyErrorKind::CallResultArity {
                results: Vec::new(),
            }),
            AbiType::Struct(_) => Err(VerifyErrorKind::CallCSretMismatch),
            other => Ok(other.to_ir_type().unwrap()),
        }
    }

    fn tag(&self, tag_idx: u32) -> Result<&[Type], VerifyErrorKind> {
        self.env
            .tags
            .get(tag_idx as usize)
            .copied()
            .ok_or(VerifyErrorKind::TagOutOfRange {
                idx: tag_idx,
                count: self.env.tags.len() as u32,
            })
    }

    fn check_op(&self, op: &Op, tries: &[u32]) -> Result<(), VerifyErrorKind> {
        let layout = self.env.layout();
        match op {
            Op::Label { .. }
            | Op::Unreachable
            | Op::Nop
            | Op::MemorySize
            | Op::Block { .. }
            | Op::Loop { .. } => {}
            Op::Jmp { target } => self.target(*target, tries)?,
            Op::JmpIf { cond, target } => {
                self.expect(cond, &INTS)?;
                self.target(*target, tries)?;
            }
            Op::BrTable {
                index,
                targets,
                default,
            } => {
                self.expect(index, self.env.i32_like_types())?;
                for t in targets {
                    self.target(*t, tries)?;
                }
                self.target(*default, tries)?;
            }
            Op::GotoIndirect { .. } => return Err(VerifyErrorKind::UnloweredComputedGoto),
            Op::Store { ty, ptr, val, .. } => {
                self.expect(ptr, self.env.mem_addr_types())?;
                self.check_extern_global_writable(ptr)?;
                self.expect(val, store_types(*ty, layout))?;
            }
            Op::SimdStoreLane {
                width_bits,
                lane,
                ptr,
                vec,
                ..
            } => {
                let Some(max_lanes) = simd_width_max_lanes(*width_bits) else {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes: 0,
                    });
                };
                if *lane >= max_lanes {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes,
                    });
                }
                self.expect(ptr, self.env.mem_addr_types())?;
                self.check_extern_global_writable(ptr)?;
                self.expect_v128(vec)?;
            }
            Op::If { cond, .. } => {
                self.expect(cond, &INTS)?;
            }
            Op::Return { vals } => {
                let got = vals
                    .iter()
                    .map(|v| self.expr(v))
                    .collect::<Result<Vec<_>, _>>()?;
                if got != self.func.results {
                    return Err(VerifyErrorKind::ReturnMismatch {
                        expected: self.func.results.clone(),
                        got,
                    });
                }
            }
            Op::Switch {
                scrutinee, cases, ..
            } => {
                let t = self.expect(scrutinee, &INTS)?;
                for (v, _) in cases {
                    if !const_fits(t, *v, layout) {
                        return Err(VerifyErrorKind::ConstMismatch { ty: t, val: *v });
                    }
                }
            }
            Op::TypeSwitch { scrutinee, .. } => {
                self.expr(scrutinee)?;
            }
            Op::Call { func_idx, args } => {
                self.call(*func_idx, args)?;
            }
            Op::CallIndirect {
                type_idx,
                table_idx,
                callee,
                args,
            } => {
                self.call_indirect(*type_idx, *table_idx, callee, args)?;
            }
            Op::CallC {
                func_idx,
                sig_override,
                args,
                sret_dst,
                ret_local,
            } => {
                let sig = self.env.extern_func_sig(*func_idx, *sig_override)?;
                self.check_call_c_op(sig, args, sret_dst.as_ref(), *ret_local)?;
            }
            Op::CallCIndirect {
                sig_idx,
                callee,
                args,
                sret_dst,
                ret_local,
            } => {
                let sig = self.env.call_c_sig(*sig_idx)?;
                self.expect(callee, self.env.addr_types())?;
                self.check_call_c_op(sig, args, sret_dst.as_ref(), *ret_local)?;
            }
            Op::TryTable { catches, .. } => {
                for c in catches {
                    let params: Vec<Type> = match c.tag {
                        Some(t) => self.tag(t)?.to_vec(),
                        None => Vec::new(),
                    };
                    let got = c
                        .bind
                        .iter()
                        .map(|&l| self.local(l))
                        .collect::<Result<Vec<_>, _>>()?;
                    if got != params {
                        return Err(VerifyErrorKind::CatchBind {
                            expected: params,
                            got,
                        });
                    }
                }
            }
            Op::Throw { tag_idx, args } => {
                let params = self.tag(*tag_idx)?;
                self.args(args, params)?;
            }
            Op::Setjmp { buf, dest } => {
                self.expect(buf, self.env.addr_types())?;
                let t = self.local(*dest)?;
                if t != Type::I32 {
                    return Err(VerifyErrorKind::TypeMismatch {
                        expected: vec![Type::I32],
                        got: t,
                    });
                }
            }
            Op::Longjmp { buf, val } => {
                self.expect(buf, self.env.addr_types())?;
                self.expect(val, &[Type::I32])?;
            }
            Op::Await { channel, .. } => {
                self.expr(channel)?;
            }
            Op::Yield { val } | Op::Drop { val } => {
                self.expr(val)?;
            }
            Op::LocalSet { idx, val } => {
                let t = self.local(*idx)?;
                self.expect(val, &[t])?;
            }
            Op::GlobalSet { idx, val } => {
                let (t, mutable) = self.global(*idx)?;
                if !mutable {
                    return Err(VerifyErrorKind::ImmutableGlobal { idx: *idx });
                }
                self.expect(val, &[t])?;
            }
            Op::MemoryCopy { dest, src, len } => {
                self.expect(dest, self.env.mem_addr_types())?;
                self.expect(src, self.env.mem_addr_types())?;
                self.expect(len, self.env.i32_like_types())?;
            }
            Op::MemoryInit { dest, src, len, .. } => {
                self.expect(dest, self.env.mem_addr_types())?;
                self.expect(src, self.env.i32_like_types())?;
                self.expect(len, self.env.i32_like_types())?;
            }
            Op::DataDrop { .. } => {}
            Op::MemoryFill { dest, val, len } => {
                self.expect(dest, self.env.mem_addr_types())?;
                self.expect(val, self.env.i32_like_types())?;
                self.expect(len, self.env.i32_like_types())?;
            }
            Op::MemoryGrow { delta } => {
                self.expect(delta, self.env.i32_like_types())?;
            }
            Op::Atomic {
                op,
                width,
                ptr,
                val,
                replacement,
                dest,
                ..
            } => {
                if *op == AtomicOp::Store && dest.is_some() {
                    return Err(VerifyErrorKind::AtomicShape { op: *op });
                }
                let want_val = !matches!(op, AtomicOp::Load | AtomicOp::Fence);
                let want_repl = matches!(op, AtomicOp::Cmpxchg | AtomicOp::Wait);
                let has = [ptr.is_some(), val.is_some(), replacement.is_some()];
                let want = [*op != AtomicOp::Fence, want_val, want_repl];
                if has != want {
                    return Err(VerifyErrorKind::AtomicShape { op: *op });
                }
                if let Some(p) = ptr {
                    self.expect(p, self.env.mem_addr_types())?;
                }
                let want_ty = if *width == 8 { Type::I64 } else { Type::I32 };
                if *op != AtomicOp::Fence && !matches!(width, 1 | 2 | 4 | 8) {
                    return Err(VerifyErrorKind::AtomicWidth { width: *width });
                }
                for e in [val].into_iter().flatten() {
                    let got = self.expect(e, &INTS)?;
                    if is_wide_int(got, layout) != is_wide_int(want_ty, layout) {
                        return Err(VerifyErrorKind::AtomicWidth { width: *width });
                    }
                }
                if let Some(r) = replacement {
                    let got = self.expect(r, &INTS)?;
                    let want_wide = *op != AtomicOp::Wait && is_wide_int(want_ty, layout)
                        || *op == AtomicOp::Wait;
                    if is_wide_int(got, layout) != want_wide {
                        return Err(VerifyErrorKind::AtomicWidth { width: *width });
                    }
                }
                if let Some(d) = dest {
                    let t = self.local(*d)?;
                    if *op == AtomicOp::Wait || *op == AtomicOp::Notify {
                        if !is_int(t) {
                            return Err(VerifyErrorKind::AtomicShape { op: *op });
                        }
                    } else if is_wide_int(t, layout) != is_wide_int(want_ty, layout) {
                        return Err(VerifyErrorKind::AtomicWidth { width: *width });
                    }
                }
            }
            Op::Syscall { nr, args, dest } => {
                if !layout.allows_raw_syscall() {
                    return Err(VerifyErrorKind::DisallowedSyscall {
                        target: layout.target,
                    });
                }
                if args.len() > 6 {
                    return Err(VerifyErrorKind::SyscallArgCount { got: args.len() });
                }
                self.expect(nr, &[Type::I64])?;
                for a in args {
                    self.expect(a, &[Type::I64, Type::U64, Type::Ptr])?;
                }
                if let Some(d) = dest {
                    let t = self.local(*d)?;
                    if t != Type::I64 {
                        return Err(VerifyErrorKind::TypeMismatch {
                            expected: vec![Type::I64],
                            got: t,
                        });
                    }
                }
            }
            Op::Const { ty, val } => {
                if !const_fits(*ty, *val, layout) {
                    return Err(VerifyErrorKind::ConstMismatch { ty: *ty, val: *val });
                }
            }
        }
        Ok(())
    }

    /// The type of `e`, checking every node below it.
    fn expr(&self, e: &Expr) -> Result<Type, VerifyErrorKind> {
        let layout = self.env.layout();
        match e {
            Expr::Const { ty, val } => {
                if const_fits(*ty, *val, layout) {
                    Ok(*ty)
                } else {
                    Err(VerifyErrorKind::ConstMismatch { ty: *ty, val: *val })
                }
            }
            Expr::Binary { op, lhs, rhs, ty } => {
                self.expect(lhs, &[*ty])?;
                self.expect(rhs, &[*ty])?;
                if !binary_ok(*op, *ty) {
                    return Err(VerifyErrorKind::IllegalOp {
                        op: OpName::Binary(*op),
                        ty: *ty,
                    });
                }
                Ok(if is_comparison(*op) { Type::I32 } else { *ty })
            }
            Expr::Unary { op, val, ty } => {
                self.expect(val, &[*ty])?;
                if !unary_ok(*op, *ty) {
                    return Err(VerifyErrorKind::IllegalOp {
                        op: OpName::Unary(*op),
                        ty: *ty,
                    });
                }
                Ok(*ty)
            }
            Expr::Convert { from, to, val } => {
                self.expect(val, &[*from])?;
                if (*from == Type::V128 || *to == Type::V128) && from != to {
                    return Err(VerifyErrorKind::SimdTypeMismatch {
                        expected: *to,
                        got: *from,
                    });
                }
                Ok(*to)
            }
            Expr::Select {
                cond,
                then_val,
                else_val,
            } => {
                self.expect(cond, &INTS)?;
                let t = self.expr(then_val)?;
                self.expect(else_val, &[t])?;
                Ok(t)
            }
            Expr::Load { ty, ptr, .. } => {
                self.expect(ptr, self.env.mem_addr_types())?;
                Ok(load_type(*ty))
            }
            Expr::LocalGet(idx) => self.local(*idx),
            Expr::GlobalGet(idx) => Ok(self.global(*idx)?.0),
            Expr::LocalTee { idx, val } => {
                let t = self.local(*idx)?;
                self.expect(val, &[t])
            }
            Expr::MemorySize => Ok(Type::I32),
            Expr::MemoryGrow { delta } => {
                self.expect(delta, &INTS)?;
                Ok(Type::I32)
            }
            Expr::Call { func_idx, args } => single(self.call(*func_idx, args)?),
            Expr::CallIndirect {
                type_idx,
                table_idx,
                callee,
                args,
            } => single(self.call_indirect(*type_idx, *table_idx, callee, args)?),
            Expr::LabelAddr(_) => Err(VerifyErrorKind::UnloweredComputedGoto),
            Expr::SimdUnary { op, val } => {
                self.expect_v128(val)?;
                simd_unary_result(*op).ok_or(VerifyErrorKind::IllegalOp {
                    op: OpName::SimdUnary(*op),
                    ty: Type::V128,
                })
            }
            Expr::SimdBinary { op, lhs, rhs } => {
                self.expect_v128(lhs)?;
                self.expect_v128(rhs)?;
                if !simd_binary_ok(*op) {
                    return Err(VerifyErrorKind::IllegalOp {
                        op: OpName::SimdBinary(*op),
                        ty: Type::V128,
                    });
                }
                Ok(Type::V128)
            }
            Expr::SimdTernary { a, b, c, .. } => {
                self.expect_v128(a)?;
                self.expect_v128(b)?;
                self.expect_v128(c)?;
                Ok(Type::V128)
            }
            Expr::SimdShift { op, vec, shift } => {
                self.expect_v128(vec)?;
                if !simd_shift_ok(*op) {
                    return Err(VerifyErrorKind::IllegalOp {
                        op: OpName::SimdShift(*op),
                        ty: Type::V128,
                    });
                }
                let got = self.expr(shift)?;
                if got != Type::I32 {
                    return Err(VerifyErrorKind::SimdTypeMismatch {
                        expected: Type::I32,
                        got,
                    });
                }
                Ok(Type::V128)
            }
            Expr::SimdSplat { shape, val } => {
                let got = self.expr(val)?;
                if !simd_lane_accepts_scalar(*shape, got) {
                    return Err(VerifyErrorKind::SimdTypeMismatch {
                        expected: simd_lane_scalar_type(*shape),
                        got,
                    });
                }
                Ok(Type::V128)
            }
            Expr::SimdExtractLane {
                shape, lane, vec, ..
            } => {
                self.expect_v128(vec)?;
                let max_lanes = shape.lane_count();
                if *lane >= max_lanes {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes,
                    });
                }
                Ok(simd_lane_scalar_type(*shape))
            }
            Expr::SimdReplaceLane {
                shape,
                lane,
                vec,
                val,
            } => {
                self.expect_v128(vec)?;
                let max_lanes = shape.lane_count();
                if *lane >= max_lanes {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes,
                    });
                }
                let got = self.expr(val)?;
                if !simd_lane_accepts_scalar(*shape, got) {
                    return Err(VerifyErrorKind::SimdTypeMismatch {
                        expected: simd_lane_scalar_type(*shape),
                        got,
                    });
                }
                Ok(Type::V128)
            }
            Expr::SimdShuffle { lanes, lhs, rhs } => {
                self.expect_v128(lhs)?;
                self.expect_v128(rhs)?;
                for &lane in lanes {
                    if lane >= 32 {
                        return Err(VerifyErrorKind::SimdLaneOutOfRange {
                            lane,
                            max_lanes: 32,
                        });
                    }
                }
                Ok(Type::V128)
            }
            Expr::SimdLoadExt { ptr, .. } => {
                self.expect(ptr, self.env.mem_addr_types())?;
                Ok(Type::V128)
            }
            Expr::SimdLoadLane {
                width_bits,
                lane,
                ptr,
                vec,
                ..
            } => {
                let Some(max_lanes) = simd_width_max_lanes(*width_bits) else {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes: 0,
                    });
                };
                if *lane >= max_lanes {
                    return Err(VerifyErrorKind::SimdLaneOutOfRange {
                        lane: *lane,
                        max_lanes,
                    });
                }
                self.expect(ptr, self.env.mem_addr_types())?;
                self.expect_v128(vec)?;
                Ok(Type::V128)
            }
            Expr::ExternGlobalAddr(idx) => {
                if *idx as usize >= self.env.module.extern_globals.len() {
                    return Err(VerifyErrorKind::ExternGlobalOutOfRange {
                        idx: *idx,
                        count: self.env.module.extern_globals.len() as u32,
                    });
                }
                Ok(Type::Ptr)
            }
            Expr::CallC {
                func_idx,
                sig_override,
                args,
            } => {
                let sig = self.env.extern_func_sig(*func_idx, *sig_override)?;
                self.check_call_c_expr(sig, args)
            }
            Expr::CallCIndirect {
                sig_idx,
                callee,
                args,
            } => {
                let sig = self.env.call_c_sig(*sig_idx)?;
                self.expect(callee, self.env.addr_types())?;
                self.check_call_c_expr(sig, args)
            }
        }
    }
}

fn single(sig: FunctionType) -> Result<Type, VerifyErrorKind> {
    match sig.results.as_slice() {
        [t] => Ok(*t),
        _ => Err(VerifyErrorKind::CallResultArity {
            results: sig.results,
        }),
    }
}

/// Where an edge goes, before labels are resolved to nodes.
#[derive(Clone, Copy)]
enum To {
    Node(usize),
    Label(LabelId),
}

/// The op-level CFG of one function. Node ids: the ops of one body are
/// numbered contiguously before their children.
struct Cfg {
    paths: Vec<OpPath>,
    label_of: Vec<Option<LabelId>>,
    succs: Vec<Vec<usize>>,
    /// Nodes whose fallthrough leaves the function body.
    falls_off: Vec<usize>,
}

impl Cfg {
    fn build(cx: &FnCx<'_, '_>) -> Cfg {
        let mut b = CfgBuilder {
            paths: Vec::new(),
            label_of: Vec::new(),
            edges: Vec::new(),
            falls_off: Vec::new(),
        };
        b.body(&cx.func.body, &Vec::new(), None);
        let mut node_of = BTreeMap::new();
        for (n, l) in b.label_of.iter().enumerate() {
            if let Some(l) = l {
                node_of.insert(*l, n);
            }
        }
        let mut succs = vec![Vec::new(); b.paths.len()];
        for (from, to) in b.edges {
            // Every label was checked to be declared before the CFG is built.
            let t = match to {
                To::Node(n) => Some(n),
                To::Label(l) => node_of.get(&l).copied(),
            };
            if let Some(t) = t {
                succs[from].push(t);
            }
        }
        Cfg {
            paths: b.paths,
            label_of: b.label_of,
            succs,
            falls_off: b.falls_off,
        }
    }

    fn check(&self, func: &Function, require_reducible: bool) -> Result<(), Fail> {
        let n = self.paths.len();
        if n == 0 {
            return if func.results.is_empty() {
                Ok(())
            } else {
                Err((Vec::new(), VerifyErrorKind::MissingReturn))
            };
        }
        let dfs = Dfs::run(&self.succs);
        if !func.results.is_empty() {
            if let Some(&f) = self.falls_off.iter().find(|&&f| dfs.pre[f] != UNSEEN) {
                return Err((self.paths[f].clone(), VerifyErrorKind::MissingReturn));
            }
        }
        // Only the Wasm stackifier requires single-entry loops.
        if require_reducible {
            check_reducible(self, &dfs)
        } else {
            Ok(())
        }
    }
}

/// The reducibility test. Kept as its own function so it can be switched off
/// in isolation when checking that the irreducible fixtures depend on it.
fn check_reducible(cfg: &Cfg, dfs: &Dfs) -> Result<(), Fail> {
    let idom = dominators(&cfg.succs, dfs);
    for &(src, tgt) in &dfs.retreating {
        if !dominates(&idom, tgt, src) {
            return Err((
                cfg.paths[src].clone(),
                VerifyErrorKind::Irreducible {
                    label: cfg.label_of[tgt],
                    target: cfg.paths[tgt].clone(),
                },
            ));
        }
    }
    Ok(())
}

struct CfgBuilder {
    paths: Vec<OpPath>,
    label_of: Vec<Option<LabelId>>,
    edges: Vec<(usize, To)>,
    falls_off: Vec<usize>,
}

impl CfgBuilder {
    fn edge(&mut self, from: usize, to: Option<usize>) {
        match to {
            Some(t) => self.edges.push((from, To::Node(t))),
            None => self.falls_off.push(from),
        }
    }

    /// Number the ops of `body`, add their edges, and return the first op's
    /// node (or `exit` when the body is empty).
    fn body(&mut self, body: &[Op], base: &OpPath, exit: Option<usize>) -> Option<usize> {
        let first = self.paths.len();
        for (i, op) in body.iter().enumerate() {
            let mut p = base.clone();
            p.push(i);
            self.paths.push(p);
            self.label_of.push(if let Op::Label { id, .. } = op {
                Some(*id)
            } else {
                None
            });
        }
        for (i, op) in body.iter().enumerate() {
            let n = first + i;
            let next = if i + 1 < body.len() {
                Some(n + 1)
            } else {
                exit
            };
            let at = self.paths[n].clone();
            let child = |b: &mut Self, c: usize, ops: &[Op]| {
                let mut p = at.clone();
                p.push(c);
                let entry = b.body(ops, &p, next);
                b.edge(n, entry);
            };
            match op {
                Op::Jmp { target } => self.edges.push((n, To::Label(*target))),
                Op::JmpIf { target, .. } => {
                    self.edges.push((n, To::Label(*target)));
                    self.edge(n, next);
                }
                Op::BrTable {
                    targets, default, ..
                } => {
                    for t in targets {
                        self.edges.push((n, To::Label(*t)));
                    }
                    self.edges.push((n, To::Label(*default)));
                }
                Op::Return { .. }
                | Op::Unreachable
                | Op::Throw { .. }
                | Op::Longjmp { .. }
                | Op::GotoIndirect { .. } => {}
                Op::TypeSwitch { .. } | Op::Await { .. } => {
                    for (c, b) in child_bodies(op).into_iter().enumerate() {
                        child(self, c, b);
                    }
                    self.edge(n, next);
                }
                Op::Block { .. }
                | Op::Loop { .. }
                | Op::If { .. }
                | Op::Switch { .. }
                | Op::TryTable { .. } => {
                    for (c, b) in child_bodies(op).into_iter().enumerate() {
                        child(self, c, b);
                    }
                }
                _ => self.edge(n, next),
            }
        }
        if body.is_empty() {
            exit
        } else {
            Some(first)
        }
    }
}

const UNSEEN: usize = usize::MAX;

/// Iterative depth-first search from node 0. Successors are explored in
/// edge order.
struct Dfs {
    /// Preorder number, `UNSEEN` for unreachable nodes.
    pre: Vec<usize>,
    /// Reachable nodes in reverse postorder.
    rpo: Vec<usize>,
    /// Edges to a node still on the DFS stack, in discovery order.
    retreating: Vec<(usize, usize)>,
}

impl Dfs {
    fn run(succs: &[Vec<usize>]) -> Dfs {
        let n = succs.len();
        let mut pre = vec![UNSEEN; n];
        let mut on_stack = vec![false; n];
        let mut post = Vec::with_capacity(n);
        let mut retreating = Vec::new();
        let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
        pre[0] = 0;
        on_stack[0] = true;
        let mut count = 1;
        while let Some(&mut (v, ref mut k)) = stack.last_mut() {
            if let Some(&w) = succs[v].get(*k) {
                *k += 1;
                if pre[w] == UNSEEN {
                    pre[w] = count;
                    count += 1;
                    on_stack[w] = true;
                    stack.push((w, 0));
                } else if on_stack[w] {
                    retreating.push((v, w));
                }
            } else {
                on_stack[v] = false;
                post.push(v);
                stack.pop();
            }
        }
        post.reverse();
        Dfs {
            pre,
            rpo: post,
            retreating,
        }
    }
}

/// Immediate dominators (Cooper, Harvey, Kennedy: "A Simple, Fast Dominance
/// Algorithm"). `idom[0] == 0`; unreachable nodes get `UNSEEN`.
fn dominators(succs: &[Vec<usize>], dfs: &Dfs) -> Vec<usize> {
    let n = succs.len();
    let mut order = vec![UNSEEN; n];
    for (i, &v) in dfs.rpo.iter().enumerate() {
        order[v] = i;
    }
    let mut preds = vec![Vec::new(); n];
    for &v in &dfs.rpo {
        for &w in &succs[v] {
            preds[w].push(v);
        }
    }
    let mut idom = vec![UNSEEN; n];
    idom[0] = 0;
    let mut changed = true;
    while changed {
        changed = false;
        for &v in dfs.rpo.iter().skip(1) {
            let mut new = UNSEEN;
            for &p in &preds[v] {
                if idom[p] == UNSEEN {
                    continue;
                }
                new = if new == UNSEEN {
                    p
                } else {
                    intersect(&idom, &order, p, new)
                };
            }
            if new != idom[v] {
                idom[v] = new;
                changed = true;
            }
        }
    }
    idom
}

fn intersect(idom: &[usize], order: &[usize], mut a: usize, mut b: usize) -> usize {
    while a != b {
        while order[a] > order[b] {
            a = idom[a];
        }
        while order[b] > order[a] {
            b = idom[b];
        }
    }
    a
}

/// Whether `a` dominates `b` (both reachable).
fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    loop {
        if b == a {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = idom[b];
    }
}

#[cfg(test)]
mod tests;
