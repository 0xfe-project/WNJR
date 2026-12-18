//! Target-independent optimization of NJVM-IR modules.
//!
//! The passes run after computed-goto lowering and before a backend lowers the
//! module, so the native JIT and the native AOT object share one optimizer.
//! Level O0 leaves the module exactly as the frontend emitted it.
//!
//! Passes, in the order the pipeline runs them:
//!
//! - control-flow cleanup: jump threading, unreachable blocks, fall-through jumps
//! - constant folding over expression trees
//! - block-local value numbering over locals: constants, copies, reuse
//! - dead store and dead value removal
//!
//! Every pass is semantics preserving for a verified module, and the module is
//! verified again by the backend after optimization.

pub mod cfg;
pub mod fold;
pub mod local;
pub mod loops;

use crate::module::{Function, Module};

/// Optimization level, matching the shared code generator policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    O0,
    O1,
    O2,
    O3,
}

impl Level {
    pub fn from_u8(n: u8) -> Option<Self> {
        match n {
            0 => Some(Level::O0),
            1 => Some(Level::O1),
            2 => Some(Level::O2),
            3 => Some(Level::O3),
            _ => None,
        }
    }

    /// Reuse equal expressions already computed into a local.
    fn cse(self) -> bool {
        self >= Level::O2
    }

    /// Move loop-invariant computations in front of the loop.
    fn licm(self) -> bool {
        self >= Level::O2
    }
}

/// Optimize every function of a module in place.
pub fn optimize_module(m: &mut Module, level: Level) -> bool {
    if level == Level::O0 {
        return false;
    }
    let mut changed = false;
    for f in m.functions.iter_mut() {
        changed |= optimize_function(f, level);
    }
    changed
}

/// Optimize one function in place. Returns true when it changed something.
pub fn optimize_function(f: &mut Function, level: Level) -> bool {
    if level == Level::O0 {
        return false;
    }
    let mut changed = false;
    // Three rounds are enough for the transformations here to reach a fixed
    // point in practice: each round only exposes work for the next one by
    // removing a branch, a copy, or a store.
    for _ in 0..3 {
        let mut round = cfg::simplify(&mut f.body);
        round |= fold::body(&mut f.body);
        round |= local::simplify(f, level.cse());
        if level.licm() {
            round |= loops::body(f);
        }
        if !round {
            break;
        }
        changed = true;
    }
    cfg::simplify(&mut f.body);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;

    use crate::collections::{vec, Vec};
    use crate::expr::Expr;
    use crate::op::Op;
    use crate::types::{BinaryOp, ConstVal, Type};

    fn i32c(v: i32) -> Expr {
        Expr::Const {
            ty: Type::I32,
            val: ConstVal::I32(v),
        }
    }

    fn read(i: u32) -> Expr {
        Expr::LocalGet(i)
    }

    fn set(i: u32, val: Expr) -> Op {
        Op::LocalSet { idx: i, val }
    }

    fn label(id: u32) -> Op {
        Op::Label { id, params: vec![] }
    }

    fn run(body: Vec<Op>, locals: usize) -> Vec<Op> {
        run_at(body, locals, Level::O1)
    }

    fn run_at(body: Vec<Op>, locals: usize, level: Level) -> Vec<Op> {
        let mut f = Function::new(vec![], vec![], vec![Type::I32; locals]);
        f.body = body;
        optimize_function(&mut f, level);
        f.body
    }

    /// `int r = (n < 5) ? 11 : 22;` branches in the middle of a block: the
    /// statements after the branch belong to the taken path only. The branch
    /// must survive even though its target is the block that follows it.
    #[test]
    fn keeps_a_branch_that_is_not_the_last_statement_of_its_block() {
        let body = vec![
            set(3, i32c(9)),
            Op::JmpIf {
                cond: Expr::Binary {
                    op: BinaryOp::Lt,
                    lhs: Box::new(read(3)),
                    rhs: Box::new(i32c(5)),
                    ty: Type::I32,
                },
                target: 1,
            },
            set(3, i32c(11)),
            Op::Jmp { target: 2 },
            label(1),
            set(3, i32c(22)),
            label(2),
            Op::Return {
                vals: vec![read(3)],
            },
        ];
        let out = run(body, 4);
        assert!(
            out.iter().any(|o| matches!(o, Op::JmpIf { .. })),
            "the conditional branch was removed: {out:#?}"
        );
        // Both constants still reach the return, so neither arm was dropped.
        assert!(out.contains(&set(3, i32c(11))), "{out:#?}");
        assert!(out.contains(&set(3, i32c(22))), "{out:#?}");
    }

    /// A branch to the block that follows it *is* redundant, and the value it
    /// reads stays evaluated for its side effects.
    #[test]
    fn drops_a_branch_that_is_the_last_statement_of_its_block() {
        let body = vec![
            set(0, i32c(1)),
            Op::JmpIf {
                cond: read(0),
                target: 1,
            },
            label(1),
            Op::Return {
                vals: vec![read(0)],
            },
        ];
        let out = run(body, 2);
        assert!(
            !out.iter().any(|o| matches!(o, Op::JmpIf { .. })),
            "the redundant branch survived: {out:#?}"
        );
    }

    /// A select on a constant condition becomes the arm it takes, and never the
    /// other one.
    #[test]
    fn folds_select_on_a_constant_condition() {
        for (cond, want) in [(0, 22), (1, 11)] {
            let body = vec![
                set(
                    0,
                    Expr::Select {
                        cond: Box::new(i32c(cond)),
                        then_val: Box::new(i32c(11)),
                        else_val: Box::new(i32c(22)),
                    },
                ),
                Op::Return {
                    vals: vec![read(0)],
                },
            ];
            let out = run(body, 1);
            assert!(
                out.contains(&set(0, i32c(want))),
                "cond {cond} did not fold to {want}: {out:#?}"
            );
        }
    }

    /// A copy of a constant local is replaced by the constant, and the local it
    /// read keeps its own value.
    #[test]
    fn propagates_a_constant_into_later_reads() {
        let body = vec![
            set(0, i32c(7)),
            set(1, read(0)),
            Op::Return {
                vals: vec![read(1)],
            },
        ];

        let out = run(body, 2);
        assert!(out.contains(&set(1, i32c(7))), "{out:#?}");
    }

    fn bin(op: BinaryOp, lhs: Expr, rhs: Expr) -> Expr {
        Expr::Binary {
            op,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
            ty: Type::I32,
        }
    }

    fn invariant_loop(inv: Op) -> Vec<Op> {
        vec![
            set(0, i32c(0)),
            Op::Jmp { target: 1 },
            label(1),
            Op::JmpIf {
                cond: bin(BinaryOp::Ge, read(0), read(1)),
                target: 2,
            },
            inv,
            set(0, bin(BinaryOp::Add, read(0), i32c(1))),
            Op::Jmp { target: 1 },
            label(2),
            Op::Return {
                vals: vec![read(2)],
            },
        ]
    }

    fn at(out: &[Op], inside: fn(&Op) -> bool) -> usize {
        out.iter().position(inside).unwrap()
    }

    fn is_inv(o: &Op) -> bool {
        matches!(o, Op::LocalSet { idx: 2, .. })
    }

    fn is_header(o: &Op) -> bool {
        matches!(o, Op::Label { id: 1, .. })
    }

    /// \`n * 4\` does not change inside the loop, so it is computed once in front
    /// of it. \`i + 1\` does change and stays where it is.
    #[test]
    fn moves_an_invariant_computation_out_of_a_loop() {
        let body = invariant_loop(set(2, bin(BinaryOp::Mul, read(1), i32c(4))));
        let out = run_at(body, 3, Level::O2);
        assert!(
            at(&out, is_inv) < at(&out, is_header),
            "still inside the loop: {out:#?}"
        );
        assert_eq!(out.iter().filter(|o| is_inv(o)).count(), 1);
        let step = set(0, bin(BinaryOp::Add, read(0), i32c(1)));
        assert!(out.contains(&step), "the loop lost its step: {out:#?}");
    }

    /// A loop that can run zero times keeps its work: the path that leaves
    /// before the body ran never computed it, so moving it would add work and
    /// traps to that path.
    #[test]
    fn keeps_the_work_of_a_loop_that_may_run_no_iterations() {
        let body = vec![
            set(0, i32c(0)),
            Op::Jmp { target: 1 },
            label(1),
            Op::JmpIf {
                cond: bin(BinaryOp::Ge, read(0), read(1)),
                target: 3,
            },
            Op::Jmp { target: 4 },
            label(4),
            set(2, bin(BinaryOp::Mul, read(1), i32c(4))),
            set(0, bin(BinaryOp::Add, read(0), i32c(1))),
            Op::Jmp { target: 1 },
            label(3),
            Op::Return {
                vals: vec![read(2)],
            },
        ];
        let out = run_at(body, 3, Level::O2);
        assert!(
            at(&out, is_inv) > at(&out, is_header),
            "hoisted out of a zero-trip loop: {out:#?}"
        );
    }

    /// \`i + 1\` reads what the loop writes, so it is not invariant.
    #[test]
    fn keeps_a_computation_that_carries_across_iterations() {
        let body = invariant_loop(set(2, bin(BinaryOp::Add, read(0), i32c(1))));
        let out = run_at(body, 3, Level::O2);
        assert!(
            at(&out, is_inv) > at(&out, is_header),
            "a loop-carried value moved: {out:#?}"
        );
    }

    /// Nothing moves below O2.
    #[test]
    fn leaves_loops_alone_below_o2() {
        let body = invariant_loop(set(2, bin(BinaryOp::Mul, read(1), i32c(4))));
        let out = run_at(body, 3, Level::O1);
        assert!(
            at(&out, is_inv) > at(&out, is_header),
            "O1 moved it: {out:#?}"
        );
    }
}
