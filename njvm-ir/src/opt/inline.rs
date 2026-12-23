//! Inlining of small leaf functions on NJVM-IR modules.
//!
//! A call is replaced by the callee's body when the callee is a leaf (it makes
//! no call of its own, so inlining can never recurse), returns at most one
//! value, and is short enough that the copy is smaller than the call it saves
//! the frontend's own work: at most [MAX_BODY] statements and [MAX_PARAMS]
//! parameters.
//!
//! The callee's locals move to the end of the caller's local list, its labels
//! get ids above every label in the caller, and each \`return\` becomes a store
//! into the result local followed by a jump to a fresh join label after the
//! copied body. The callee itself stays defined: it may be exported, or its
//! address may be taken somewhere this pass does not look.

use crate::collections::{vec, Vec};
use crate::computed_goto::{for_each_expr_mut, visit_expr_mut};
use crate::expr::Expr;
use crate::module::{Function, Module};
use crate::op::{LabelId, Op};
use crate::types::Type;

const MAX_BODY: usize = 12;
const MAX_PARAMS: usize = 4;

/// Can this function be copied into its callers?
fn inlinable(f: &Function, m: &Module) -> bool {
    if f.body.len() > MAX_BODY || f.params.len() > MAX_PARAMS || f.results.len() > 1 {
        return false;
    }
    // Functions with a per-call native stack frame (`__wcc_frame_<N>`) cannot
    // be spliced into a caller body: the convention requires the binding to be
    // the leading op of the function and each callee needs its own frame.
    if let Some(Op::LocalSet {
        val: Expr::ExternGlobalAddr(id),
        ..
    }) = f.body.first()
    {
        if let Some(g) = m.extern_globals.get(*id as usize) {
            if g.name.starts_with("__wcc_frame_") {
                return false;
            }
        }
    }
    let mut calls = false;
    for o in f.body.iter() {
        match o {
            Op::Call { .. }
            | Op::CallIndirect { .. }
            | Op::CallC { .. }
            | Op::CallCIndirect { .. }
            | Op::Setjmp { .. }
            | Op::Longjmp { .. } => calls = true,
            _ => for_each_expr_mut(&mut o.clone(), &mut |e| {
                visit_expr_mut(e, &mut |x| {
                    if matches!(x, Expr::Call { .. } | Expr::CallIndirect { .. }) {
                        calls = true;
                    }
                })
            }),
        }
    }
    !calls
}

fn highest_label(body: &[Op]) -> LabelId {
    let mut highest = 0;
    for o in body.iter() {
        if let Op::Label { id, .. } = o {
            highest = highest.max(*id);
        }
    }
    highest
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

/// Move a statement's locals up by \`base\`, so the callee's locals become the
/// caller's newest ones.
fn shift(o: &mut Op, base: u32) {
    match o {
        Op::LocalSet { idx, .. } => *idx += base,
        Op::Setjmp { dest, .. } => *dest += base,
        Op::CallC { ret_local, .. } | Op::CallCIndirect { ret_local, .. } => {
            if let Some(i) = ret_local {
                *i += base;
            }
        }
        Op::Atomic { dest, .. } | Op::Syscall { dest, .. } => {
            if let Some(i) = dest {
                *i += base;
            }
        }
        _ => {}
    }
    for_each_expr_mut(o, &mut |e| {
        visit_expr_mut(e, &mut |x| match x {
            Expr::LocalGet(i) => *i += base,
            Expr::LocalTee { idx, .. } => *idx += base,
            _ => {}
        })
    });
}

/// Copy one callee body into \`out\`.
fn expand(
    callee: &Function,
    args: &[Expr],
    dest: Option<u32>,
    locals: &mut Vec<Type>,
    next_label: &mut LabelId,
    out: &mut Vec<Op>,
) {
    let base = locals.len() as u32;
    locals.extend(callee.params.iter().copied());
    locals.extend(callee.locals.iter().copied());
    // Parameters first: the argument expressions are the caller's, and they
    // cannot see the locals that are about to hold them.
    for (i, a) in args.iter().enumerate() {
        out.push(Op::LocalSet {
            idx: base + i as u32,
            val: a.clone(),
        });
    }
    let label_base = *next_label;
    let join = label_base + highest_label(&callee.body) + 1;
    *next_label = join + 1;
    let map = |l: LabelId| l + label_base;
    for o in callee.body.iter() {
        let mut o = o.clone();
        if let Op::Return { vals } = &o {
            if let (Some(dst), Some(v)) = (dest, vals.first()) {
                let mut v = v.clone();
                visit_expr_mut(&mut v, &mut |x| match x {
                    Expr::LocalGet(i) => *i += base,
                    Expr::LocalTee { idx, .. } => *idx += base,
                    _ => {}
                });
                out.push(Op::LocalSet { idx: dst, val: v });
            }
            out.push(Op::Jmp { target: join });
            continue;
        }
        shift(&mut o, base);
        retarget(&mut o, &map);
        out.push(o);
    }
    out.push(Op::Label {
        id: join,
        params: vec![],
    });
}

/// Inline every call to a small leaf function, once. The copied bodies are
/// leaves, so this exposes no new call to inline.
pub(crate) fn module(m: &mut Module) -> bool {
    let snapshot: Vec<Option<Function>> = m
        .functions
        .iter()
        .map(|f| if inlinable(f, m) { Some(f.clone()) } else { None })
        .collect();
    if snapshot.iter().all(|f| f.is_none()) {
        return false;
    }
    let mut changed = false;
    for caller in 0..m.functions.len() {
        let mut inlined = false;
        let mut locals: Vec<Type> = m.functions[caller]
            .params
            .iter()
            .chain(m.functions[caller].locals.iter())
            .copied()
            .collect();
        let mut next_label = highest_label(&m.functions[caller].body) + 1;
        let mut out: Vec<Op> = Vec::with_capacity(m.functions[caller].body.len());
        for op in core::mem::take(&mut m.functions[caller].body) {
            let expanded = match &op {
                Op::LocalSet {
                    idx,
                    val: Expr::Call { func_idx, args },
                } => match snapshot.get(*func_idx as usize).and_then(|f| f.as_ref()) {
                    Some(callee) if callee.params.len() == args.len() => {
                        expand(callee, args, Some(*idx), &mut locals, &mut next_label, &mut out);
                        true
                    }
                    _ => false,
                },
                Op::Call { func_idx, args } => {
                    match snapshot.get(*func_idx as usize).and_then(|f| f.as_ref()) {
                        Some(callee) if callee.params.len() == args.len() => {
                            expand(callee, args, None, &mut locals, &mut next_label, &mut out);
                            true
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if expanded {
                inlined = true;
            } else {
                out.push(op);
            }
        }
        let params = m.functions[caller].params.len();
        if inlined {
            changed = true;
            m.functions[caller].locals = locals.split_off(params);
        }
        m.functions[caller].body = out;
    }
    changed
}
