//! Block-local value numbering over NJVM-IR locals.
//!
//! Three things are tracked for each local inside one straight-line run:
//!
//! - a constant it was assigned, which later reads absorb;
//! - another local holding the same value, which later reads are redirected to;
//! - an expression already computed into it, so an identical expression is
//!   replaced by a read instead of being computed again.
//!
//! Knowledge is dropped at a control-flow join, and memory-derived knowledge is
//! dropped at an operation that can observe memory. Locals are not addressable
//! in NJVM-IR, so a store can never alias one.

use crate::collections::{vec, Vec};
use crate::expr::Expr;
use crate::module::Function;
use crate::op::Op;
use crate::types::{ConstVal, Type};

use super::fold;

/// What is known about one local at one point.
#[derive(Clone, PartialEq)]
enum Val {
    /// The local holds this constant.
    Const(ConstVal),
    /// The local holds the same value as this local.
    Alias(u32),
    /// The local holds the value of this expression, computed into this local.
    Expr(Expr, u32),
}

/// Value knowledge for one straight-line run.
pub(crate) struct Env {
    vals: Vec<Option<Val>>,
}

impl Env {
    pub(crate) fn new(locals: usize) -> Self {
        Env {
            vals: vec![None; locals],
        }
    }

    fn clear(&mut self) {
        for v in self.vals.iter_mut() {
            *v = None;
        }
    }

    fn clear_memory_derived(&mut self) {
        for v in self.vals.iter_mut() {
            if matches!(v, Some(Val::Expr(..))) {
                *v = None;
            }
        }
    }

    fn get(&self, local: u32) -> Option<&Val> {
        self.vals.get(local as usize).and_then(|v| v.as_ref())
    }

    /// Record what the local holds now, dropping anything about its old value.
    fn set(&mut self, local: u32, val: Option<Val>) {
        let Some(slot) = self.vals.get_mut(local as usize) else {
            return;
        };
        *slot = val;
        // Aliases form chains: sweep until nothing describes this local.
        for _ in 0..8 {
            let mut dirty = false;
            for (i, v) in self.vals.iter_mut().enumerate() {
                if i as u32 == local {
                    continue;
                }
                let stale = match v {
                    Some(Val::Alias(target)) => *target == local,
                    Some(Val::Expr(_, root)) => *root == local,
                    _ => false,
                };
                if stale {
                    *v = None;
                    dirty = true;
                }
            }
            if !dirty {
                break;
            }
        }
    }

    /// The constant this local holds, if any.
    fn constant(&self, local: u32) -> Option<ConstVal> {
        match self.get(local) {
            Some(Val::Const(c)) => Some(*c),
            Some(Val::Alias(target)) => self.constant(*target),
            _ => None,
        }
    }
}

fn local_ty(types: &[Type], i: u32) -> Option<Type> {
    types.get(i as usize).copied()
}

pub(crate) fn is_pure(e: &Expr) -> bool {
    match e {
        Expr::Const { .. }
        | Expr::LocalGet(_)
        | Expr::GlobalGet(_)
        | Expr::MemorySize
        | Expr::LabelAddr(_)
        | Expr::ExternGlobalAddr(_) => true,
        Expr::Binary { lhs, rhs, .. } => is_pure(lhs) && is_pure(rhs),
        Expr::Unary { val, .. } => is_pure(val),
        Expr::Convert { val, .. } => is_pure(val),
        Expr::Select {
            cond,
            then_val,
            else_val,
        } => is_pure(cond) && is_pure(then_val) && is_pure(else_val),
        Expr::SimdUnary { val, .. } => is_pure(val),
        Expr::SimdBinary { lhs, rhs, .. } => is_pure(lhs) && is_pure(rhs),
        Expr::SimdTernary { a, b, c, .. } => is_pure(a) && is_pure(b) && is_pure(c),
        Expr::SimdShift { vec, shift, .. } => is_pure(vec) && is_pure(shift),
        Expr::SimdSplat { val, .. } => is_pure(val),
        Expr::SimdExtractLane { vec, .. } => is_pure(vec),
        Expr::SimdReplaceLane { vec, val, .. } => is_pure(vec) && is_pure(val),
        Expr::SimdShuffle { lhs, rhs, .. } => is_pure(lhs) && is_pure(rhs),
        _ => false,
    }
}

/// Reads memory but changes nothing: safe to duplicate, and its value must be
/// forgotten when something may have written memory.
pub(crate) fn is_memory_free(e: &Expr) -> bool {
    match e {
        Expr::Load { .. } | Expr::SimdLoadExt { .. } | Expr::SimdLoadLane { .. } => false,
        Expr::Binary { lhs, rhs, .. } => is_memory_free(lhs) && is_memory_free(rhs),
        Expr::Unary { val, .. } => is_memory_free(val),
        Expr::Convert { val, .. } => is_memory_free(val),
        Expr::Select {
            cond,
            then_val,
            else_val,
        } => is_memory_free(cond) && is_memory_free(then_val) && is_memory_free(else_val),
        Expr::SimdUnary { val, .. } => is_memory_free(val),
        Expr::SimdBinary { lhs, rhs, .. } => is_memory_free(lhs) && is_memory_free(rhs),
        Expr::SimdTernary { a, b, c, .. } => {
            is_memory_free(a) && is_memory_free(b) && is_memory_free(c)
        }
        Expr::SimdShift { vec, shift, .. } => is_memory_free(vec) && is_memory_free(shift),
        Expr::SimdSplat { val, .. } => is_memory_free(val),
        Expr::SimdExtractLane { vec, .. } => is_memory_free(vec),
        Expr::SimdReplaceLane { vec, val, .. } => is_memory_free(vec) && is_memory_free(val),
        Expr::SimdShuffle { lhs, rhs, .. } => is_memory_free(lhs) && is_memory_free(rhs),
        _ => is_pure(e),
    }
}

/// Can this statement change memory, ending knowledge taken from it?
pub(crate) fn clobbers_memory(o: &Op) -> bool {
    matches!(
        o,
        Op::Store { .. }
            | Op::SimdStoreLane { .. }
            | Op::Call { .. }
            | Op::CallIndirect { .. }
            | Op::CallC { .. }
            | Op::CallCIndirect { .. }
            | Op::MemoryCopy { .. }
            | Op::MemoryFill { .. }
            | Op::MemoryInit { .. }
            | Op::MemoryGrow { .. }
            | Op::Atomic { .. }
            | Op::Setjmp { .. }
            | Op::Longjmp { .. }
            | Op::Await { .. }
            | Op::Throw { .. }
            | Op::Syscall { .. }
    )
}

/// Does control flow here make earlier local knowledge unusable?
fn ends_run(o: &Op) -> bool {
    matches!(
        o,
        Op::Label { .. }
            | Op::Jmp { .. }
            | Op::JmpIf { .. }
            | Op::BrTable { .. }
            | Op::GotoIndirect { .. }
            | Op::Return { .. }
            | Op::Unreachable
            | Op::Throw { .. }
            | Op::Setjmp { .. }
            | Op::Longjmp { .. }
            | Op::Await { .. }
            | Op::Block { .. }
            | Op::Loop { .. }
            | Op::If { .. }
            | Op::Switch { .. }
            | Op::TypeSwitch { .. }
            | Op::TryTable { .. }
    )
}

/// Rewrite the locals inside one expression from what the environment knows.
pub(crate) fn rewrite(e: &mut Expr, env: &Env, types: &[Type]) -> bool {
    let mut changed = false;
    match e {
        Expr::LocalGet(i) => {
            let i = *i;
            match env.get(i) {
                Some(Val::Const(c)) => {
                    if let Some(ty) = local_ty(types, i) {
                        let c = *c;
                        *e = Expr::Const { ty, val: c };
                        return true;
                    }
                }
                Some(Val::Alias(target)) => {
                    let target = *target;
                    if target != i {
                        *e = Expr::LocalGet(target);
                        return true;
                    }
                }
                Some(Val::Expr(_, root)) => {
                    let root = *root;
                    if root != i {
                        *e = Expr::LocalGet(root);
                        return true;
                    }
                }
                None => {}
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            changed |= rewrite(lhs, env, types);
            changed |= rewrite(rhs, env, types);
        }
        Expr::Unary { val, .. } => changed |= rewrite(val, env, types),
        Expr::Convert { val, .. } => changed |= rewrite(val, env, types),
        Expr::Select {
            cond,
            then_val,
            else_val,
        } => {
            changed |= rewrite(cond, env, types);
            changed |= rewrite(then_val, env, types);
            changed |= rewrite(else_val, env, types);
        }
        Expr::Load { ptr, .. } => changed |= rewrite(ptr, env, types),
        Expr::LocalTee { val, .. } => changed |= rewrite(val, env, types),
        Expr::MemoryGrow { delta } => changed |= rewrite(delta, env, types),
        Expr::Call { args, .. } | Expr::CallC { args, .. } => {
            for a in args.iter_mut() {
                changed |= rewrite(a, env, types);
            }
        }
        Expr::CallIndirect { callee, args, .. } => {
            changed |= rewrite(callee, env, types);
            for a in args.iter_mut() {
                changed |= rewrite(a, env, types);
            }
        }
        Expr::CallCIndirect { callee, args, .. } => {
            changed |= rewrite(callee, env, types);
            for a in args.iter_mut() {
                changed |= rewrite(a, env, types);
            }
        }
        Expr::SimdUnary { val, .. } => changed |= rewrite(val, env, types),
        Expr::SimdBinary { lhs, rhs, .. } => {
            changed |= rewrite(lhs, env, types);
            changed |= rewrite(rhs, env, types);
        }
        Expr::SimdTernary { a, b, c, .. } => {
            changed |= rewrite(a, env, types);
            changed |= rewrite(b, env, types);
            changed |= rewrite(c, env, types);
        }
        Expr::SimdShift { vec, shift, .. } => {
            changed |= rewrite(vec, env, types);
            changed |= rewrite(shift, env, types);
        }
        Expr::SimdSplat { val, .. } => changed |= rewrite(val, env, types),
        Expr::SimdExtractLane { vec, .. } => changed |= rewrite(vec, env, types),
        Expr::SimdReplaceLane { vec, val, .. } => {
            changed |= rewrite(vec, env, types);
            changed |= rewrite(val, env, types);
        }
        Expr::SimdShuffle { lhs, rhs, .. } => {
            changed |= rewrite(lhs, env, types);
            changed |= rewrite(rhs, env, types);
        }
        Expr::SimdLoadExt { ptr, .. } => changed |= rewrite(ptr, env, types),
        Expr::SimdLoadLane { ptr, vec, .. } => {
            changed |= rewrite(ptr, env, types);
            changed |= rewrite(vec, env, types);
        }
        Expr::Const { .. }
        | Expr::GlobalGet(_)
        | Expr::MemorySize
        | Expr::LabelAddr(_)
        | Expr::ExternGlobalAddr(_) => {}
    }
    changed
}

/// Values already computed into a local, for reuse while they stay live.
struct Memo {
    entries: Vec<(Expr, u32, bool)>,
}

impl Memo {
    fn new() -> Self {
        Memo {
            entries: Vec::new(),
        }
    }

    fn find(&self, e: &Expr) -> Option<u32> {
        self.entries
            .iter()
            .find(|(x, _, _)| x == e)
            .map(|(_, root, _)| *root)
    }

    fn add(&mut self, e: &Expr, root: u32, memory_free: bool) {
        self.entries.push((e.clone(), root, memory_free));
    }

    fn forget_root(&mut self, root: u32) {
        self.entries.retain(|(_, r, _)| *r != root);
    }

    fn forget_memory(&mut self) {
        self.entries.retain(|(_, _, memory_free)| *memory_free);
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Rewrite one statement list. Returns true when anything changed.
fn run_body(ops: &mut Vec<Op>, types: &[Type], env: &mut Env, memo: &mut Memo, cse: bool) -> bool {
    let mut changed = false;
    for i in 0..ops.len() {
        if ends_run(&ops[i]) {
            env.clear();
            memo.clear();
        }
        match &mut ops[i] {
            Op::LocalSet { idx, val } => {
                let idx = *idx;
                changed |= rewrite(val, env, types);
                changed |= fold::expr(val);
                let memory_free = is_memory_free(val);
                if let Expr::Const { val: c, .. } = val {
                    let c = *c;
                    env.set(idx, Some(Val::Const(c)));
                } else if let Expr::LocalGet(j) = val {
                    let j = *j;
                    match env.constant(j) {
                        Some(c) => {
                            if let Some(ty) = local_ty(types, idx) {
                                *val = Expr::Const { ty, val: c };
                                changed = true;
                            }
                            env.set(idx, Some(Val::Const(c)));
                        }
                        None => env.set(idx, Some(Val::Alias(j))),
                    }
                } else if cse && is_pure(val) {
                    match memo.find(val) {
                        Some(root) => {
                            *val = Expr::LocalGet(root);
                            env.set(idx, Some(Val::Alias(root)));
                            changed = true;
                        }
                        None => {
                            let expr = val.clone();
                            memo.add(&expr, idx, memory_free);
                            env.set(idx, Some(Val::Expr(expr, idx)));
                        }
                    }
                } else {
                    env.set(idx, None);
                }
                memo.forget_root(idx);
            }
            other => {
                crate::computed_goto::for_each_expr_mut(other, &mut |e| {
                    changed |= rewrite(e, env, types);
                    changed |= fold::expr(e);
                });
                if clobbers_memory(other) {
                    env.clear_memory_derived();
                    memo.forget_memory();
                }
                match other {
                    Op::Block { body } | Op::Loop { body } => {
                        let mut inner = Env::new(env.vals.len());
                        let mut m = Memo::new();
                        changed |= run_body(body, types, &mut inner, &mut m, cse);
                    }
                    Op::If {
                        then_body,
                        else_body,
                        ..
                    } => {
                        let mut m = Memo::new();
                        changed |=
                            run_body(then_body, types, &mut Env::new(env.vals.len()), &mut m, cse);
                        let mut m = Memo::new();
                        changed |=
                            run_body(else_body, types, &mut Env::new(env.vals.len()), &mut m, cse);
                    }
                    Op::Switch { cases, default, .. } => {
                        for (_, body) in cases.iter_mut() {
                            let mut m = Memo::new();
                            changed |=
                                run_body(body, types, &mut Env::new(env.vals.len()), &mut m, cse);
                        }
                        let mut m = Memo::new();
                        changed |=
                            run_body(default, types, &mut Env::new(env.vals.len()), &mut m, cse);
                    }
                    Op::TypeSwitch { cases, .. } => {
                        for (_, body) in cases.iter_mut() {
                            let mut m = Memo::new();
                            changed |=
                                run_body(body, types, &mut Env::new(env.vals.len()), &mut m, cse);
                        }
                    }
                    Op::TryTable { body, catches } => {
                        let mut m = Memo::new();
                        changed |=
                            run_body(body, types, &mut Env::new(env.vals.len()), &mut m, cse);
                        for c in catches.iter_mut() {
                            let mut m = Memo::new();
                            changed |= run_body(
                                &mut c.body,
                                types,
                                &mut Env::new(env.vals.len()),
                                &mut m,
                                cse,
                            );
                        }
                    }
                    Op::Await { fallback, .. } => {
                        let mut m = Memo::new();
                        changed |=
                            run_body(fallback, types, &mut Env::new(env.vals.len()), &mut m, cse);
                    }
                    _ => {}
                }
            }
        }
    }
    changed
}

/// Count how often each local is read.
fn read_counts(ops: &[Op], counts: &mut Vec<u32>) {
    for o in ops {
        crate::computed_goto::for_each_expr_mut(&mut o.clone(), &mut |e| {
            count_reads(e, counts);
        });
        match o {
            Op::Block { body } | Op::Loop { body } | Op::TryTable { body, .. } => {
                read_counts(body, counts)
            }
            Op::If {
                then_body,
                else_body,
                ..
            } => {
                read_counts(then_body, counts);
                read_counts(else_body, counts);
            }
            Op::Switch { cases, default, .. } => {
                for (_, body) in cases.iter() {
                    read_counts(body, counts);
                }
                read_counts(default, counts);
            }
            Op::TypeSwitch { cases, .. } => {
                for (_, body) in cases.iter() {
                    read_counts(body, counts);
                }
            }
            Op::Await { fallback, .. } => read_counts(fallback, counts),
            _ => {}
        }
    }
}

fn count_reads(e: &Expr, counts: &mut Vec<u32>) {
    match e {
        Expr::LocalGet(i) => {
            if let Some(c) = counts.get_mut(*i as usize) {
                *c += 1;
            }
        }
        Expr::LocalTee { val, .. } => count_reads(val, counts),
        Expr::Binary { lhs, rhs, .. } => {
            count_reads(lhs, counts);
            count_reads(rhs, counts);
        }
        Expr::Unary { val, .. } | Expr::Convert { val, .. } => count_reads(val, counts),
        Expr::Select {
            cond,
            then_val,
            else_val,
        } => {
            count_reads(cond, counts);
            count_reads(then_val, counts);
            count_reads(else_val, counts);
        }
        Expr::Load { ptr, .. } => count_reads(ptr, counts),
        Expr::MemoryGrow { delta } => count_reads(delta, counts),
        Expr::Call { args, .. } | Expr::CallC { args, .. } => {
            for a in args.iter() {
                count_reads(a, counts);
            }
        }
        Expr::CallIndirect { callee, args, .. } | Expr::CallCIndirect { callee, args, .. } => {
            count_reads(callee, counts);
            for a in args.iter() {
                count_reads(a, counts);
            }
        }
        Expr::SimdUnary { val, .. } => count_reads(val, counts),
        Expr::SimdBinary { lhs, rhs, .. } | Expr::SimdShuffle { lhs, rhs, .. } => {
            count_reads(lhs, counts);
            count_reads(rhs, counts);
        }
        Expr::SimdTernary { a, b, c, .. } => {
            count_reads(a, counts);
            count_reads(b, counts);
            count_reads(c, counts);
        }
        Expr::SimdShift { vec, shift, .. } => {
            count_reads(vec, counts);
            count_reads(shift, counts);
        }
        Expr::SimdSplat { val, .. } => count_reads(val, counts),
        Expr::SimdExtractLane { vec, .. } => count_reads(vec, counts),
        Expr::SimdReplaceLane { vec, val, .. } => {
            count_reads(vec, counts);
            count_reads(val, counts);
        }
        Expr::SimdLoadExt { ptr, .. } => count_reads(ptr, counts),
        Expr::SimdLoadLane { ptr, vec, .. } => {
            count_reads(ptr, counts);
            count_reads(vec, counts);
        }
        _ => {}
    }
}

fn gather_reads(ops: &[Op], locals: usize) -> Vec<u32> {
    let mut counts = vec![0u32; locals];
    read_counts(ops, &mut counts);
    counts
}

/// Remove stores to locals nothing reads, and drops of pure values.
pub(crate) fn prune(ops: &mut Vec<Op>, locals: usize) -> bool {
    let mut changed = false;
    loop {
        let counts = gather_reads(ops, locals);
        let mut removed = false;
        let mut out: Vec<Op> = Vec::with_capacity(ops.len());
        for o in core::mem::take(ops) {
            let o = match o {
                Op::LocalSet { idx, val }
                    if counts.get(idx as usize).copied().unwrap_or(1) == 0 =>
                {
                    removed = true;
                    if is_pure(&val) && is_memory_free(&val) {
                        continue;
                    }
                    Op::Drop { val }
                }
                Op::Drop { val } if is_pure(&val) && is_memory_free(&val) => {
                    removed = true;
                    continue;
                }
                other => other,
            };
            out.push(o);
        }
        *ops = out;
        changed |= removed;
        if !removed {
            break;
        }
    }
    changed
}

/// Run the local passes over one function until nothing changes.
pub(crate) fn simplify(f: &mut Function, cse: bool) -> bool {
    let mut types = Vec::with_capacity(f.params.len() + f.locals.len());
    types.extend(f.params.iter().copied());
    types.extend(f.locals.iter().copied());
    let locals = types.len();
    let mut changed = false;
    for _ in 0..4 {
        let mut env = Env::new(locals);
        let mut memo = Memo::new();
        let mut round = run_body(&mut f.body, &types, &mut env, &mut memo, cse);
        round |= prune(&mut f.body, locals);
        changed |= round;
        if !round {
            break;
        }
    }
    changed
}
