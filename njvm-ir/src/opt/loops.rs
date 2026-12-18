//! Loop-invariant code motion on flat NJVM-IR bodies.
//!
//! A computation inside a loop whose inputs the loop never changes produces the
//! same value on every iteration, so it is computed once in front of the loop
//! instead. This pass is deliberately narrow: it only moves a statement that
//!
//! - is a \`LocalSet\` of a value that is pure and reads no memory,
//! - is the only write of its local in the loop, with every read of that local
//!   in a block the defining block dominates, so no iteration can see another
//!   iteration's value, and
//! - sits in a block that dominates every way out of the loop, so it ran on
//!   every path the loop could take: no trap is added and no division by zero
//!   appears on a path that never divided.
//!
//! The last condition is why a loop that can run zero times keeps its work: the
//! path that leaves before any body block ran ends in an exit no body block
//! dominates. Loops with no exit at all are left alone, as are loops whose entry
//! block has more than one predecessor, or a predecessor that goes anywhere but
//! the entry: there is nowhere to put the work.

use crate::collections::{vec, Vec};
use crate::computed_goto::visit_expr;
use crate::expr::Expr;
use crate::module::Function;
use crate::op::Op;

use super::cfg::{self, Block};
use super::local;

fn words(n: usize) -> usize {
    n.div_ceil(64)
}

fn has(set: &[u64], i: usize) -> bool {
    set[i / 64] >> (i % 64) & 1 == 1
}

fn add(set: &mut [u64], i: usize) {
    set[i / 64] |= 1 << (i % 64);
}

fn predecessors(successors: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut pred: Vec<Vec<usize>> = vec![Vec::new(); successors.len()];
    for (i, out) in successors.iter().enumerate() {
        for s in out.iter() {
            if !pred[*s].contains(&i) {
                pred[*s].push(i);
            }
        }
    }
    pred
}

/// Dominators of every block, as a bit set per block.
fn dominators(pred: &[Vec<usize>], n: usize) -> Vec<Vec<u64>> {
    let w = words(n);
    let mut all = vec![0u64; w];
    for i in 0..n {
        add(&mut all, i);
    }
    let mut dom = vec![all; n];
    let mut entry = vec![0u64; w];
    add(&mut entry, 0);
    dom[0] = entry;
    loop {
        let mut changed = false;
        for i in 1..n {
            let mut next = vec![0u64; w];
            if pred[i].is_empty() {
                add(&mut next, i);
            } else {
                for k in 0..w {
                    next[k] = u64::MAX;
                }
                for p in pred[i].iter() {
                    for k in 0..w {
                        next[k] &= dom[*p][k];
                    }
                }
                add(&mut next, i);
            }
            if next != dom[i] {
                dom[i] = next;
                changed = true;
            }
        }
        if !changed {
            return dom;
        }
    }
}

/// Every expression a statement carries, at its top level.
fn for_each_expr(o: &Op, f: &mut dyn FnMut(&Expr)) {
    match o {
        Op::JmpIf { cond, .. } => f(cond),
        Op::BrTable { index, .. } => f(index),
        Op::GotoIndirect { target } => f(target),
        Op::Store { ptr, val, .. } => {
            f(ptr);
            f(val);
        }
        Op::SimdStoreLane { ptr, vec: v, .. } => {
            f(ptr);
            f(v);
        }
        Op::Return { vals } => vals.iter().for_each(|v| f(v)),
        Op::Switch { scrutinee, .. } | Op::TypeSwitch { scrutinee, .. } => f(scrutinee),
        Op::Call { args, .. } | Op::Throw { args, .. } => args.iter().for_each(|a| f(a)),
        Op::CallIndirect { callee, args, .. } => {
            f(callee);
            args.iter().for_each(|a| f(a));
        }
        Op::CallC { args, sret_dst, .. } => {
            args.iter().for_each(|a| f(a));
            if let Some(d) = sret_dst {
                f(d);
            }
        }
        Op::CallCIndirect {
            callee,
            args,
            sret_dst,
            ..
        } => {
            f(callee);
            args.iter().for_each(|a| f(a));
            if let Some(d) = sret_dst {
                f(d);
            }
        }
        Op::Setjmp { buf, .. } => f(buf),
        Op::Longjmp { buf, val } => {
            f(buf);
            f(val);
        }
        Op::Await { channel, .. } => f(channel),
        Op::Yield { val } => f(val),
        Op::LocalSet { val, .. } | Op::GlobalSet { val, .. } => f(val),
        Op::MemoryCopy { dest, src, len } | Op::MemoryInit { dest, src, len, .. } => {
            f(dest);
            f(src);
            f(len);
        }
        Op::MemoryFill { dest, val, len } => {
            f(dest);
            f(val);
            f(len);
        }
        Op::MemoryGrow { delta } => f(delta),
        Op::Atomic {
            ptr,
            val,
            replacement,
            ..
        } => {
            if let Some(x) = ptr {
                f(x);
            }
            if let Some(x) = val {
                f(x);
            }
            if let Some(x) = replacement {
                f(x);
            }
        }
        Op::Syscall { nr, args, .. } => {
            f(nr);
            args.iter().for_each(|a| f(a));
        }
        Op::Drop { val } => f(val),
        Op::Label { .. }
        | Op::Jmp { .. }
        | Op::Unreachable
        | Op::DataDrop { .. }
        | Op::MemorySize
        | Op::Const { .. }
        | Op::Nop => {}
        // A flat body carries none of these; is_flat rejects the function first.
        Op::Block { .. } | Op::Loop { .. } | Op::If { .. } | Op::TryTable { .. } => {}
    }
}

/// Every local a statement writes, including a \`local.tee\` inside a value.
fn writes_of(o: &Op, out: &mut Vec<u32>) {
    match o {
        Op::LocalSet { idx, .. } => out.push(*idx),
        Op::Setjmp { dest, .. } => out.push(*dest),
        Op::CallC { ret_local, .. } | Op::CallCIndirect { ret_local, .. } => {
            if let Some(i) = ret_local {
                out.push(*i);
            }
        }
        Op::Atomic { dest, .. } | Op::Syscall { dest, .. } => {
            if let Some(i) = dest {
                out.push(*i);
            }
        }
        _ => {}
    }
    for_each_expr(o, &mut |e| {
        visit_expr(e, &mut |x| {
            if let Expr::LocalTee { idx, .. } = x {
                out.push(*idx);
            }
        })
    });
}

fn reads_of(e: &Expr, out: &mut Vec<u32>) {
    visit_expr(e, &mut |x| {
        if let Expr::LocalGet(i) = x {
            out.push(*i);
        }
    });
}

/// Does \`block\` dominate every exit of the loop it is in?
fn must_run(dom: &[Vec<u64>], exits: &[usize], block: usize) -> bool {
    exits.iter().all(|e| has(&dom[*e], block))
}

/// Are all reads of \`local\` inside the loop under \`def\`?
fn uses_under(
    ops: &[Op],
    blocks: &[Block],
    members: &[usize],
    dom: &[Vec<u64>],
    local: u32,
    def: usize,
) -> bool {
    let mut ok = true;
    for m in members.iter() {
        for o in ops[blocks[*m].start..blocks[*m].end].iter() {
            for_each_expr(o, &mut |e| {
                visit_expr(e, &mut |x| {
                    if let Expr::LocalGet(i) = x {
                        if *i == local && !has(&dom[*m], def) {
                            ok = false;
                        }
                    }
                })
            });
        }
    }
    ok
}

pub(crate) fn body(f: &mut Function) -> bool {
    let ops = &mut f.body;
    if ops.is_empty() || !cfg::is_flat(ops) {
        return false;
    }
    let blocks: Vec<Block> = cfg::split(ops);
    let n = blocks.len();
    let successors = cfg::successors(ops, &blocks);
    let pred = predecessors(&successors);
    let dom = dominators(&pred, n);

    // Natural loops, one entry per header, each with every block that reaches a
    // latch without leaving through the header.
    let mut loops: Vec<(usize, Vec<usize>)> = Vec::new();
    for latch in 0..n {
        for header in successors[latch].iter().copied() {
            if !has(&dom[latch], header) {
                continue;
            }
            let mut inloop = vec![false; n];
            inloop[header] = true;
            let mut stack = vec![latch];
            while let Some(x) = stack.pop() {
                if core::mem::replace(&mut inloop[x], true) {
                    continue;
                }
                for p in pred[x].iter() {
                    stack.push(*p);
                }
            }
            let members: Vec<usize> = (0..n).filter(|i| inloop[*i]).collect();
            match loops.iter_mut().find(|(h, _)| *h == header) {
                Some((_, have)) => {
                    for m in members {
                        if !have.contains(&m) {
                            have.push(m);
                        }
                    }
                }
                None => loops.push((header, members)),
            }
        }
    }

    // Where each moved statement goes: the block index, and the statements.
    let mut hoists: Vec<(usize, Vec<Op>)> = Vec::new();
    let mut moved = vec![false; ops.len()];
    for (header, members) in loops.iter() {
        let mut inloop = vec![false; n];
        for m in members.iter() {
            inloop[*m] = true;
        }
        let exits: Vec<usize> = members
            .iter()
            .copied()
            .filter(|b| successors[*b].iter().any(|s| !inloop[*s]))
            .collect();
        if exits.is_empty() {
            continue;
        }
        // The one way in, and it must lead nowhere else.
        let entry: Vec<usize> = pred[*header]
            .iter()
            .copied()
            .filter(|p| !inloop[*p])
            .collect();
        let [preheader] = entry[..] else { continue };
        if successors[preheader].len() != 1 || successors[preheader][0] != *header {
            continue;
        }
        if blocks[*header].label.is_none() {
            continue;
        }

        let mut written: Vec<u32> = Vec::new();
        for m in members.iter() {
            for o in ops[blocks[*m].start..blocks[*m].end].iter() {
                writes_of(o, &mut written);
            }
        }

        // Statements that could move: pure, memory-free, and somewhere that runs
        // on every way out of the loop.
        let mut candidates: Vec<(u32, &Expr, usize)> = Vec::new();
        for m in members.iter() {
            if !must_run(&dom, &exits, *m) {
                continue;
            }
            for k in blocks[*m].start..blocks[*m].end {
                let Op::LocalSet { idx, val } = &ops[k] else {
                    continue;
                };
                if !local::is_pure(val) || !local::is_memory_free(val) {
                    continue;
                }
                if written.iter().filter(|w| **w == *idx).count() != 1 {
                    continue;
                }
                if !uses_under(ops, &blocks, members, &dom, *idx, *m) {
                    continue;
                }
                candidates.push((*idx, val, k));
            }
        }
        if candidates.is_empty() {
            continue;
        }

        // Invariant: a value whose reads the loop never writes, or that an
        // already chosen statement defines earlier in the same iteration.
        let mut chosen: Vec<usize> = Vec::new();
        let mut known: Vec<(u32, usize)> = Vec::new();
        loop {
            let mut grew = false;
            for (i, (local, val, block)) in candidates.iter().enumerate() {
                if chosen.contains(&i) {
                    continue;
                }
                let mut reads = Vec::new();
                reads_of(val, &mut reads);
                let settled = reads.iter().all(|r| {
                    !written.contains(r)
                        || known
                            .iter()
                            .any(|(l, def)| l == r && has(&dom[*block], *def))
                });
                if settled {
                    chosen.push(i);
                    known.push((*local, *block));
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        chosen.sort_by_key(|i| candidates[*i].2);
        if chosen.is_empty() {
            continue;
        }

        let mut target: Option<usize> = None;
        for i in chosen {
            let (_, val, k) = candidates[i];
            if moved[k] {
                continue;
            }
            moved[k] = true;
            let at = *target.get_or_insert(hoists.len());
            if at == hoists.len() {
                hoists.push((preheader, Vec::new()));
            }
            let idx = match &ops[k] {
                Op::LocalSet { idx, .. } => *idx,
                _ => unreachable!(),
            };
            hoists[at].1.push(Op::LocalSet {
                idx,
                val: val.clone(),
            });
        }
    }

    if hoists.is_empty() {
        return false;
    }

    // Rebuild: the moved statements run at the end of the preheader's own
    // straight-line code and before it enters the loop.
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    for (i, b) in blocks.iter().enumerate() {
        if let Some(label_op) = b.label_op {
            out.push(ops[label_op].clone());
        }
        let transfer = b.end > b.start && cfg::ends_transfer(&ops[b.end - 1]);
        let body_end = if transfer { b.end - 1 } else { b.end };
        for k in b.start..body_end {
            if !moved[k] {
                out.push(ops[k].clone());
            }
        }
        if let Some((_, list)) = hoists.iter().find(|(p, _)| *p == i) {
            out.extend(list.iter().cloned());
        }
        if transfer {
            out.push(ops[b.end - 1].clone());
        }
    }
    *ops = out;
    true
}
