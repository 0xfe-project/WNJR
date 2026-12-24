//! Shared SSA-IR optimization passes (Relax-inspired, frontend-neutral).
//!
//! These passes operate strictly on the frontend-neutral `SsaProgram` IR and
//! obey `OptimizationLevel::pass_schedule()`:
//!
//! - `copy_propagation`: eliminates redundant identity/copy primitives (e.g.
//!   `x + 0`, `x | 0`, `x ^ 0`, `x - 0`, `x * 1`, `x << 0`, `x >> 0`,
//!   single-entry redundant block params) by forwarding uses to the original
//!   SSA value (analogous to Relax `local_copy_prop` / `simplify`).
//! - `cfg_simplify_and_thread_jumps`: folds `Branch` with identical targets,
//!   threads jumps through empty pure `Goto` forwarding blocks (updating edge
//!   bindings across single-hop and chained forwarders, analogous to Relax
//!   `thread_jumps` + `merge_blocks` + `remove_unreachable_blocks`), and
//!   removes unreachable blocks while keeping `try_scopes` / `block_try_scope`
//!   consistent.
//! - `licm`: natural-loop detection via dominators, hoisting loop-invariant
//!   pure non-trapping primitives (that do not read/write memory or trap) into
//!   a unique unconditional preheader block (analogous to Relax `licm`).
//! - `dce`: removes dead pure, non-trapping primitive definitions whose result
//!   has zero uses across all blocks, edges, terminators, and call ops.
//! - `inline_small_ssa_functions`: module-level inlining of small leaf SSA
//!   functions (no calls, no `try_scopes`, bounded op/block count) into
//!   `CallDirect` call sites (analogous to Relax `inline_calls`).
//!
//! Safety invariants:
//! - Never eliminates, hoists, or reorders ops with `Effect::may_trap`,
//!   `reads_memory`, `writes_memory`, `atomic.is_some()`, or `may_call`.
//! - Never merges or eliminates blocks carrying Wasm adapter ops or EH handler
//!   blocks referenced by `try_scopes`.
//! - Preserves IEEE-754 floating-point NaN payloads and signed-zero semantics
//!   (no algebraic FP identity folding like `f + 0.0`).

use crate::collections::{vec, Vec};
use crate::middle::ssa_ir::core::{AliasClass, Effect};
use crate::middle::ssa_ir::ir::{
    DecodedOperand, SsaBinding, SsaBlock, SsaCallArgs, SsaCallOp, SsaCallOperandLoc, SsaEdge,
    SsaInst, SsaOp, SsaOperand, SsaProgram, SsaScalarResultLoc, SsaTerminator, SsaValue,
};
use crate::middle::ssa_ir::target::SsaTarget;
use crate::sir::primitive_op::{self, PrimitiveOpKind};

/// Rewrite all uses of aliased SSA values across the entire program.
pub(crate) fn apply_value_aliases(program: &mut SsaProgram, aliases: &[Option<SsaValue>]) {
    if !aliases.iter().any(Option::is_some) {
        return;
    }
    for block in &mut program.blocks {
        for inst in &mut block.ops {
            rewrite_operand(&mut inst.args[0], aliases);
            rewrite_operand(&mut inst.args[1], aliases);
        }
        for operand in &mut block.extra_args {
            rewrite_operand(operand, aliases);
        }
        rewrite_terminator(&mut block.terminator, aliases);
    }
    for call in &mut program.call_ops {
        rewrite_call(call, aliases);
    }
}

fn resolve_alias(mut value: SsaValue, aliases: &[Option<SsaValue>]) -> SsaValue {
    let mut steps = 0;
    while let Some(next) = aliases.get(value.0 as usize).and_then(|x| *x) {
        if next == value {
            break;
        }
        value = next;
        steps += 1;
        if steps >= aliases.len() {
            break;
        }
    }
    value
}

fn rewrite_operand(operand: &mut SsaOperand, aliases: &[Option<SsaValue>]) {
    let Some(value) = operand.as_value() else {
        return;
    };
    let resolved = resolve_alias(value, aliases);
    if resolved != value {
        *operand = SsaOperand::value(resolved);
    }
}

fn rewrite_value(value: &mut SsaValue, aliases: &[Option<SsaValue>]) {
    let resolved = resolve_alias(*value, aliases);
    if resolved != *value {
        *value = resolved;
    }
}

fn rewrite_edge(edge: &mut SsaEdge, aliases: &[Option<SsaValue>]) {
    for b in &mut edge.bindings {
        rewrite_value(&mut b.value, aliases);
    }
}

fn rewrite_call_args(args: &mut SsaCallArgs, aliases: &[Option<SsaValue>]) {
    for a in &mut args.live_suffix {
        rewrite_value(&mut a.value, aliases);
    }
}

fn rewrite_call_operand(loc: &mut SsaCallOperandLoc, aliases: &[Option<SsaValue>]) {
    if let SsaCallOperandLoc::Live { value, .. } = loc {
        rewrite_value(value, aliases);
    }
}

fn rewrite_call(call: &mut SsaCallOp, aliases: &[Option<SsaValue>]) {
    match call {
        SsaCallOp::CallDirect { args, .. } => rewrite_call_args(args, aliases),
        SsaCallOp::CallIndirect { index, args, .. } => {
            rewrite_call_operand(index, aliases);
            rewrite_call_args(args, aliases);
        }
        SsaCallOp::CallRef {
            callee_ref, args, ..
        } => {
            rewrite_call_operand(callee_ref, aliases);
            rewrite_call_args(args, aliases);
        }
        SsaCallOp::CallC { abi, args, .. } => {
            if let Some(sret) = &mut abi.sret_dst {
                rewrite_value(sret, aliases);
            }
            rewrite_call_args(args, aliases);
        }
        SsaCallOp::CallCIndirect {
            callee_ptr,
            abi,
            args,
            ..
        } => {
            rewrite_call_operand(callee_ptr, aliases);
            if let Some(sret) = &mut abi.sret_dst {
                rewrite_value(sret, aliases);
            }
            rewrite_call_args(args, aliases);
        }
    }
}

fn rewrite_terminator(term: &mut SsaTerminator, aliases: &[Option<SsaValue>]) {
    match term {
        SsaTerminator::Goto(edge) => rewrite_edge(edge, aliases),
        SsaTerminator::Branch {
            cond,
            then_edge,
            else_edge,
        } => {
            rewrite_value(cond, aliases);
            rewrite_edge(then_edge, aliases);
            rewrite_edge(else_edge, aliases);
        }
        SsaTerminator::BrTable { index, entries } => {
            rewrite_value(index, aliases);
            for edge in entries {
                rewrite_edge(edge, aliases);
            }
        }
        SsaTerminator::ReturnScalar { result, .. } => {
            if let SsaScalarResultLoc::Live { value, .. } = result {
                rewrite_value(value, aliases);
            }
        }
        SsaTerminator::TailCallDirect { args, .. } => rewrite_call_args(args, aliases),
        SsaTerminator::TailCallIndirect { index, args, .. } => {
            rewrite_call_operand(index, aliases);
            rewrite_call_args(args, aliases);
        }
        SsaTerminator::TailCallRef {
            callee_ref, args, ..
        } => {
            rewrite_call_operand(callee_ref, aliases);
            rewrite_call_args(args, aliases);
        }
        SsaTerminator::Return { .. }
        | SsaTerminator::TrapUnreachable
        | SsaTerminator::EhThrow { .. }
        | SsaTerminator::EhThrowRef { .. } => {}
    }
}

fn visit_edge_uses(edge: &SsaEdge, mark: &mut impl FnMut(SsaValue)) {
    for b in &edge.bindings {
        mark(b.value);
    }
}

fn visit_call_args_uses(args: &SsaCallArgs, mark: &mut impl FnMut(SsaValue)) {
    for a in &args.live_suffix {
        mark(a.value);
    }
}

fn visit_call_loc_uses(loc: &SsaCallOperandLoc, mark: &mut impl FnMut(SsaValue)) {
    if let SsaCallOperandLoc::Live { value, .. } = loc {
        mark(*value);
    }
}

fn visit_call_uses(call: &SsaCallOp, mark: &mut impl FnMut(SsaValue)) {
    match call {
        SsaCallOp::CallDirect { args, .. } => visit_call_args_uses(args, mark),
        SsaCallOp::CallIndirect { index, args, .. } => {
            visit_call_loc_uses(index, mark);
            visit_call_args_uses(args, mark);
        }
        SsaCallOp::CallRef {
            callee_ref, args, ..
        } => {
            visit_call_loc_uses(callee_ref, mark);
            visit_call_args_uses(args, mark);
        }
        SsaCallOp::CallC { abi, args, .. } => {
            if let Some(sret) = abi.sret_dst {
                mark(sret);
            }
            visit_call_args_uses(args, mark);
        }
        SsaCallOp::CallCIndirect {
            callee_ptr,
            abi,
            args,
            ..
        } => {
            visit_call_loc_uses(callee_ptr, mark);
            if let Some(sret) = abi.sret_dst {
                mark(sret);
            }
            visit_call_args_uses(args, mark);
        }
    }
}

fn visit_term_uses(term: &SsaTerminator, mark: &mut impl FnMut(SsaValue)) {
    match term {
        SsaTerminator::Goto(edge) => visit_edge_uses(edge, mark),
        SsaTerminator::Branch {
            cond,
            then_edge,
            else_edge,
        } => {
            mark(*cond);
            visit_edge_uses(then_edge, mark);
            visit_edge_uses(else_edge, mark);
        }
        SsaTerminator::BrTable { index, entries } => {
            mark(*index);
            for edge in entries {
                visit_edge_uses(edge, mark);
            }
        }
        SsaTerminator::ReturnScalar { result, .. } => {
            if let SsaScalarResultLoc::Live { value, .. } = result {
                mark(*value);
            }
        }
        SsaTerminator::TailCallDirect { args, .. } => visit_call_args_uses(args, mark),
        SsaTerminator::TailCallIndirect { index, args, .. } => {
            visit_call_loc_uses(index, mark);
            visit_call_args_uses(args, mark);
        }
        SsaTerminator::TailCallRef {
            callee_ref, args, ..
        } => {
            visit_call_loc_uses(callee_ref, mark);
            visit_call_args_uses(args, mark);
        }
        SsaTerminator::Return { .. }
        | SsaTerminator::TrapUnreachable
        | SsaTerminator::EhThrow { .. }
        | SsaTerminator::EhThrowRef { .. } => {}
    }
}

fn visit_inst_uses(program: &SsaProgram, block: &SsaBlock, inst: &SsaInst, mark: &mut impl FnMut(SsaValue)) {
    for arg in inst.args {
        if let Some(v) = arg.as_value() {
            mark(v);
        }
    }
    if inst.op == SsaOp::CALL {
        if let Some(call) = program.call_ops.get(inst.meta as usize) {
            visit_call_uses(call, mark);
        }
    } else if let Some(pool_idx) = inst.op.as_primitive_idx() {
        if let Some(kind) = program.primitive_pool.get(pool_idx as usize) {
            let extra_count = primitive_op::stack_effect(kind).0.saturating_sub(2);
            if extra_count > 0 {
                let start = inst.meta as usize;
                let end = start.saturating_add(extra_count);
                if let Some(slice) = block.extra_args.get(start..end) {
                    for op in slice {
                        if let Some(v) = op.as_value() {
                            mark(v);
                        }
                    }
                }
            }
        }
    }
}

fn visit_term_edges(term: &SsaTerminator, f: &mut impl FnMut(&SsaEdge)) {
    match term {
        SsaTerminator::Goto(edge) => f(edge),
        SsaTerminator::Branch {
            then_edge,
            else_edge,
            ..
        } => {
            f(then_edge);
            f(else_edge);
        }
        SsaTerminator::BrTable { entries, .. } => {
            for edge in entries {
                f(edge);
            }
        }
        _ => {}
    }
}

fn visit_term_edges_mut(term: &mut SsaTerminator, f: &mut impl FnMut(&mut SsaEdge)) {
    match term {
        SsaTerminator::Goto(edge) => f(edge),
        SsaTerminator::Branch {
            then_edge,
            else_edge,
            ..
        } => {
            f(then_edge);
            f(else_edge);
        }
        SsaTerminator::BrTable { entries, .. } => {
            for edge in entries {
                f(edge);
            }
        }
        _ => {}
    }
}

fn program_has_adapter_ops(program: &SsaProgram) -> bool {
    program.blocks.iter().any(|b| {
        b.ops
            .iter()
            .any(|inst| inst.op != SsaOp::CALL && !inst.op.is_primitive())
    })
}

fn const_val_of_operand(
    const_pool: &[u64],
    known_const: &[Option<u64>],
    op: SsaOperand,
) -> Option<u64> {
    match op.decode() {
        DecodedOperand::Const(idx) => const_pool.get(idx as usize).copied(),
        DecodedOperand::Value(v) => known_const.get(v.0 as usize).copied().flatten(),
        DecodedOperand::None => None,
    }
}

fn const_bits_of_kind(kind: &PrimitiveOpKind) -> Option<u64> {
    match kind {
        PrimitiveOpKind::I32Const { value } => Some(*value as u64),
        PrimitiveOpKind::I64Const { value } => Some(*value),
        _ => None,
    }
}

/// Pure, deterministic, non-trapping integer/bitwise/compare/conversion/const
/// primitives that have zero hidden runtime state (no globals, no tables, no
/// GC heap, no FP NaN/rounding ambiguity, no frame-base binding).
fn is_strictly_pure_scalar(kind: &PrimitiveOpKind) -> bool {
    use PrimitiveOpKind as P;
    matches!(
        kind,
        P::I32Const { .. }
            | P::I64Const { .. }
            | P::I32Add
            | P::I32Sub
            | P::I32Mul
            | P::I32And
            | P::I32Or
            | P::I32Xor
            | P::I32Shl
            | P::I32ShrS
            | P::I32ShrU
            | P::I32Rotl
            | P::I32Rotr
            | P::I32Clz
            | P::I32Ctz
            | P::I32Popcnt
            | P::I32Eqz
            | P::I32Eq
            | P::I32Ne
            | P::I32LtS
            | P::I32LtU
            | P::I32GtS
            | P::I32GtU
            | P::I32LeS
            | P::I32LeU
            | P::I32GeS
            | P::I32GeU
            | P::I32WrapI64
            | P::I32Extend8S
            | P::I32Extend16S
            | P::I64Add
            | P::I64Sub
            | P::I64Mul
            | P::I64And
            | P::I64Or
            | P::I64Xor
            | P::I64Shl
            | P::I64ShrS
            | P::I64ShrU
            | P::I64Rotl
            | P::I64Rotr
            | P::I64Clz
            | P::I64Ctz
            | P::I64Popcnt
            | P::I64Eqz
            | P::I64Eq
            | P::I64Ne
            | P::I64LtS
            | P::I64LtU
            | P::I64GtS
            | P::I64GtU
            | P::I64LeS
            | P::I64LeU
            | P::I64GeS
            | P::I64GeU
            | P::I64ExtendI32S
            | P::I64ExtendI32U
            | P::I64Extend8S
            | P::I64Extend16S
            | P::I64Extend32S
    )
}

/// Pass 1: Copy propagation & integer algebraic identity forwarding.
///
/// Recognizes pure integer identity operations (`x + 0`, `0 + x`, `x - 0`,
/// `x * 1`, `1 * x`, `x | 0`, `0 | x`, `x ^ 0`, `0 ^ x`, `x & -1`,
/// `-1 & x`, `x << 0`, `x >> 0`, `x >>> 0`, `rotl(x, 0)`, `rotr(x, 0)`)
/// as copies of `x` and propagates them across all uses, then drops the now-dead
/// identity instruction. Floating-point ops are intentionally excluded to
/// preserve NaN payload and signed-zero semantics (`-0.0 + 0.0 == +0.0`).
pub(crate) fn copy_propagation(program: &mut SsaProgram) -> bool {
    let nv = program.value_types.len();
    if nv == 0 {
        return false;
    }
    let mut known_const: Vec<Option<u64>> = vec![None; nv];
    for block in &program.blocks {
        for inst in &block.ops {
            if inst.result.is_none() {
                continue;
            }
            if let Some(pool_idx) = inst.op.as_primitive_idx() {
                if let Some(kind) = program.primitive_pool.get(pool_idx as usize) {
                    if let Some(bits) = const_bits_of_kind(kind) {
                        if let Some(slot) = known_const.get_mut(inst.result.0 as usize) {
                            *slot = Some(bits);
                        }
                    }
                }
            }
        }
    }

    let mut aliases: Vec<Option<SsaValue>> = vec![None; nv];
    let mut changed = false;

    for block in &mut program.blocks {
        let mut remove = vec![false; block.ops.len()];
        for (idx, inst) in block.ops.iter_mut().enumerate() {
            rewrite_operand(&mut inst.args[0], &aliases);
            rewrite_operand(&mut inst.args[1], &aliases);
            if inst.result.is_none() {
                continue;
            }
            let Some(pool_idx) = inst.op.as_primitive_idx() else {
                continue;
            };
            let Some(kind) = program.primitive_pool.get(pool_idx as usize) else {
                continue;
            };
            if !Effect::for_primitive(kind).can_eliminate(AliasClass::Unknown) {
                continue;
            }
            let lhs = inst.args[0];
            let rhs = inst.args[1];
            let c_lhs = const_val_of_operand(&program.const_pool, &known_const, lhs);
            let c_rhs = const_val_of_operand(&program.const_pool, &known_const, rhs);

            use PrimitiveOpKind as P;
            let forwarded: Option<SsaValue> = match kind {
                P::I32Add | P::I32Or | P::I32Xor => {
                    if c_rhs.is_some_and(|c| c as u32 == 0) {
                        lhs.as_value()
                    } else if c_lhs.is_some_and(|c| c as u32 == 0) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                P::I64Add | P::I64Or | P::I64Xor => {
                    if c_rhs == Some(0) {
                        lhs.as_value()
                    } else if c_lhs == Some(0) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                P::I32Sub => {
                    if c_rhs.is_some_and(|c| c as u32 == 0) {
                        lhs.as_value()
                    } else {
                        None
                    }
                }
                P::I64Sub => {
                    if c_rhs == Some(0) {
                        lhs.as_value()
                    } else {
                        None
                    }
                }
                P::I32Shl | P::I32ShrS | P::I32ShrU | P::I32Rotl | P::I32Rotr => {
                    if c_rhs.is_some_and(|c| (c as u32 & 31) == 0) {
                        lhs.as_value()
                    } else {
                        None
                    }
                }
                P::I64Shl | P::I64ShrS | P::I64ShrU | P::I64Rotl | P::I64Rotr => {
                    if c_rhs.is_some_and(|c| (c & 63) == 0) {
                        lhs.as_value()
                    } else {
                        None
                    }
                }
                P::I32Mul => {
                    if c_rhs.is_some_and(|c| c as u32 == 1) {
                        lhs.as_value()
                    } else if c_lhs.is_some_and(|c| c as u32 == 1) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                P::I64Mul => {
                    if c_rhs == Some(1) {
                        lhs.as_value()
                    } else if c_lhs == Some(1) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                P::I32And => {
                    if c_rhs.is_some_and(|c| c as u32 == u32::MAX) {
                        lhs.as_value()
                    } else if c_lhs.is_some_and(|c| c as u32 == u32::MAX) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                P::I64And => {
                    if c_rhs == Some(u64::MAX) {
                        lhs.as_value()
                    } else if c_lhs == Some(u64::MAX) {
                        rhs.as_value()
                    } else {
                        None
                    }
                }
                _ => None,
            };

            if let Some(src) = forwarded {
                let src = resolve_alias(src, &aliases);
                if src != inst.result {
                    // Only forward when source and result have the exact same scalar integer SSA type
                    // (excluding Ptr so pointer-arithmetic width/provenance is never conflated).
                    let src_ty = program.value_types.get(src.0 as usize).copied();
                    let dst_ty = program.value_types.get(inst.result.0 as usize).copied();
                    let is_scalar_int = matches!(
                        dst_ty,
                        Some(crate::middle::ssa_ir::core::Type::I32 | crate::middle::ssa_ir::core::Type::I64)
                    );
                    if is_scalar_int && src_ty == dst_ty {
                        aliases[inst.result.0 as usize] = Some(src);
                        remove[idx] = true;
                        changed = true;
                    }
                }
            }
        }
        if remove.iter().any(|&r| r) {
            let mut idx = 0;
            block.ops.retain(|_| {
                let keep = !remove[idx];
                idx += 1;
                keep
            });
        }
    }

    if changed {
        apply_value_aliases(program, &aliases);
    }
    changed
}

/// Pass 2: Dead code elimination for unused pure, non-trapping primitives.
///
/// Drops any primitive op whose `Effect::can_eliminate(AliasClass::Unknown)` is
/// true and whose result value has zero uses anywhere in the program.
/// Invert an integer comparison primitive (for folding `eq(cmp(a, b), 0)` / `eqz(cmp(a, b))`).
fn invert_int_compare(kind: &PrimitiveOpKind) -> Option<PrimitiveOpKind> {
    use PrimitiveOpKind as P;
    Some(match kind {
        P::I32Eq => P::I32Ne,
        P::I32Ne => P::I32Eq,
        P::I32LtS => P::I32GeS,
        P::I32GeS => P::I32LtS,
        P::I32LtU => P::I32GeU,
        P::I32GeU => P::I32LtU,
        P::I32GtS => P::I32LeS,
        P::I32LeS => P::I32GtS,
        P::I32GtU => P::I32LeU,
        P::I32LeU => P::I32GtU,
        P::I64Eq => P::I64Ne,
        P::I64Ne => P::I64Eq,
        P::I64LtS => P::I64GeS,
        P::I64GeS => P::I64LtS,
        P::I64LtU => P::I64GeU,
        P::I64GeU => P::I64LtU,
        P::I64GtS => P::I64LeS,
        P::I64LeS => P::I64GtS,
        P::I64GtU => P::I64LeU,
        P::I64LeU => P::I64GtU,
        _ => return None,
    })
}

/// Pass 1b: Fold boolean compare inversions and redundant zero-checks.
///
/// - `I32Eqz(cmp(a, b))` or `I32Eq(cmp(a, b), 0)` or `I32Eq(0, cmp(a, b))` -> `inv_cmp(a, b)`
/// - `I32Ne(cmp(a, b), 0)` or `I32Ne(0, cmp(a, b))` -> `cmp(a, b)` (forwarded via alias)
///
/// This eliminates double-compare sequences (`cmp; setl; cmp $0; je`) emitted by C frontends
/// so MachineIR's `fuse_compare_branch` emits a single `cmp + jcc`.
pub(crate) fn fold_compare_inversions(program: &mut SsaProgram) -> bool {
    let nv = program.value_types.len();
    if nv == 0 {
        return false;
    }
    let mut known_const: Vec<Option<u64>> = vec![None; nv];
    // Map value -> (defining block, primitive kind, args) for integer comparisons.
    let mut cmp_def: Vec<Option<(usize, PrimitiveOpKind, [SsaOperand; 2])>> = vec![None; nv];

    for (bi, block) in program.blocks.iter().enumerate() {
        for inst in &block.ops {
            if inst.result.is_none() {
                continue;
            }
            let Some(pool_idx) = inst.op.as_primitive_idx() else {
                continue;
            };
            let Some(kind) = program.primitive_pool.get(pool_idx as usize) else {
                continue;
            };
            if let Some(bits) = const_bits_of_kind(kind) {
                if let Some(slot) = known_const.get_mut(inst.result.0 as usize) {
                    *slot = Some(bits);
                }
            } else if invert_int_compare(kind).is_some() {
                if let Some(slot) = cmp_def.get_mut(inst.result.0 as usize) {
                    *slot = Some((bi, kind.clone(), inst.args));
                }
            }
        }
    }

    let mut aliases: Vec<Option<SsaValue>> = vec![None; nv];
    let mut changed = false;

    for bi in 0..program.blocks.len() {
        let mut remove = vec![false; program.blocks[bi].ops.len()];
        let ops_len = program.blocks[bi].ops.len();
        for ii in 0..ops_len {
            let inst = program.blocks[bi].ops[ii];
            if inst.result.is_none() {
                continue;
            }
            let Some(pool_idx) = inst.op.as_primitive_idx() else {
                continue;
            };
            let Some(kind) = program.primitive_pool.get(pool_idx as usize).cloned() else {
                continue;
            };
            use PrimitiveOpKind as P;
            let (is_invert, cmp_val) = match kind {
                P::I32Eqz => (true, inst.args[0].as_value()),
                P::I32Eq => {
                    let c0 = const_val_of_operand(&program.const_pool, &known_const, inst.args[0]);
                    let c1 = const_val_of_operand(&program.const_pool, &known_const, inst.args[1]);
                    if c1.is_some_and(|c| c as u32 == 0) {
                        (true, inst.args[0].as_value())
                    } else if c0.is_some_and(|c| c as u32 == 0) {
                        (true, inst.args[1].as_value())
                    } else {
                        continue;
                    }
                }
                P::I32Ne => {
                    let c0 = const_val_of_operand(&program.const_pool, &known_const, inst.args[0]);
                    let c1 = const_val_of_operand(&program.const_pool, &known_const, inst.args[1]);
                    if c1.is_some_and(|c| c as u32 == 0) {
                        (false, inst.args[0].as_value())
                    } else if c0.is_some_and(|c| c as u32 == 0) {
                        (false, inst.args[1].as_value())
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };

            let Some(cv) = cmp_val else {
                continue;
            };
            let Some((def_bi, cmp_kind, cmp_args)) = cmp_def.get(cv.0 as usize).cloned().flatten() else {
                continue;
            };
            // Keep within the same block so operands are guaranteed live at the rewrite point.
            if def_bi != bi {
                continue;
            }

            if !is_invert {
                // I32Ne(cmp, 0) == cmp (both produce 0/1 i32).
                aliases[inst.result.0 as usize] = Some(cv);
                remove[ii] = true;
                changed = true;
            } else if let Some(inv_kind) = invert_int_compare(&cmp_kind) {
                if let Ok(new_pool_idx) = program.intern_primitive(inv_kind) {
                    let target_inst = &mut program.blocks[bi].ops[ii];
                    target_inst.op = SsaOp::primitive(new_pool_idx);
                    target_inst.args = cmp_args;
                    changed = true;
                }
            }
        }
        if remove.iter().any(|&r| r) {
            let mut idx = 0;
            program.blocks[bi].ops.retain(|_| {
                let keep = !remove[idx];
                idx += 1;
                keep
            });
        }
    }

    if changed {
        apply_value_aliases(program, &aliases);
    }
    changed
}

pub(crate) fn dce(program: &mut SsaProgram) -> bool {
    let nv = program.value_types.len();
    if nv == 0 {
        return false;
    }
    let mut changed = false;
    loop {
        let mut used = vec![false; nv];
        for block in &program.blocks {
            for inst in &block.ops {
                visit_inst_uses(program, block, inst, &mut |v| {
                    if let Some(slot) = used.get_mut(v.0 as usize) {
                        *slot = true;
                    }
                });
            }
            visit_term_uses(&block.terminator, &mut |v| {
                if let Some(slot) = used.get_mut(v.0 as usize) {
                    *slot = true;
                }
            });
        }

        let mut removed_any = false;
        for block in &mut program.blocks {
            let mut keep_flags = vec![true; block.ops.len()];
            for (idx, inst) in block.ops.iter().enumerate() {
                if inst.result.is_none() {
                    continue;
                }
                let Some(pool_idx) = inst.op.as_primitive_idx() else {
                    continue;
                };
                let Some(kind) = program.primitive_pool.get(pool_idx as usize) else {
                    continue;
                };
                if !is_strictly_pure_scalar(kind)
                    || !Effect::for_primitive(kind).can_eliminate(AliasClass::Unknown)
                {
                    continue;
                }
                // Keep ops that have extra_args so extra_args indices of later ops stay valid.
                if primitive_op::stack_effect(kind).0 > 2 {
                    continue;
                }
                if !used.get(inst.result.0 as usize).copied().unwrap_or(true) {
                    keep_flags[idx] = false;
                    removed_any = true;
                }
            }
            if removed_any {
                let mut i = 0;
                block.ops.retain(|_| {
                    let k = keep_flags[i];
                    i += 1;
                    k
                });
            }
        }
        if !removed_any {
            break;
        }
        changed = true;
    }
    changed
}

/// Pass 2b: Eliminate dead block parameters and single-source redundant block parameters.
///
/// For any non-entry block (without Wasm EH try_scopes):
/// - If a block parameter `p` has zero uses across all ops, terminators, and call ops
///   (ignoring self-looping edge bindings that only feed `p` itself), drop `p` from
///   `block.params` and drop its bindings from all incoming edges.
/// - If all incoming edges targeting `block` pass the exact same SSA value `v` (or `p`
///   itself on back-edges) for parameter `p`, and `v` dominates `block`, replace all uses
///   of `p` with `v` and remove `p`.
pub(crate) fn eliminate_dead_block_params(program: &mut SsaProgram) -> bool {
    if program.blocks.len() <= 1 || !program.try_scopes.is_empty() {
        return false;
    }
    let nv = program.value_types.len();
    if nv == 0 {
        return false;
    }
    let entry = program.entry.as_usize();
    let mut changed = false;

    // Step A: drop unused non-entry block parameters (iteratively, since dropping an edge
    // binding may make another block param dead).
    loop {
        let mut used = vec![false; nv];
        for block in &program.blocks {
            for inst in &block.ops {
                visit_inst_uses(program, block, inst, &mut |v| {
                    if let Some(slot) = used.get_mut(v.0 as usize) {
                        *slot = true;
                    }
                });
            }
            // Count uses in terminators, ignoring self-bindings `b.param == b.value`.
            match &block.terminator {
                SsaTerminator::Goto(edge) => {
                    for b in &edge.bindings {
                        if b.value != b.param {
                            if let Some(slot) = used.get_mut(b.value.0 as usize) {
                                *slot = true;
                            }
                        }
                    }
                }
                SsaTerminator::Branch { cond, then_edge, else_edge } => {
                    if let Some(slot) = used.get_mut(cond.0 as usize) {
                        *slot = true;
                    }
                    for edge in [then_edge, else_edge] {
                        for b in &edge.bindings {
                            if b.value != b.param {
                                if let Some(slot) = used.get_mut(b.value.0 as usize) {
                                    *slot = true;
                                }
                            }
                        }
                    }
                }
                SsaTerminator::BrTable { index, entries } => {
                    if let Some(slot) = used.get_mut(index.0 as usize) {
                        *slot = true;
                    }
                    for edge in entries {
                        for b in &edge.bindings {
                            if b.value != b.param {
                                if let Some(slot) = used.get_mut(b.value.0 as usize) {
                                    *slot = true;
                                }
                            }
                        }
                    }
                }
                _ => {
                    visit_term_uses(&block.terminator, &mut |v| {
                        if let Some(slot) = used.get_mut(v.0 as usize) {
                            *slot = true;
                        }
                    });
                }
            }
        }

        let mut dead_param = vec![false; nv];
        let mut removed_any = false;
        for (bi, block) in program.blocks.iter_mut().enumerate() {
            if bi == entry || block.params.is_empty() {
                continue;
            }
            let before = block.params.len();
            block.params.retain(|p| {
                let keep = used.get(p.0 as usize).copied().unwrap_or(true);
                if !keep {
                    dead_param[p.0 as usize] = true;
                }
                keep
            });
            if block.params.len() != before {
                removed_any = true;
            }
        }
        if !removed_any {
            break;
        }
        // Strip bindings for removed params from all incoming edges.
        for block in &mut program.blocks {
            visit_term_edges_mut(&mut block.terminator, &mut |edge| {
                edge.bindings.retain(|b| !dead_param.get(b.param.0 as usize).copied().unwrap_or(false));
            });
        }
        changed = true;
    }

    // Note: invariant block parameters that are still live across block boundaries
    // are intentionally kept as explicit block parameters so the block-local
    // lowering pass sees every cross-block live value in `block.params` (matching
    // MachineIR's block-parameter SSA contract).

    changed
}

/// Pass 3: CFG simplification and jump threading (Relax `thread_jumps` + `merge_blocks` + unreachable drop).
///
/// 1. Collapses `Branch { then_edge, else_edge }` into `Goto(then_edge)` when both
///    edges have identical target and identical bindings.
/// 2. Threads edges targeting an empty pure `Goto` forwarding block (no ops,
///    not an EH handler, not crossing a `try_scope` boundary) directly to the
///    forwarded target, composing edge bindings through block parameters.
/// 3. Drops unreachable blocks and compacts block indices + `try_scopes` handlers
///    (skipped when the program carries Wasm adapter ops so adapter-side
///    `block_entry_cached_cells` stay indexed 1:1 with blocks).
pub(crate) fn cfg_simplify_and_thread_jumps(program: &mut SsaProgram) -> bool {
    cfg_simplify_and_thread_jumps_with_remap(program, None)
}

pub(crate) fn cfg_simplify_and_thread_jumps_with_remap(
    program: &mut SsaProgram,
    mut on_compact: Option<&mut dyn FnMut(&[bool])>,
) -> bool {
    let n = program.blocks.len();
    if n == 0 {
        return false;
    }
    let mut changed = false;

    // 1. Fold Branch with identical edges to Goto.
    for block in &mut program.blocks {
        if let SsaTerminator::Branch {
            then_edge,
            else_edge,
            ..
        } = &block.terminator
        {
            if then_edge == else_edge {
                block.terminator = SsaTerminator::Goto(then_edge.clone());
                changed = true;
            }
        }
    }

    // 2. Jump threading through empty forwarding blocks.
    let eh_handlers: Vec<bool> = {
        let mut h = vec![false; n];
        for scope in &program.try_scopes {
            for c in &scope.catches {
                if let Some(slot) = h.get_mut(c.handler.as_usize()) {
                    *slot = true;
                }
            }
        }
        h
    };

    // Snapshot forwarders: block b is a pure empty forwarder if:
    // - b != entry
    // - !eh_handlers[b]
    // - b.ops.is_empty()
    // - b.terminator is Goto(next_edge) with next_edge.target != b
    // - every binding in next_edge uses either a param of b or a value defined
    //   outside b (which dominates b and therefore dominates predecessors of b
    //   only if it's a param of b; to be strictly dominance-safe for all
    //   predecessors, require every next_edge binding value to be a param of b).
    let mut forwarders: Vec<Option<(SsaTarget, Vec<(SsaValue, SsaValue)>, Option<u16>)>> =
        vec![None; n];
    for (bi, block) in program.blocks.iter().enumerate() {
        if bi == program.entry.as_usize() || eh_handlers[bi] || !block.ops.is_empty() {
            continue;
        }
        let SsaTerminator::Goto(next_edge) = &block.terminator else {
            continue;
        };
        if next_edge.target.as_usize() == bi {
            continue;
        }
        let mut mapped = Vec::with_capacity(next_edge.bindings.len());
        let mut ok = true;
        for b in &next_edge.bindings {
            if block.params.contains(&b.value) {
                mapped.push((b.param, b.value));
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            let scope = program.block_try_scope.get(bi).copied().flatten();
            forwarders[bi] = Some((next_edge.target, mapped, scope));
        }
    }

    let block_scopes = program.block_try_scope.clone();
    for (bi, block) in program.blocks.iter_mut().enumerate() {
        let src_scope = block_scopes.get(bi).copied().flatten();
        visit_term_edges_mut(&mut block.terminator, &mut |edge| {
            let mut hops = 0;
            while hops < 16 {
                let target_idx = edge.target.as_usize();
                let Some((next_target, mapped, fwd_scope)) =
                    forwarders.get(target_idx).and_then(|f| f.as_ref())
                else {
                    break;
                };
                if *fwd_scope != src_scope {
                    break;
                }
                let mut new_bindings = Vec::with_capacity(mapped.len());
                let mut valid = true;
                for &(next_param, fwd_param) in mapped {
                    if let Some(incoming) = edge.bindings.iter().find(|b| b.param == fwd_param) {
                        new_bindings.push(SsaBinding {
                            param: next_param,
                            value: incoming.value,
                        });
                    } else {
                        valid = false;
                        break;
                    }
                }
                if !valid {
                    break;
                }
                edge.target = *next_target;
                edge.bindings = new_bindings;
                changed = true;
                hops += 1;
            }
        });
    }

    // Re-check identical Branch targets exposed by jump threading.
    for block in &mut program.blocks {
        if let SsaTerminator::Branch {
            then_edge,
            else_edge,
            ..
        } = &block.terminator
        {
            if then_edge == else_edge {
                block.terminator = SsaTerminator::Goto(then_edge.clone());
                changed = true;
            }
        }
    }

    // 3. Remove unreachable blocks (only on pure shared SSA without Wasm adapter metadata).
    if !program_has_adapter_ops(program) && program.try_scopes.is_empty() {
        let mut reachable = vec![false; program.blocks.len()];
        let mut stack = vec![program.entry.as_usize()];
        while let Some(bi) = stack.pop() {
            if bi >= reachable.len() || reachable[bi] {
                continue;
            }
            reachable[bi] = true;
            visit_term_edges(&program.blocks[bi].terminator, &mut |edge| {
                let t = edge.target.as_usize();
                if t < reachable.len() && !reachable[t] {
                    stack.push(t);
                }
            });
        }
        if reachable.iter().any(|&r| !r) {
            let mut remap = vec![u32::MAX; program.blocks.len()];
            let mut next_id = 0u32;
            for (bi, &r) in reachable.iter().enumerate() {
                if r {
                    remap[bi] = next_id;
                    next_id += 1;
                }
            }
            let old_blocks = core::mem::take(&mut program.blocks);
            let old_scopes = core::mem::take(&mut program.block_try_scope);
            for (bi, mut blk) in old_blocks.into_iter().enumerate() {
                if !reachable[bi] {
                    continue;
                }
                blk.id = SsaTarget(remap[bi]);
                visit_term_edges_mut(&mut blk.terminator, &mut |edge| {
                    edge.target = SsaTarget(remap[edge.target.as_usize()]);
                });
                program.blocks.push(blk);
                if let Some(&sc) = old_scopes.get(bi) {
                    program.block_try_scope.push(sc);
                }
            }
            program.entry = SsaTarget(remap[program.entry.as_usize()]);
            if let Some(cb) = on_compact.as_mut() {
                cb(&reachable);
            }
            changed = true;
        }
    }

    changed
}

/// Compute dominator sets for a CFG (Cooper-Harvey-Kennedy iterative bitset).
fn compute_dominators(program: &SsaProgram) -> (Vec<Vec<usize>>, Vec<Vec<u64>>) {
    let n = program.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (bi, block) in program.blocks.iter().enumerate() {
        visit_term_edges(&block.terminator, &mut |edge| {
            let t = edge.target.as_usize();
            if t < n && !preds[t].contains(&bi) {
                preds[t].push(bi);
            }
        });
    }

    let words = (n + 63) / 64;
    let entry = program.entry.as_usize();
    let mut dom = vec![vec![u64::MAX; words]; n];
    if entry < n {
        dom[entry].fill(0);
        dom[entry][entry / 64] |= 1u64 << (entry % 64);
    }

    let mut scratch = vec![0u64; words];
    loop {
        let mut changed = false;
        for bi in 0..n {
            if bi == entry || preds[bi].is_empty() {
                continue;
            }
            scratch.fill(u64::MAX);
            for &p in &preds[bi] {
                for w in 0..words {
                    scratch[w] &= dom[p][w];
                }
            }
            scratch[bi / 64] |= 1u64 << (bi % 64);
            if scratch != dom[bi] {
                dom[bi].copy_from_slice(&scratch);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (preds, dom)
}

#[inline]
fn dominates(dom: &[Vec<u64>], a: usize, b: usize) -> bool {
    (dom[b][a / 64] & (1u64 << (a % 64))) != 0
}

/// Pass 4: Loop-Invariant Code Motion (LICM), inspired by Relax `licm`.
///
/// Finds natural loops (back-edge `tail -> header` where `header` dominates
/// `tail`) that have a unique outside predecessor ending in an unconditional
/// `Goto(header)` (the preheader). Hoists pure, non-trapping primitive ops
/// whose operands are all defined outside the loop (or already hoisted) into
/// the preheader, provided the instruction has no `extra_args` and is not an
/// adapter op.
fn is_licm_hoistable(kind: &PrimitiveOpKind) -> bool {
    use PrimitiveOpKind as P;
    is_strictly_pure_scalar(kind)
        || matches!(
            kind,
            P::NativeExternGlobalAddr { .. }
                | P::NativePtrAdd
                | P::NativePtrSub
                | P::NativePtrToInt
                | P::NativeIntToPtr
        )
}

pub(crate) fn licm(program: &mut SsaProgram) -> bool {
    let n = program.blocks.len();
    if n < 2 || program.value_types.is_empty() {
        return false;
    }
    let (preds, dom) = compute_dominators(program);

    // Collect natural loops keyed by header block.
    let mut loops: Vec<(usize, Vec<bool>)> = Vec::new();
    for (tail, block) in program.blocks.iter().enumerate() {
        visit_term_edges(&block.terminator, &mut |edge| {
            let header = edge.target.as_usize();
            if header < n && dominates(&dom, header, tail) {
                let body = if let Some((_, existing)) =
                    loops.iter_mut().find(|(h, _)| *h == header)
                {
                    existing
                } else {
                    loops.push((header, vec![false; n]));
                    &mut loops.last_mut().unwrap().1
                };
                body[header] = true;
                let mut work = Vec::new();
                if !body[tail] {
                    body[tail] = true;
                    work.push(tail);
                }
                while let Some(curr) = work.pop() {
                    for &p in &preds[curr] {
                        if !body[p] {
                            body[p] = true;
                            work.push(p);
                        }
                    }
                }
            }
        });
    }

    if loops.is_empty() {
        return false;
    }

    // Innermost loops first so hoisting into an inner preheader can cascade outward.
    loops.sort_by_key(|(_, body)| body.iter().filter(|&&b| b).count());

    let mut changed = false;

    for (header, body) in &loops {
        let header = *header;
        // Require a single-entry reducible loop (no non-header block has an outside pred).
        let reducible = body.iter().enumerate().all(|(bi, &in_loop)| {
            !in_loop || bi == header || preds[bi].iter().all(|&p| body[p])
        });
        if !reducible {
            continue;
        }
        // Require a unique outside predecessor ending in Goto(header).
        let outside: Vec<usize> = preds[header]
            .iter()
            .copied()
            .filter(|&p| !body[p])
            .collect();
        if outside.len() != 1 {
            continue;
        }
        let preheader = outside[0];
        let is_uncond_goto = matches!(
            &program.blocks[preheader].terminator,
            SsaTerminator::Goto(e) if e.target.as_usize() == header
        );
        if !is_uncond_goto {
            continue;
        }

        let nv = program.value_types.len();
        let mut def_in_loop = vec![false; nv];
        for (bi, &in_loop) in body.iter().enumerate() {
            if !in_loop {
                continue;
            }
            for &p in &program.blocks[bi].params {
                if let Some(slot) = def_in_loop.get_mut(p.0 as usize) {
                    *slot = true;
                }
            }
            for inst in &program.blocks[bi].ops {
                if inst.result.is_some() {
                    if let Some(slot) = def_in_loop.get_mut(inst.result.0 as usize) {
                        *slot = true;
                    }
                }
            }
        }

        // Optimistic dataflow lattice to find loop-invariant block parameters
        // across multi-block loop bodies (e.g. outer loop variable carried unchanged
        // through header -> body -> if/else -> latch -> header).
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum InvState {
            Top,
            Val(SsaValue),
            Bottom,
        }
        let meet = |a: InvState, b: InvState| -> InvState {
            match (a, b) {
                (InvState::Top, x) | (x, InvState::Top) => x,
                (InvState::Val(x), InvState::Val(y)) if x == y => InvState::Val(x),
                _ => InvState::Bottom,
            }
        };
        let mut inv_state = vec![InvState::Bottom; nv];
        for (bi, &in_loop) in body.iter().enumerate() {
            if in_loop {
                for &p in &program.blocks[bi].params {
                    inv_state[p.0 as usize] = InvState::Top;
                }
            }
        }
        loop {
            let mut updated = false;
            for (bi, &in_loop) in body.iter().enumerate() {
                if !in_loop {
                    continue;
                }
                for &p in &program.blocks[bi].params {
                    let mut acc = InvState::Top;
                    for &pred in &preds[bi] {
                        visit_term_edges(&program.blocks[pred].terminator, &mut |edge| {
                            if edge.target.as_usize() != bi {
                                return;
                            }
                            for b in &edge.bindings {
                                if b.param != p {
                                    continue;
                                }
                                let incoming = if !def_in_loop
                                    .get(b.value.0 as usize)
                                    .copied()
                                    .unwrap_or(true)
                                {
                                    InvState::Val(b.value)
                                } else {
                                    inv_state
                                        .get(b.value.0 as usize)
                                        .copied()
                                        .unwrap_or(InvState::Bottom)
                                };
                                acc = meet(acc, incoming);
                            }
                        });
                    }
                    if inv_state[p.0 as usize] != acc {
                        inv_state[p.0 as usize] = acc;
                        updated = true;
                    }
                }
            }
            if !updated {
                break;
            }
        }

        let mut hoisted: Vec<(SsaInst, SsaValue)> = Vec::new();
        let mut orig_to_pre: Vec<Option<SsaValue>> = vec![None; nv];
        let needs_param_threading = !program.blocks[header].params.is_empty();
        let max_hoisted = if needs_param_threading { 6usize } else { 32usize };

        loop {
            let mut hoisted_round = false;
            for bi in 0..n {
                if !body[bi] || hoisted.len() >= max_hoisted {
                    continue;
                }
                let mut remove = vec![false; program.blocks[bi].ops.len()];
                for (ii, inst) in program.blocks[bi].ops.iter().enumerate() {
                    if hoisted.len() >= max_hoisted {
                        break;
                    }
                    if inst.result.is_none() {
                        continue;
                    }
                    let Some(pool_idx) = inst.op.as_primitive_idx() else {
                        continue;
                    };
                    let Some(kind) = program.primitive_pool.get(pool_idx as usize) else {
                        continue;
                    };
                    if !is_licm_hoistable(kind)
                        || !Effect::for_primitive(kind).can_eliminate(AliasClass::Unknown)
                    {
                        continue;
                    }
                    if primitive_op::stack_effect(kind).0 > 2 {
                        continue;
                    }
                    if matches!(
                        kind,
                        PrimitiveOpKind::I32Const { .. }
                            | PrimitiveOpKind::I64Const { .. }
                            | PrimitiveOpKind::F32Const { .. }
                            | PrimitiveOpKind::F64Const { .. }
                    ) {
                        continue;
                    }
                    let mut new_args = inst.args;
                    let mut invariant = true;
                    for arg in &mut new_args {
                        if let Some(v) = arg.as_value() {
                            if !def_in_loop.get(v.0 as usize).copied().unwrap_or(true) {
                                // Already defined outside loop.
                            } else if let InvState::Val(pre_v) = inv_state
                                .get(v.0 as usize)
                                .copied()
                                .unwrap_or(InvState::Bottom)
                            {
                                *arg = SsaOperand::value(pre_v);
                            } else if let Some(pre_v) =
                                orig_to_pre.get(v.0 as usize).copied().flatten()
                            {
                                *arg = SsaOperand::value(pre_v);
                            } else {
                                invariant = false;
                                break;
                            }
                        }
                    }
                    if !invariant {
                        continue;
                    }
                    let orig_res = inst.result;
                    let mut hoisted_inst = *inst;
                    hoisted_inst.args = new_args;
                    if needs_param_threading {
                        let ty = program.value_types[orig_res.0 as usize];
                        let pre_val = SsaValue(program.value_types.len() as u32);
                        program.value_types.push(ty);
                        hoisted_inst.result = pre_val;
                        orig_to_pre[orig_res.0 as usize] = Some(pre_val);
                        hoisted.push((hoisted_inst, orig_res));
                    } else {
                        def_in_loop[orig_res.0 as usize] = false;
                        hoisted.push((hoisted_inst, orig_res));
                    }
                    remove[ii] = true;
                    hoisted_round = true;
                }
                if remove.iter().any(|&r| r) {
                    let mut idx = 0;
                    program.blocks[bi].ops.retain(|_| {
                        let keep = !remove[idx];
                        idx += 1;
                        keep
                    });
                }
            }
            if !hoisted_round {
                break;
            }
        }

        if hoisted.is_empty() {
            continue;
        }

        if !needs_param_threading {
            for (inst, _) in hoisted {
                program.blocks[preheader].ops.push(inst);
            }
            changed = true;
            continue;
        }

        for (inst, _) in &hoisted {
            program.blocks[preheader].ops.push(*inst);
        }

        let mut loop_blocks: Vec<usize> = Vec::new();
        for (bi, &in_loop) in body.iter().enumerate() {
            if in_loop {
                loop_blocks.push(bi);
            }
        }

        for (pre_inst, orig_res) in hoisted {
            let pre_val = pre_inst.result;
            let ty = program.value_types[pre_val.0 as usize];
            let mut blk_param: Vec<Option<SsaValue>> = vec![None; n];
            for &bi in &loop_blocks {
                let pv = SsaValue(program.value_types.len() as u32);
                program.value_types.push(ty);
                program.blocks[bi].params.push(pv);
                blk_param[bi] = Some(pv);
            }
            let header_param = blk_param[header].unwrap();
            if let SsaTerminator::Goto(ref mut e) = program.blocks[preheader].terminator {
                e.bindings.push(SsaBinding {
                    param: header_param,
                    value: pre_val,
                });
            }
            for &src in &loop_blocks {
                let src_pv = blk_param[src].unwrap();
                visit_term_edges_mut(&mut program.blocks[src].terminator, &mut |edge| {
                    let dst = edge.target.as_usize();
                    if let Some(dst_pv) = blk_param.get(dst).copied().flatten() {
                        edge.bindings.push(SsaBinding {
                            param: dst_pv,
                            value: src_pv,
                        });
                    }
                });
            }
            for bi in 0..n {
                let replacement = blk_param[bi].unwrap_or(pre_val);
                let block = &mut program.blocks[bi];
                for inst in &mut block.ops {
                    if inst.args[0].as_value() == Some(orig_res) {
                        inst.args[0] = SsaOperand::value(replacement);
                    }
                    if inst.args[1].as_value() == Some(orig_res) {
                        inst.args[1] = SsaOperand::value(replacement);
                    }
                }
                for opnd in &mut block.extra_args {
                    if opnd.as_value() == Some(orig_res) {
                        *opnd = SsaOperand::value(replacement);
                    }
                }
                let mut single_alias = vec![None; program.value_types.len()];
                single_alias[orig_res.0 as usize] = Some(replacement);
                rewrite_terminator(&mut block.terminator, &single_alias);
                for inst in &block.ops {
                    if inst.op == SsaOp::CALL {
                        if let Some(call) = program.call_ops.get_mut(inst.meta as usize) {
                            rewrite_call(call, &single_alias);
                        }
                    }
                }
            }
        }
        changed = true;
    }

    changed
}

/// Pass 5: Module-level inlining of small leaf SSA functions into `CallDirect` sites.
///
/// Operates on a slice of `SsaProgram`s (indexed by `callee: u32`). A callee is
/// eligible when it is a small leaf function:
/// - `blocks.len() == 1` (single-block straight-line leaf — zero CFG merge complexity)
/// - `ops.len() <= 16`
/// - no `Call` ops, no adapter ops, no `try_scopes`
/// - terminates in `ReturnScalar { result: Live { .. } }` or `Return { results: None }`
/// - every call site passes all arguments in `live_suffix` (`stack_prefix_count == 0`)
///
/// This is frontend-neutral: both NJVM Native64 and Wasm shared SSA modules
/// can invoke it at O2/O3 before MachineIR lowering.
pub fn inline_small_ssa_functions(programs: &mut [SsaProgram]) -> bool {
    const MAX_CALLEE_OPS: usize = 16;
    const MAX_CALLER_OPS: usize = 256;

    // Snapshot eligible single-block leaf callees.
    let eligible: Vec<Option<SsaProgram>> = programs
        .iter()
        .map(|p| {
            if p.blocks.len() != 1 || !p.try_scopes.is_empty() || !p.call_ops.is_empty() {
                return None;
            }
            let blk = &p.blocks[0];
            if blk.ops.len() > MAX_CALLEE_OPS || !blk.extra_args.is_empty() {
                return None;
            }
            if blk.ops.iter().any(|inst| {
                let Some(pool_idx) = inst.op.as_primitive_idx() else {
                    return true;
                };
                matches!(
                    p.primitive_pool.get(pool_idx as usize),
                    None | Some(PrimitiveOpKind::NativeFrameAddr { .. })
                )
            }) {
                return None;
            }
            let valid_term = matches!(
                &blk.terminator,
                SsaTerminator::ReturnScalar {
                    result: SsaScalarResultLoc::Live { .. },
                    ..
                } | SsaTerminator::Return { results: None }
            );
            if !valid_term {
                return None;
            }
            Some(p.clone())
        })
        .collect();

    let mut any_changed = false;

    for caller_idx in 0..programs.len() {
        let caller_ops: usize = programs[caller_idx].blocks.iter().map(|b| b.ops.len()).sum();
        if caller_ops > MAX_CALLER_OPS || programs[caller_idx].call_ops.is_empty() {
            continue;
        }

        let mut aliases: Vec<Option<SsaValue>> = vec![None; programs[caller_idx].value_types.len()];
        let mut caller_changed = false;

        for bi in 0..programs[caller_idx].blocks.len() {
            let old_ops = core::mem::take(&mut programs[caller_idx].blocks[bi].ops);
            let mut new_ops = Vec::with_capacity(old_ops.len());

            for inst in old_ops {
                if inst.op != SsaOp::CALL {
                    new_ops.push(inst);
                    continue;
                }
                let call = programs[caller_idx].call_ops[inst.meta as usize].clone();
                let SsaCallOp::CallDirect {
                    callee,
                    args,
                    result_types,
                    ..
                } = &call
                else {
                    new_ops.push(inst);
                    continue;
                };
                if *callee as usize == caller_idx || args.stack_prefix_count != 0 {
                    new_ops.push(inst);
                    continue;
                }
                let Some(callee_prog) = eligible.get(*callee as usize).and_then(|c| c.as_ref())
                else {
                    new_ops.push(inst);
                    continue;
                };
                let callee_blk = &callee_prog.blocks[0];
                if callee_blk.params.len() != args.live_suffix.len()
                    || callee_prog.result_types != *result_types
                {
                    new_ops.push(inst);
                    continue;
                }

                // Map callee values -> caller values.
                let mut vmap: Vec<Option<SsaValue>> = vec![None; callee_prog.value_types.len()];
                let mut params_ok = true;
                for (param_val, live_arg) in callee_blk.params.iter().zip(args.live_suffix.iter()) {
                    if let Some(slot) = vmap.get_mut(param_val.0 as usize) {
                        *slot = Some(live_arg.value);
                    } else {
                        params_ok = false;
                        break;
                    }
                }
                if !params_ok {
                    new_ops.push(inst);
                    continue;
                }

                // Clone callee ops into caller, interning primitives & constants.
                let mut cloned_ops = Vec::with_capacity(callee_blk.ops.len());
                let mut clone_ok = true;
                for c_inst in &callee_blk.ops {
                    let Some(c_pool_idx) = c_inst.op.as_primitive_idx() else {
                        clone_ok = false;
                        break;
                    };
                    let kind = callee_prog.primitive_pool[c_pool_idx as usize].clone();
                    let Ok(new_pool_idx) = programs[caller_idx].intern_primitive(kind) else {
                        clone_ok = false;
                        break;
                    };
                    let map_op = |op: SsaOperand,
                                  prog: &mut SsaProgram,
                                  vmap: &[Option<SsaValue>]|
                     -> Option<SsaOperand> {
                        match op.decode() {
                            DecodedOperand::None => Some(SsaOperand::NONE),
                            DecodedOperand::Const(ci) => {
                                let bits = *callee_prog.const_pool.get(ci as usize)?;
                                Some(prog.intern_const(bits))
                            }
                            DecodedOperand::Value(v) => {
                                let mapped = vmap.get(v.0 as usize).copied().flatten()?;
                                Some(SsaOperand::value(mapped))
                            }
                        }
                    };
                    let Some(a0) = map_op(c_inst.args[0], &mut programs[caller_idx], &vmap) else {
                        clone_ok = false;
                        break;
                    };
                    let Some(a1) = map_op(c_inst.args[1], &mut programs[caller_idx], &vmap) else {
                        clone_ok = false;
                        break;
                    };
                    let new_res = if c_inst.result.is_some() {
                        let ty = callee_prog.value_types[c_inst.result.0 as usize];
                        let id = SsaValue(programs[caller_idx].value_types.len() as u32);
                        programs[caller_idx].value_types.push(ty);
                        aliases.push(None);
                        vmap[c_inst.result.0 as usize] = Some(id);
                        id
                    } else {
                        SsaValue::NONE
                    };
                    cloned_ops.push(SsaInst::primitive(new_pool_idx, new_res, [a0, a1], 0));
                }

                if !clone_ok {
                    new_ops.push(inst);
                    continue;
                }

                // Wire return value to call result.
                match &callee_blk.terminator {
                    SsaTerminator::ReturnScalar {
                        result: SsaScalarResultLoc::Live { value, .. },
                        ..
                    } => {
                        let Some(ret_val) = vmap.get(value.0 as usize).copied().flatten() else {
                            new_ops.push(inst);
                            continue;
                        };
                        new_ops.extend(cloned_ops);
                        if inst.result.is_some() {
                            aliases[inst.result.0 as usize] = Some(ret_val);
                        }
                        caller_changed = true;
                    }
                    SsaTerminator::Return { results: None } if inst.result.is_none() => {
                        new_ops.extend(cloned_ops);
                        caller_changed = true;
                    }
                    _ => {
                        new_ops.push(inst);
                    }
                }
            }

            programs[caller_idx].blocks[bi].ops = new_ops;
        }

        if caller_changed {
            apply_value_aliases(&mut programs[caller_idx], &aliases);
            any_changed = true;
        }
    }

    any_changed
}
