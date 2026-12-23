//! Linux Native64 lowering for NJVM v2 flat functions and straight-line blocks.
//! Values live in 16-byte slots across calls, including both halves of V128.
mod abi;
mod arithmetic;
mod cfg;
mod emit;
mod registers;
pub mod ssa_lower;
use crate::{
    collections::{vec, Vec},
    object::*,
    target::*,
    CodegenError,
};
pub use abi::{classify, Argument, Piece, Place, Plan};
pub use cfg::{compile_module, compile_module_with_optimization};
pub use ssa_lower::{
    lower_block_to_ssa, lower_function_to_ssa, lower_module_to_ssa, njvm_type_to_ssa,
    NativeSsaFunction, NativeSsaModule,
};
use emit::Base::*;
use njvm_ir::{AbiType, ConstVal, Expr, MemType, Module, Op, TargetLayout};
fn bad(msg: &'static str) -> CodegenError {
    CodegenError::invalid(msg)
}
type Result<T> = core::result::Result<T, CodegenError>;
struct Emitter<'a> {
    level: crate::OptimizationLevel,
    module: &'a Module,
    arm: bool,
    code: Vec<u8>,
    relocs: Vec<Relocation>,
    symbols: Vec<ExternSymbol>,
}

/// Compile verified NJVM operations to a C-callable `void name(void *locals)`.
/// The caller supplies one readable/writable 16-byte slot per local, low bytes
/// first. Struct values use pointer slots. Unsupported IR is rejected.
pub fn compile_block(
    target: TargetSpec,
    module: &Module,
    name: &str,
    ops: &[Op],
) -> Result<CompiledObject> {
    let mut e = Emitter::new(target, module)?;
    e.enter();
    for op in ops {
        e.op(op)?
    }
    e.leave();
    let size = e.code.len() as u64;
    Ok(e.finish(
        target,
        vec![SymbolDef {
            id: SymbolId(0),
            name: name.into(),
            section: SectionId(0),
            offset: 0,
            size,
            linkage: SymbolLinkage::Global,
            kind: SymbolKind::Function,
        }],
    ))
}
impl<'a> Emitter<'a> {
    fn new(target: TargetSpec, module: &'a Module) -> Result<Self> {
        let arm = match (target.arch, target.abi) {
            (TargetArch::AArch64, TargetAbi::Aapcs64Linux) => true,
            (TargetArch::X86_64, TargetAbi::SysV) => false,
            _ => return Err(bad("unsupported native target")),
        };
        if target.os != TargetOs::Linux
            || target.exec_mode != ExecMode::Native64
            || target.use_guard_pages
            || target.variadic_on_stack
            || module.target_layout
                != if arm {
                    TargetLayout::linux_arm64()
                } else {
                    TargetLayout::linux_x86_64()
                }
        {
            return Err(bad("expected matching Linux Native64 layout"));
        }
        Ok(Self {
            level: crate::OptimizationLevel::O0,
            module,
            arm,
            code: Vec::new(),
            relocs: Vec::new(),
            symbols: Vec::new(),
        })
    }
    fn finish(self, target: TargetSpec, symbols: Vec<SymbolDef>) -> CompiledObject {
        CompiledObject {
            target,
            sections: vec![SectionData {
                id: SectionId(0),
                kind: SectionKind::Text,
                name: ".text".into(),
                align: 16,
                bytes: self.code,
                bss_size: 0,
            }],
            symbols,
            extern_symbols: self.symbols,
            relocations: self.relocs,
            trap_sites: Vec::new(),
        }
    }
}
fn local(i: u32) -> Result<u32> {
    if i >= 1 << 27 {
        return Err(bad("local offset overflow"));
    }
    Ok(i * 16)
}
fn lane_size(bits: u8, lane: u8) -> Result<u32> {
    if !matches!(bits, 8 | 16 | 32 | 64) || lane >= 128 / bits {
        return Err(bad("invalid SIMD lane"));
    }
    Ok(u32::from(bits) / 8)
}
fn width(t: MemType) -> u32 {
    use MemType::*;
    match t {
        I8 | U8 => 1,
        I16 | U16 => 2,
        I32 | F32 => 4,
        V128 => 16,
        _ => 8,
    }
}
enum Callee<'a> {
    Internal(u32),
    Direct(u32, Option<u32>),
    Indirect(u32, &'a Expr),
}
use Callee::*;
impl Emitter<'_> {
    fn symbol(&mut self, name: &str, kind: ExternSymbolKind) -> ExternSymbolId {
        if let Some(s) = self
            .symbols
            .iter()
            .find(|s| s.name.as_str() == name && s.kind == kind)
        {
            return s.id;
        }
        let id = ExternSymbolId(self.symbols.len() as u32);
        self.symbols.push(ExternSymbol {
            id,
            name: name.into(),
            kind,
        });
        id
    }
    fn op(&mut self, op: &Op) -> Result<()> {
        self.adjust(32, true);
        match op {
            Op::LocalSet { idx, val } => {
                self.expr(val, 0)?;
                self.copy(Sp, 0, Local, local(*idx)?, 16)
            }
            Op::Store {
                ty,
                ptr,
                val,
                offset,
                ..
            } => {
                if let Expr::ExternGlobalAddr(i) = ptr {
                    if !self
                        .module
                        .extern_globals
                        .get(*i as usize)
                        .is_some_and(|g| g.mutable)
                    {
                        return Err(bad("invalid external store"));
                    }
                }
                self.expr(ptr, 0)?;
                self.expr(val, 16)?;
                self.pointer(0, *offset);
                self.copy(Sp, 16, Ptr, 0, width(*ty))
            }
            Op::SimdStoreLane {
                width_bits,
                lane,
                ptr,
                vec,
                offset,
                ..
            } => {
                let n = lane_size(*width_bits, *lane)?;
                self.expr(ptr, 0)?;
                self.expr(vec, 16)?;
                self.pointer(0, *offset);
                self.copy(Sp, 16 + n * u32::from(*lane), Ptr, 0, n)
            }
            Op::Call { func_idx, args } => {
                self.call(Internal(*func_idx), args, None, None, None)?
            }
            Op::CallC {
                func_idx,
                sig_override,
                args,
                sret_dst,
                ret_local,
            } => self.call(
                Direct(*func_idx, *sig_override),
                args,
                sret_dst.as_ref(),
                *ret_local,
                None,
            )?,
            Op::CallCIndirect {
                sig_idx,
                callee,
                args,
                sret_dst,
                ret_local,
            } => self.call(
                Indirect(*sig_idx, callee),
                args,
                sret_dst.as_ref(),
                *ret_local,
                None,
            )?,
            _ => return Err(bad("unsupported native block operation")),
        }
        self.adjust(32, false);
        Ok(())
    }
    fn expr(&mut self, e: &Expr, out: u32) -> Result<()> {
        // LocalSet copies a full slot. Never expose stale stack bytes for scalars.
        self.literal(0);
        self.mem(false, Sp, out + 8, 11, 8, false);
        match e {
            Expr::LocalGet(i) => self.copy(Local, local(*i)?, Sp, out, 16),
            Expr::LocalTee { idx, val } => {
                self.expr(val, out)?;
                self.copy(Sp, out, Local, local(*idx)?, 16)
            }
            Expr::Const { val, .. } => {
                let x = match *val {
                    ConstVal::I32(x) => x as u64,
                    ConstVal::I64(x) => x as u64,
                    ConstVal::F32(x) => x as u64,
                    ConstVal::F64(x) => x,
                    ConstVal::V128(b) => {
                        self.literal(u64::from_le_bytes(b[8..].try_into().unwrap()));
                        self.mem(false, Sp, out + 8, 11, 8, false);
                        u64::from_le_bytes(b[..8].try_into().unwrap())
                    }
                };
                self.literal(x);
                self.mem(false, Sp, out, 11, 8, false)
            }
            Expr::ExternGlobalAddr(i) => {
                let g = self
                    .module
                    .extern_globals
                    .get(*i as usize)
                    .ok_or(bad("unknown external global"))?;
                let id = self.symbol(&g.name, ExternSymbolKind::Data);
                self.global(id);
                self.mem(false, Sp, out, 11, 8, false)
            }
            Expr::Load {
                ptr, offset, ty, ..
            } => {
                self.expr(ptr, out)?;
                self.pointer(out, *offset);
                let n = width(*ty);
                if n == 16 {
                    self.copy(Ptr, 0, Sp, out, 16)
                } else {
                    self.mem(true, Ptr, 0, 11, n, false);
                    self.extend(n, matches!(ty, MemType::I8 | MemType::I16));
                    self.mem(false, Sp, out, 11, 8, false)
                }
            }
            Expr::SimdLoadLane {
                width_bits,
                lane,
                ptr,
                vec,
                offset,
                ..
            } => {
                let n = lane_size(*width_bits, *lane)?;
                self.adjust(16, true);
                self.expr(ptr, 0)?;
                self.expr(vec, out + 16)?;
                self.pointer(0, *offset);
                self.copy(Ptr, 0, Sp, out + 16 + n * u32::from(*lane), n);
                self.adjust(16, false)
            }
            Expr::Call { func_idx, args } => {
                self.call(Internal(*func_idx), args, None, None, Some(out))?
            }
            Expr::CallC {
                func_idx,
                sig_override,
                args,
            } => self.call(
                Direct(*func_idx, *sig_override),
                args,
                None,
                None,
                Some(out),
            )?,
            Expr::CallCIndirect {
                sig_idx,
                callee,
                args,
            } => self.call(Indirect(*sig_idx, callee), args, None, None, Some(out))?,
            _ => return Err(bad("unsupported native operand")),
        }
        Ok(())
    }
    fn transfer(&mut self, p: Piece, slot: u32, arg: bool) {
        let off = slot + p.offset;
        match p.place {
            Place::Stack(d) => self.copy(Sp, off, Sp, d, p.bytes),
            Place::Gp(i) => {
                let r = if self.arm {
                    i
                } else if arg {
                    [7, 6, 2, 1, 8, 9][i as usize]
                } else {
                    [0, 2][i as usize]
                };
                self.mem(arg, Sp, off, r, 8, false)
            }
            Place::Fp(i) => self.mem(arg, Sp, off, i, p.bytes.next_power_of_two().max(4), true),
            Place::Sret => self.mem(true, Sp, slot, if self.arm { 8 } else { 7 }, 8, false),
        }
    }
    fn normalize(&mut self, t: AbiType, slot: u32) {
        use AbiType::*;
        let n = match t {
            I8 | U8 => 1,
            I16 | U16 => 2,
            I32 | U32 | F32 => 4,
            _ => return,
        };
        self.mem(true, Sp, slot, 11, n, false);
        self.extend(n, matches!(t, I8 | I16));
        self.mem(false, Sp, slot, 11, 8, false)
    }
    fn call(
        &mut self,
        callee: Callee,
        args: &[Expr],
        dst: Option<&Expr>,
        ret: Option<u32>,
        out: Option<u32>,
    ) -> Result<()> {
        let m = self.module;
        let signature = |i: u32| {
            m.call_c_sigs
                .get(i as usize)
                .ok_or(bad("unknown C signature"))
        };
        let internal;
        let (sig, id) = match callee {
            Direct(i, over) => {
                let f = m
                    .extern_funcs
                    .get(i as usize)
                    .ok_or(bad("unknown external function"))?;
                (
                    signature(over.unwrap_or(f.sig))?,
                    Some(RelocTarget::ExternSymbol(
                        self.symbol(&f.name, ExternSymbolKind::Function),
                    )),
                )
            }
            Indirect(i, _) => (signature(i)?, None),
            Internal(i) => {
                internal =
                    cfg::signature(m.functions.get(i as usize).ok_or(bad("unknown function"))?);
                (&internal, Some(RelocTarget::LocalSymbol(SymbolId(i))))
            }
        };
        let aggregate = matches!(sig.ret, AbiType::Struct(_));
        if args.len() != sig.params.len()
            || aggregate != dst.is_some()
            || (aggregate || sig.ret == AbiType::Void) && (ret.is_some() || out.is_some())
        {
            return Err(bad("invalid CallC arguments or result"));
        }
        let plan = classify(
            if self.arm {
                TargetAbi::Aapcs64Linux
            } else {
                TargetAbi::SysV
            },
            &m.abi_structs,
            sig,
        )?;
        // Outgoing stack arguments and ARM copies precede private staging slots.
        // Evaluate everything before assigning registers so nested calls cannot clobber them.
        if plan.frame > 1024 * 1024 {
            return Err(bad("native call frame exceeds 1 MiB"));
        }
        let result = plan.frame;
        let dest = result + 64;
        let target = dest + 16;
        let mut frame = target + 16;
        let mut slots = Vec::new();
        for a in &plan.args {
            slots.push(frame);
            frame = frame
                .checked_add(if a.copy.is_some() {
                    16
                } else {
                    abi::round(a.size, 16)
                })
                .ok_or(bad("frame overflow"))?
        }
        if frame > 1024 * 1024 {
            return Err(bad("native call frame exceeds 1 MiB"));
        }
        self.adjust(frame, true);
        if let Indirect(_, e) = callee {
            self.expr(e, target)?
        }
        if let Some(d) = dst {
            self.expr(d, dest)?
        }
        for (i, a) in plan.args.iter().enumerate() {
            let s = slots[i];
            self.expr(&args[i], s)?;
            let t = sig.params[i];
            if matches!(t, AbiType::Struct(_)) {
                self.pointer(s, 0);
                self.copy(Ptr, 0, Sp, a.copy.unwrap_or(s), a.size);
                if let Some(c) = a.copy {
                    self.addr(c);
                    self.mem(false, Sp, s, 11, 8, false)
                }
            } else if t == AbiType::F32 && sig.fixed_args.is_some_and(|n| i >= n as usize) {
                self.promote_float(s)
            } else {
                self.normalize(t, s)
            }
        }
        let hidden = plan.result.first().is_some_and(|p| p.place == Place::Sret);
        if hidden {
            self.transfer(plan.result[0], dest, true)
        }
        if hidden || self.level == crate::OptimizationLevel::O0
            || !self.register_args(&plan, &slots, frame)?
        {
            for (a, s) in plan.args.iter().zip(slots) {
                for &p in &a.pieces {
                    self.transfer(p, s, true)
                }
            }
        }
        if id.is_none() {
            self.pointer(target, 0)
        }
        self.invoke(id, plan.xmm);
        if !hidden {
            for &p in &plan.result {
                self.transfer(p, result, false)
            }
            if let AbiType::Struct(id) = sig.ret {
                self.pointer(dest, 0);
                self.copy(Sp, result, Ptr, 0, m.abi_structs[id.0 as usize].size)
            } else if ret.is_some() || out.is_some() {
                self.normalize(sig.ret, result);
                let n = if sig.ret == AbiType::V128 { 16 } else { 8 };
                if let Some(i) = ret {
                    self.copy(Sp, result, Local, local(i)?, n)
                }
                if let Some(s) = out {
                    self.copy(Sp, result, Sp, frame + s, n)
                }
            }
        }
        self.adjust(frame, false);
        Ok(())
    }
}
