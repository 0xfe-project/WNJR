//! Native dialect of prepared SSA: local slots are canonical across edges.
//! Each expression defines one block-local SSA value. Operands of shallow
//! operations are LocalGet references to the defining value's spill slot.
use super::*;
use crate::middle::{
    frame::{FrameSlot, FrameSpan},
    ssa_ir::{
        ir::{SsaBlock, SsaEdge, SsaTerminator as Term, SsaValue},
        target::SsaTarget,
    },
};
use alloc::{collections::BTreeMap, format};
use njvm_ir::{CallCSig, ExportKind, Function, Type};

enum Inst {
    Define(SsaValue, Expr),
    Effect(Op),
}
type Block = SsaBlock<Inst>;
fn edge(id: u32) -> SsaEdge {
    SsaEdge {
        target: SsaTarget(id),
        bindings: Vec::new(),
    }
}
fn block(id: u32) -> Block {
    Block {
        id: SsaTarget(id),
        params: Vec::new(),
        ops: Vec::new(),
        extra_args: Vec::new(),
        terminator: Term::TrapUnreachable,
    }
}

struct Builder {
    current: Block,
    next: u32,
    base: u32,
    peak: u32,
}
impl Builder {
    fn define(&mut self, mut expr: Expr) -> SsaValue {
        expr.visit_operands_mut(&mut |x| self.operand(x));
        let dst = SsaValue(self.next);
        self.next += 1;
        self.peak = self.peak.max(self.next);
        self.current.ops.push(Inst::Define(dst, expr));
        dst
    }
    fn operand(&mut self, e: &mut Expr) {
        let value = self.define(core::mem::replace(e, Expr::LocalGet(0)));
        *e = Expr::LocalGet(value.0);
    }
    fn finish(&mut self, blocks: &mut Vec<Block>, term: Term) {
        self.current.terminator = term;
        let next = block(self.current.id.0 + 1);
        blocks.push(core::mem::replace(&mut self.current, next));
        self.next = self.base;
    }
}
fn ends(op: &Op) -> bool {
    matches!(
        op,
        Op::Jmp { .. }
            | Op::JmpIf { .. }
            | Op::BrTable { .. }
            | Op::Return { .. }
            | Op::Unreachable
    )
}
fn lower(f: &Function, body: &[Op], level: crate::OptimizationLevel) -> Result<(Vec<Block>, u32)> {
    let mut labels = BTreeMap::new();
    let mut id = 0;
    let mut occupied = false;
    for op in body {
        if let Op::Label { id: l, .. } = op {
            if occupied {
                id += 1;
                occupied = false;
            }
            labels.insert(*l, id);
        } else if ends(op) {
            id += 1;
            occupied = false;
        } else {
            occupied = true;
        }
    }
    let dest = |l: u32| edge(labels[&l]);
    let base = (f.params.len() + f.locals.len()) as u32;
    let mut b = Builder {
        current: block(0),
        next: base,
        base,
        peak: base,
    };
    let mut blocks = Vec::new();
    for mut op in body.iter().cloned() {
        let next = b.current.id.0 + 1;
        let term = match op {
            Op::Label { id, .. } if labels[&id] == next => Term::Goto(edge(next)),
            Op::Label { .. } => continue,
            Op::Jmp { target } => Term::Goto(dest(target)),
            Op::JmpIf {
                cond:
                    Expr::Const {
                        ty: Type::I32,
                        val: ConstVal::I32(value),
                    },
                target,
            } if level.folds_constant_branches() => {
                Term::Goto(if value == 0 { edge(next) } else { dest(target) })
            }
            Op::JmpIf { cond, target } => Term::Branch {
                cond: b.define(cond),
                then_edge: dest(target),
                else_edge: edge(next),
            },
            Op::BrTable {
                index,
                targets,
                default,
            } => Term::BrTable {
                index: b.define(index),
                entries: targets
                    .into_iter()
                    .chain(core::iter::once(default))
                    .map(dest)
                    .collect(),
            },
            Op::Return { vals } => {
                let results = if let Some(x) = vals.into_iter().next() {
                    let v = b.define(x);
                    Some(FrameSpan::new(
                        FrameSlot(v.0.try_into().map_err(|_| bad("return slot overflow"))?),
                        1,
                    ))
                } else {
                    None
                };
                Term::Return { results }
            }
            Op::Unreachable => Term::TrapUnreachable,
            Op::Nop | Op::Const { .. } => continue,
            Op::Drop { val } => {
                b.define(val);
                continue;
            }
            Op::Store { .. }
            | Op::SimdStoreLane { .. }
            | Op::LocalSet { .. }
            | Op::Call { .. }
            | Op::CallC { .. }
            | Op::CallCIndirect { .. } => {
                njvm_ir::computed_goto::for_each_expr_mut(&mut op, &mut |e| b.operand(e));
                b.current.ops.push(Inst::Effect(op));
                continue;
            }
            _ => return Err(bad("unsupported native statement")),
        };
        b.finish(&mut blocks, term);
    }
    b.finish(
        &mut blocks,
        if f.results.is_empty() {
            Term::Return { results: None }
        } else {
            Term::TrapUnreachable
        },
    );
    if b.peak > 65535 {
        return Err(bad("native frame exceeds 1 MiB"));
    }
    Ok((blocks, b.peak * 16))
}
fn semantic_type(t: Type) -> crate::middle::ssa_ir::core::Type {
    use crate::middle::ssa_ir::core::{AddressSpace, Type as CoreType};
    match t {
        Type::I8 | Type::U8 => CoreType::I8,
        Type::I16 | Type::U16 => CoreType::I16,
        Type::I32 | Type::U32 => CoreType::I32,
        Type::I64 | Type::U64 => CoreType::I64,
        Type::F32 => CoreType::F32,
        Type::F64 => CoreType::F64,
        Type::Ptr => CoreType::Ptr {
            address_space: AddressSpace::Native,
            bits: 64,
        },
        Type::V128 => CoreType::V128,
    }
}
fn abi_type(t: Type) -> AbiType {
    use Type::*;
    match t {
        I8 => AbiType::I8,
        U8 => AbiType::U8,
        I16 => AbiType::I16,
        U16 => AbiType::U16,
        I32 => AbiType::I32,
        U32 => AbiType::U32,
        I64 => AbiType::I64,
        U64 => AbiType::U64,
        F32 => AbiType::F32,
        F64 => AbiType::F64,
        Ptr => match semantic_type(t) {
            crate::middle::ssa_ir::core::Type::Ptr {
                address_space: crate::middle::ssa_ir::core::AddressSpace::Native,
                bits: 64,
            } => AbiType::Ptr,
            _ => unreachable!("native pointer type mapping must preserve address space and width"),
        },
        V128 => AbiType::V128,
    }
}
pub(super) fn signature(f: &Function) -> CallCSig {
    CallCSig {
        params: f.params.iter().copied().map(abi_type).collect(),
        ret: f.results.first().copied().map_or(AbiType::Void, abi_type),
        fixed_args: None,
    }
}
/// Compile verified flat control flow using native C entry/return conventions.
/// Use njvm::compile to resolve pre-lowering markers first.
pub fn compile_module(target: TargetSpec, m: &Module) -> Result<CompiledObject> {
    compile_module_with_optimization(target, m, crate::OptimizationLevel::O0)
}

/// Compile a verified Native64 module using the selected optimization policy.
pub fn compile_module_with_optimization(
    target: TargetSpec,
    m: &Module,
    level: crate::OptimizationLevel,
) -> Result<CompiledObject> {
    let mut e = Emitter::new(target, m)?;
    njvm_ir::verify_module(m).map_err(|_| bad("invalid native module"))?;
    if !m.imports.is_empty()
        || !m.data.is_empty()
        || !m.globals.is_empty()
        || !m.elements.is_empty()
    {
        return Err(bad("unsupported native module state"));
    }
    let mut symbols = Vec::new();
    let mut names = vec![None; m.functions.len()];
    let mut aliases = Vec::new();
    for x in &m.exports {
        if x.kind != ExportKind::Function {
            return Err(bad("expected function export"));
        }
        let name = names
            .get_mut(x.index as usize)
            .ok_or(bad("invalid export index"))?;
        if name.is_some() {
            aliases.push(x)
        } else {
            *name = Some(x.name.clone())
        }
    }
    for (i, f) in m.functions.iter().enumerate() {
        if f.results.len() > 1 {
            return Err(bad("multiple native results"));
        }
        let offset = e.code.len() as u64;
        e.function(target, f, level)?;
        let size = e.code.len() as u64 - offset;
        let (name, linkage) = match names[i].take() {
            Some(name) => (name, SymbolLinkage::Global),
            None => (format!(".Lnjvm_{i}"), SymbolLinkage::Local),
        };
        symbols.push(SymbolDef {
            id: SymbolId(i as u32),
            name,
            section: SectionId(0),
            offset,
            size,
            linkage,
            kind: SymbolKind::Function,
        });
    }
    // Keep the first N symbol IDs identical to the function indices.
    for x in aliases {
        let mut symbol = symbols[x.index as usize].clone();
        symbol.name = x.name.clone();
        symbol.id = SymbolId(symbols.len() as u32);
        symbols.push(symbol);
    }
    Ok(e.finish(target, symbols))
}

// Local code references are resolved after layout. Table words are signed
// offsets from the table base, so no load-address relocation is necessary.
struct Fix {
    at: usize,
    base: usize,
    target: SsaTarget,
    branch: bool,
}
impl Emitter<'_> {
    fn function(
        &mut self,
        t: TargetSpec,
        f: &Function,
        level: crate::OptimizationLevel,
    ) -> Result<()> {
        self.level = level;
        // A leading address of the reserved wcc frame denotes per-call storage,
        // never a process-global object. Keep space above the SSA spill slots.
        let mut body = f.body.as_slice();
        let mut storage = None;
        if let Some(Op::LocalSet {
            idx,
            val: Expr::ExternGlobalAddr(id),
        }) = body.first()
        {
            let g = &self.module.extern_globals[*id as usize];
            if g.name == format!("__wcc_frame_{}", g.size) {
                if g.size > 1 << 20 || g.size % 16 != 0 {
                    return Err(bad("invalid native frame"));
                }
                storage = Some((*idx, g.size));
                body = &body[1..];
            }
        }
        let (blocks, slots) = lower(f, body, level)?;
        let frame = slots + storage.map_or(0, |(_, n)| n);
        let sig = signature(f);
        let plan = classify(t.abi, &[], &sig)?;
        self.enter();
        self.adjust(frame, true);
        if self.arm {
            self.word(0x910003f3)
        } else {
            self.bytes(&[0x49, 0x89, 0xe4])
        }
        for (i, a) in plan.args.iter().enumerate() {
            let slot = i as u32 * 16;
            match a.pieces[0].place {
                Place::Gp(r) => self.mem(
                    false,
                    Local,
                    slot,
                    if self.arm {
                        r
                    } else {
                        [7, 6, 2, 1, 8, 9][r as usize]
                    },
                    8,
                    false,
                ),
                Place::Fp(r) => self.mem(false, Local, slot, r, a.size, true),
                Place::Stack(d) => self.copy(Sp, frame + 16 + d, Local, slot, a.size),
                _ => return Err(bad("unexpected hidden argument")),
            }
            self.normalize(sig.params[i], slot);
        }
        self.literal(0);
        for i in f.params.len()..f.params.len() + f.locals.len() {
            for j in [0, 8] {
                self.mem(false, Local, i as u32 * 16 + j, 11, 8, false)
            }
        }
        if let Some((idx, _)) = storage {
            self.addr(slots);
            self.mem(false, Local, local(idx)?, 11, 8, false);
        }
        let mut offsets = Vec::new();
        let mut fixes = Vec::new();
        for b in blocks {
            offsets.push(self.code.len());
            for inst in b.ops {
                match inst {
                    Inst::Define(dst, x) => self.value(dst.0, &x)?,
                    Inst::Effect(op) => self.op(&op)?,
                }
            }
            match b.terminator {
                Term::Goto(edge) => self.jump(edge, &mut fixes),
                Term::Branch {
                    cond,
                    then_edge,
                    else_edge,
                } => {
                    self.mem(true, Local, local(cond.0)?, 11, 8, false);
                    // Skip the first unconditional jump on zero.
                    if self.arm {
                        self.word(0xb400004b)
                    } else {
                        self.bytes(&[0x4d, 0x85, 0xdb, 0x74, 5])
                    }
                    self.jump(then_edge, &mut fixes);
                    self.jump(else_edge, &mut fixes);
                }
                Term::BrTable { index, mut entries } => {
                    let default = entries.pop().unwrap();
                    if !entries.is_empty() {
                        self.mem(true, Local, local(index.0)?, 11, 4, false);
                        self.literal_count(entries.len() as u32);
                        self.jump(default, &mut fixes);
                        // x10/r10 = table; sign extend table[index], add base, branch.
                        if self.arm {
                            for w in [0x1000008a, 0xb8ab794b, 0x8b0b014a, 0xd61f0140] {
                                self.word(w)
                            }
                        } else {
                            self.bytes(&[
                                0x4c, 0x8d, 0x15, 10, 0, 0, 0, 0x4f, 0x63, 0x1c, 0x9a, 0x4d, 0x01,
                                0xda, 0x41, 0xff, 0xe2,
                            ])
                        }
                        let base = self.code.len();
                        for e in entries {
                            fixes.push(Fix {
                                at: self.code.len(),
                                base,
                                target: e.target,
                                branch: false,
                            });
                            self.word(0)
                        }
                    } else {
                        self.jump(default, &mut fixes)
                    }
                }
                Term::Return { results } => {
                    if let Some(span) = results {
                        let slot = span.start.0 as u32 * 16;
                        let p = plan.result[0];
                        let fp = matches!(p.place, Place::Fp(_));
                        self.mem(true, Local, slot, 0, if fp { p.bytes } else { 8 }, fp)
                    }
                    self.adjust(frame, false);
                    self.leave()
                }
                Term::TrapUnreachable => {
                    if self.arm {
                        self.word(0xd4200000)
                    } else {
                        self.bytes(&[15, 11])
                    }
                }
                _ => return Err(bad("unsupported native terminator")),
            }
        }
        for fix in fixes {
            let delta = offsets[fix.target.as_usize()] as i64 - fix.base as i64;
            let word = if fix.branch && self.arm {
                if !(-(1 << 27)..1 << 27).contains(&delta) {
                    return Err(bad("branch out of range"));
                }
                0x14000000 | ((delta >> 2) as u32 & 0x3ffffff)
            } else {
                i32::try_from(delta).map_err(|_| bad("code offset overflow"))? as u32
            };
            self.code[fix.at..fix.at + 4].copy_from_slice(&word.to_le_bytes());
        }
        Ok(())
    }
    fn jump(&mut self, e: SsaEdge, fixes: &mut Vec<Fix>) {
        if !self.arm {
            self.code.push(0xe9)
        }
        let at = self.code.len();
        fixes.push(Fix {
            at,
            base: if self.arm { at } else { at + 4 },
            target: e.target,
            branch: true,
        });
        self.word(0)
    }
    fn literal_count(&mut self, n: u32) {
        // Unsigned bounds check, skipping the default jump if index < count.
        if self.arm {
            self.word(0x5280000a | ((n & 65535) << 5));
            self.word(0x72a0000a | ((n >> 16) << 5));
            self.word(0x6b0a017f);
            self.word(0x54000043)
        } else {
            self.bytes(&[0x41, 0x81, 0xfb]);
            self.word(n);
            self.bytes(&[0x72, 5])
        }
    }
}

#[cfg(test)]
mod semantic_type_tests {
    use super::*;
    #[test]
    fn native_pointer_maps_to_native_address_space() {
        assert_eq!(
            semantic_type(Type::Ptr),
            crate::middle::ssa_ir::core::Type::Ptr {
                address_space: crate::middle::ssa_ir::core::AddressSpace::Native,
                bits: 64,
            }
        );
    }
}
