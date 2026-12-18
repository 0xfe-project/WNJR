//! Reconstruct local SSA for GP ALU runs. Keep all live-in/out locations fixed,
//! including implicit uses in subsequent ops, calls and exceptional edges.
use super::BackendConfig;
use crate::vm::jit::machine::machine_ir::*;
use alloc::vec::Vec;
use codegen_core::regalloc2_adapter::*;

fn parts(k: &MachineInstKind) -> Option<(MachineReg, [MachineValue; 2])> {
    match *k {
        MachineInstKind::IntBinary { dst, lhs, rhs, .. } => Some((dst, [lhs, rhs])),
        MachineInstKind::IntUnary { dst, src, .. }
        | MachineInstKind::Move {
            dst,
            src,
            owner: MachineRegOwner::LinearValue,
            ty: MachineStorageType::GpI64 | MachineStorageType::GpWord,
        } => Some((dst, [src, MachineValue::Imm64(0)])),
        _ => None,
    }
}
fn preg(r: MachineReg) -> PReg {
    PReg::new(r.0 as usize, RegClass::Int)
}
fn reg(a: Allocation) -> Option<MachineReg> {
    Some(MachineReg(a.as_reg()?.hw_enc() as u16))
}
fn allocate(ops: &[MachineInst], config: BackendConfig) -> Option<Vec<MachineInst>> {
    let mut region = Region::default();
    let mut lanes = [None; 64];
    let mut defined = [false; 64];
    let mut regs = Vec::new();
    let mut entry = Vec::new();
    for op in ops {
        let (dst, args) = parts(&op.kind)?;
        let mut operands = Vec::new();
        for arg in args {
            if let MachineValue::Reg(r) = arg {
                let i = r.0 as usize;
                let v = *lanes[i].get_or_insert_with(|| {
                    let v = region.fresh(RegClass::Int);
                    entry.push(Operand::reg_fixed_def(v, preg(r)));
                    v
                });
                operands.push(Operand::reg_use(v));
            }
        }
        let i = dst.0 as usize;
        if !defined[i] {
            regs.push(preg(dst));
            defined[i] = true;
        }
        let v = region.fresh(RegClass::Int);
        lanes[i] = Some(v);
        operands.push(Operand::reg_def(v));
        region.instructions.push(operands);
    }
    // Read-only inputs must not be overwritten, even if their last explicit use
    // precedes the end of this region. Reserve their original lanes through exit.
    let mut exit = Vec::new();
    for (i, v) in lanes.into_iter().enumerate() {
        if let Some(v) = v {
            let p = PReg::new(i, RegClass::Int);
            if !defined[i] {
                regs.push(p);
            }
            exit.push(Operand::reg_fixed_use(v, p));
        }
    }
    region.instructions.insert(0, entry);
    region.instructions.push(exit);
    let out = region.allocate(config.optimization_level, &regs)?;
    // The Wasm frame is already frozen. Fall back atomically on stack edits.
    let mut result = Vec::new();
    for item in out.block_insts_and_edits(&region, Block::new(0)) {
        match item {
            InstOrEdit::Edit(Edit::Move { from, to }) => {
                if from != to {
                    result.push(MachineInst {
                        kind: MachineInstKind::Move {
                            owner: MachineRegOwner::LinearValue,
                            ty: MachineStorageType::GpI64,
                            dst: reg(*to)?,
                            src: MachineValue::Reg(reg(*from)?),
                        },
                    });
                }
            }
            InstOrEdit::Inst(i) if i.index() > 0 && i.index() <= ops.len() => {
                let mut op = ops[i.index() - 1].clone();
                let a = out.inst_allocs(i);
                let mut inputs = a.iter();
                let mut rename = |x: &mut MachineValue| -> Option<()> {
                    if let MachineValue::Reg(r) = x {
                        *r = reg(*inputs.next()?)?;
                    }
                    Some(())
                };
                let dest = reg(*a.last()?)?;
                match &mut op.kind {
                    MachineInstKind::IntBinary { dst, lhs, rhs, .. } => {
                        rename(lhs)?;
                        rename(rhs)?;
                        *dst = dest;
                    }
                    MachineInstKind::IntUnary { dst, src, .. }
                    | MachineInstKind::Move { dst, src, .. } => {
                        rename(src)?;
                        *dst = dest;
                    }
                    _ => return None,
                }
                result.push(op);
            }
            _ => {}
        }
    }
    Some(result)
}
pub(super) fn rewrite(block: &mut MachineBlock, config: BackendConfig) {
    let valid = |r: MachineReg| r.0 >= 4 && r.0 < 4 + config.gp_volatile_dynamic as u16 && r.0 < 63;
    let eligible = |op: &MachineInst| {
        parts(&op.kind).is_some_and(|(d, args)| {
            valid(d)
                && args.iter().all(|a| match a {
                    MachineValue::Reg(r) => valid(*r),
                    MachineValue::Imm64(_) => true,
                    _ => false,
                })
        })
    };
    let mut start = 0;
    while start < block.ops.len() {
        if !eligible(&block.ops[start]) {
            start += 1;
            continue;
        }
        let end = start
            + block.ops[start..]
                .iter()
                .take(128)
                .take_while(|op| eligible(op))
                .count();
        if end - start >= 2 {
            if let Some(new) = allocate(&block.ops[start..end], config) {
                let len = new.len();
                block.ops.splice(start..end, new);
                start += len;
                continue;
            }
        }
        start = end;
    }
}
