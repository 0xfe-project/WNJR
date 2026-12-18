//! Control-flow cleanup on flat NJVM-IR bodies.
//!
//! A body that is a sequence of label-started blocks joined by explicit jumps
//! has three cheap redundancies: jumps that only reach another jump, blocks no
//! path reaches, and jumps to the block that follows anyway. Removing them
//! shortens the emitted code and exposes more straight-line code to the local
//! passes. Structured bodies are left alone: a frontend that emits them keeps
//! its own control flow, and this pass never rewrites nested bodies.

use crate::collections::{vec, Vec};
use crate::op::{LabelId, Op};

/// One block of a flat body, as a range of the original statement list.
pub(crate) struct Block {
    pub(crate) label: Option<LabelId>,
    /// Index of the label statement that opens the block.
    pub(crate) label_op: Option<usize>,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) fn is_flat(ops: &[Op]) -> bool {
    ops.iter().all(|o| {
        !matches!(
            o,
            Op::Block { .. }
                | Op::Loop { .. }
                | Op::If { .. }
                | Op::Switch { .. }
                | Op::TypeSwitch { .. }
                | Op::TryTable { .. }
                | Op::Await { .. }
        )
    })
}

pub(crate) fn split(ops: &[Op]) -> Vec<Block> {
    let mut out = Vec::new();
    let mut label: Option<LabelId> = None;
    let mut label_op: Option<usize> = None;
    let mut start = 0usize;
    for (i, o) in ops.iter().enumerate() {
        if let Op::Label { id, .. } = o {
            if i > start || label.is_some() || start > 0 {
                out.push(Block {
                    label,
                    label_op,
                    start,
                    end: i,
                });
            }
            label = Some(*id);
            label_op = Some(i);
            start = i + 1;
        }
    }
    out.push(Block {
        label,
        label_op,
        start,
        end: ops.len(),
    });
    out
}

pub(crate) fn push_targets(o: &Op, out: &mut Vec<LabelId>) {
    match o {
        Op::Jmp { target } => out.push(*target),
        Op::JmpIf { target, .. } => out.push(*target),
        Op::BrTable {
            targets, default, ..
        } => {
            out.extend(targets.iter().copied());
            out.push(*default);
        }
        _ => {}
    }
}

fn retarget(o: &mut Op, map: &dyn Fn(LabelId) -> LabelId) {
    match o {
        Op::Jmp { target } => *target = map(*target),
        Op::JmpIf { target, .. } => *target = map(*target),
        Op::BrTable {
            targets, default, ..
        } => {
            for t in targets.iter_mut() {
                *t = map(*t);
            }
            *default = map(*default);
        }
        _ => {}
    }
}

pub(crate) fn ends_transfer(o: &Op) -> bool {
    matches!(
        o,
        Op::Jmp { .. }
            | Op::Return { .. }
            | Op::Unreachable
            | Op::BrTable { .. }
            | Op::GotoIndirect { .. }
    )
}

/// The blocks each block can go to, by index of `split`'s output.
pub(crate) fn successors(ops: &[Op], blocks: &[Block]) -> Vec<Vec<usize>> {
    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); blocks.len()];
    for (i, b) in blocks.iter().enumerate() {
        let mut out = Vec::new();
        for o in ops[b.start..b.end].iter() {
            push_targets(o, &mut out);
        }
        let falls_through = !matches!(ops.get(b.end.saturating_sub(1)), Some(o) if b.end > b.start && ends_transfer(o));
        if falls_through && i + 1 < blocks.len() {
            successors[i].push(i + 1);
        }
        for t in out.iter() {
            if let Some(pos) = blocks.iter().position(|other| other.label == Some(*t)) {
                successors[i].push(pos);
            }
        }
    }
    successors
}

/// Thread jumps through jump-only blocks, drop unreachable blocks, and remove a
/// jump or branch to the block that follows it anyway.
pub(crate) fn simplify(ops: &mut Vec<Op>) -> bool {
    if !is_flat(ops) || ops.is_empty() {
        return false;
    }
    let mut changed = false;

    // A block that is only a jump redirects to where that jump goes.
    let snapshot = split(ops);
    let mut tramp: Vec<(LabelId, LabelId)> = Vec::new();
    for b in snapshot.iter() {
        let Some(label) = b.label else { continue };
        if b.end - b.start == 1 {
            if let Op::Jmp { target } = &ops[b.start] {
                if *target != label {
                    tramp.push((label, *target));
                }
            }
        }
    }
    if !tramp.is_empty() {
        let step = |l: LabelId| tramp.iter().find(|(from, _)| *from == l).map(|(_, to)| *to);
        let resolve = |start: LabelId| {
            let mut cur = start;
            for _ in 0..64 {
                match step(cur) {
                    Some(next) if next != cur => cur = next,
                    _ => return cur,
                }
            }
            cur
        };
        for o in ops.iter_mut() {
            let mut probe = Vec::new();
            push_targets(o, &mut probe);
            if probe.iter().any(|t| step(*t).is_some()) {
                retarget(o, &resolve);
                changed = true;
            }
        }
    }

    // Which blocks can be entered at all.
    let snapshot = split(ops);
    let successors = successors(ops, &snapshot);
    let mut reachable = vec![false; snapshot.len()];
    let mut stack = Vec::new();
    stack.push(0usize);
    while let Some(i) = stack.pop() {
        if core::mem::replace(&mut reachable[i], true) {
            continue;
        }
        for s in successors[i].iter() {
            stack.push(*s);
        }
    }
    let unreachable = reachable.iter().any(|r| !r);

    // Rebuild in the original order, keeping only reachable blocks and dropping
    // transfers that the next block would take anyway.
    let mut out: Vec<Op> = Vec::with_capacity(ops.len());
    let kept: Vec<usize> = (0..snapshot.len()).filter(|i| reachable[*i]).collect();
    if unreachable {
        changed = true;
    }
    for (pos, i) in kept.iter().enumerate() {
        let b = &snapshot[*i];
        if let Some(label_op) = b.label_op {
            out.push(ops[label_op].clone());
        }
        let next_label = kept.get(pos + 1).and_then(|next| snapshot[*next].label);
        for (k, o) in ops[b.start..b.end].iter().enumerate() {
            // Only the block's last statement falls through, so only there is a
            // transfer to the block that follows it redundant. A branch in the
            // middle of a block skips the statements after it and must stay.
            let last = b.start + k + 1 == b.end;
            match o {
                Op::Jmp { target } if last && Some(*target) == next_label => changed = true,
                Op::JmpIf { cond, target } if last && Some(*target) == next_label => {
                    changed = true;
                    if !(super::local::is_pure(cond) && super::local::is_memory_free(cond)) {
                        out.push(Op::Drop { val: cond.clone() });
                    }
                }
                other => out.push(other.clone()),
            }
        }
    }
    if out.len() != ops.len() || changed {
        *ops = out;
    }
    changed
}
