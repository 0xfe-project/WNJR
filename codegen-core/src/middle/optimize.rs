//! Middle SSA optimization passes.
//!
//! These passes are still middle-layer transforms: they rewrite prepared
//! SSA-IR without relying on backend-specific peepholes. The current pass
//! restores the old inline-constant absorption path:
//!
//! - single-use constant producers can become `SsaOperand::Const(bits)` in a
//!   later leaf op
//! - fully constant pure leaf ops can fold to one constant producer
//! - dead constant producers are then removed from the block
//!
//! This keeps immediates explicit in SSA so the backend can use native
//! immediates directly instead of materializing them as transient registers.

use crate::collections;

use crate::middle::ssa_ir::core::{AliasClass, Effect};

use crate::{
    middle::ssa_ir::ir::{
        SsaCallArgs, SsaCallOp, SsaCallOperandLoc, SsaInst, SsaOp, SsaOperand, SsaProgram,
        SsaScalarResultLoc, SsaTerminator, SsaValue,
    },
    sir::primitive_op::{self, PrimitiveOpKind},
    value_type::ValueType,
};

pub(crate) fn optimize_program(program: &mut SsaProgram, level: crate::OptimizationLevel) {
    optimize_program_inner(program, level, None);
}

pub(crate) fn optimize_wasm_program(
    wasm: &mut crate::middle::wasm_adapter::WasmSsaProgram,
    level: crate::OptimizationLevel,
) {
    let mut cached_cells = core::mem::take(&mut wasm.stack.block_entry_cached_cells);
    let mut on_compact = |reachable: &[bool]| {
        if cached_cells.len() == reachable.len() {
            let mut idx = 0;
            cached_cells.retain(|_| {
                let keep = reachable[idx];
                idx += 1;
                keep
            });
        }
    };
    optimize_program_inner(&mut wasm.program, level, Some(&mut on_compact));
    wasm.stack.block_entry_cached_cells = cached_cells;
}

fn optimize_program_inner(
    program: &mut SsaProgram,
    level: crate::OptimizationLevel,
    mut on_compact: Option<&mut dyn FnMut(&[bool])>,
) {
    let schedule = level.pass_schedule();
    // Always preserve O0 baseline constant absorption (no branch folding, no CSE/CFG/LICM).
    let externally_used = cross_block_uses(program);
    for block_idx in 0..program.blocks.len() {
        fold_constants(
            program,
            block_idx,
            schedule.supports(crate::Pass::ConstantFolding),
            &externally_used,
        );
    }

    if level == crate::OptimizationLevel::O0 {
        return;
    }

    // Shared Relax-style fixed-point pass schedule for O1/O2/O3 (at most 2 rounds
    // to keep compile time linear and predictable).
    for _ in 0..2 {
        let mut changed = false;
        if schedule.supports(crate::Pass::CopyPropagation) {
            changed |= super::ssa_passes::copy_propagation(program);
            changed |= super::ssa_passes::fold_compare_inversions(program);
        }
        if schedule.supports(crate::Pass::LocalCse) {
            for block_idx in 0..program.blocks.len() {
                changed |= local_cse(program, block_idx);
            }
        }
        if schedule.supports(crate::Pass::ConstantFolding) {
            let ext = cross_block_uses(program);
            for block_idx in 0..program.blocks.len() {
                fold_constants(program, block_idx, true, &ext);
            }
        }
        if schedule.supports(crate::Pass::CfgSimplify)
            || schedule.supports(crate::Pass::JumpThreading)
        {
            changed |= super::ssa_passes::cfg_simplify_and_thread_jumps_with_remap(
                program,
                match on_compact.as_mut() {
                    Some(cb) => Some(&mut **cb),
                    None => None,
                },
            );
        }
        if schedule.supports(crate::Pass::Licm) {
            changed |= super::ssa_passes::licm(program);
        }
        changed |= super::ssa_passes::dce(program);
        changed |= super::ssa_passes::eliminate_dead_block_params(program);
        if !changed {
            break;
        }
    }
}

/// Record uses whose defining instruction is in a different block. Edge arguments
/// count as uses in their predecessor; the successor defines its own parameters.
fn cross_block_uses(program: &SsaProgram) -> collections::Vec<bool> {
    let mut result = collections::vec![false; program.value_types.len()];
    let mut owner = collections::vec![None; result.len()];
    for (index, block) in program.blocks.iter().enumerate() {
        for inst in &block.ops {
            if let Some(slot) = owner.get_mut(inst.result.0 as usize) {
                *slot = Some(index);
            }
        }
    }
    for (index, block) in program.blocks.iter().enumerate() {
        let mut mark = |value: SsaValue| {
            let id = value.0 as usize;
            if owner
                .get(id)
                .is_some_and(|def| def.is_some() && *def != Some(index))
            {
                result[id] = true;
            }
        };
        for inst in &block.ops {
            for arg in inst.args {
                if let Some(value) = arg.as_value() {
                    mark(value);
                }
            }
            if inst.op == SsaOp::CALL {
                if let Some(call) = program.call_ops.get(inst.meta as usize) {
                    visit_call_uses(call, &mut mark);
                }
            }
        }
        for arg in &block.extra_args {
            if let Some(value) = arg.as_value() {
                mark(value);
            }
        }
        visit_term_uses(&block.terminator, &mut mark);
    }
    result
}

/// Block-local value numbering for pure, non-trapping primitive expressions.
fn local_cse(program: &mut SsaProgram, block_idx: usize) -> bool {
    let value_count = program.value_types.len();
    let mut aliases: collections::Vec<Option<SsaValue>> = collections::vec![None; value_count];
    let mut seen: collections::Vec<(SsaOp, SsaOperand, SsaOperand, SsaValue)> =
        collections::Vec::new();
    let mut remove: collections::Vec<bool> =
        collections::vec![false; program.blocks[block_idx].ops.len()];
    let block = &mut program.blocks[block_idx];
    for (index, inst) in block.ops.iter_mut().enumerate() {
        rewrite_operand(&mut inst.args[0], &aliases);
        rewrite_operand(&mut inst.args[1], &aliases);
        let Some(pool_idx) = inst.op.as_primitive_idx() else {
            continue;
        };
        let kind = &program.primitive_pool[pool_idx as usize];
        if inst.result.is_none()
            || !is_cse_safe(kind)
            || !Effect::for_primitive(kind).can_eliminate(AliasClass::Unknown)
            || primitive_op::stack_effect(kind).0 > 2
        {
            continue;
        }
        let key = (inst.op, inst.args[0], inst.args[1]);
        if let Some((_, _, _, existing)) = seen
            .iter()
            .find(|entry| entry.0 == key.0 && entry.1 == key.1 && entry.2 == key.2)
        {
            if let Some(alias) = aliases.get_mut(inst.result.0 as usize) {
                *alias = Some(*existing);
            }
            remove[index] = true;
        } else {
            seen.push((key.0, key.1, key.2, inst.result));
        }
    }
    let mut index = 0;
    block.ops.retain(|_| {
        let keep = !remove[index];
        index += 1;
        keep
    });
    if !aliases.iter().any(Option::is_some) {
        return false;
    }
    // A definition may have consumers in dominated blocks, including operands
    // stored outside the instruction stream in the call pool.
    for block in &mut program.blocks {
        for inst in &mut block.ops {
            rewrite_operand(&mut inst.args[0], &aliases);
            rewrite_operand(&mut inst.args[1], &aliases);
        }
        for operand in &mut block.extra_args {
            rewrite_operand(operand, &aliases);
        }
        rewrite_terminator(&mut block.terminator, &aliases);
    }
    for call in &mut program.call_ops {
        rewrite_call(call, &aliases);
    }
    true
}

fn rewrite_operand(operand: &mut SsaOperand, aliases: &[Option<SsaValue>]) {
    let Some(mut value) = operand.as_value() else {
        return;
    };
    let mut steps = 0;
    while let Some(next) = aliases.get(value.0 as usize).and_then(|x| *x) {
        value = next;
        steps += 1;
        if steps >= aliases.len() {
            break;
        }
    }
    *operand = SsaOperand::value(value);
}
fn rewrite_value(value: &mut SsaValue, aliases: &[Option<SsaValue>]) {
    let mut o = SsaOperand::value(*value);
    rewrite_operand(&mut o, aliases);
    *value = o.unwrap_value();
}
fn rewrite_edge(edge: &mut crate::middle::ssa_ir::ir::SsaEdge, aliases: &[Option<SsaValue>]) {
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
        SsaTerminator::Goto(e) => rewrite_edge(e, aliases),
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
            for e in entries {
                rewrite_edge(e, aliases);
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
// Only operations with established deterministic, context-independent results
// participate in value numbering. In particular, do not merge NaN-producing FP
// arithmetic or operations that read mutable runtime state.
fn is_cse_safe(kind: &PrimitiveOpKind) -> bool {
    use PrimitiveOpKind as P;
    matches!(
        kind,
        P::I32Add
            | P::I32Sub
            | P::I32Mul
            | P::I32And
            | P::I32Or
            | P::I32Xor
            | P::I64Add
            | P::I64Sub
            | P::I64Mul
            | P::I64And
            | P::I64Or
            | P::I64Xor
    )
}

/// Absorb single-use const producers into later leaf operands and fold fully
/// constant pure leaf ops.
///
/// This is intentionally block-local. Once cleanup has merged trivial CFG
/// structure, the profitable constant chains we care about are visible within
/// one prepared SSA block.
#[cfg(test)]
fn fold_constants_into_operands(program: &mut SsaProgram, block_idx: usize, fold_branches: bool) {
    let externally_used = cross_block_uses(program);
    fold_constants(program, block_idx, fold_branches, &externally_used);
}

fn fold_constants(
    program: &mut SsaProgram,
    block_idx: usize,
    fold_branches: bool,
    externally_used: &[bool],
) {
    // Detach the mutable block pieces so we can freely borrow the rest of the
    // program (const_pool, primitive_pool) while rewriting them.
    let mut ops = core::mem::take(&mut program.blocks[block_idx].ops);
    let extra_args = core::mem::take(&mut program.blocks[block_idx].extra_args);
    let params = core::mem::take(&mut program.blocks[block_idx].params);
    let mut terminator = core::mem::replace(
        &mut program.blocks[block_idx].terminator,
        SsaTerminator::TrapUnreachable,
    );

    // Values are numbered across the whole function, but this pass is
    // block-local. Indexing scratch storage by the absolute value number made
    // every later block allocate and clear storage for all earlier blocks too.
    let Some((value_base, value_count)) = block_result_value_range(&ops) else {
        program.blocks[block_idx].ops = ops;
        program.blocks[block_idx].extra_args = extra_args;
        program.blocks[block_idx].params = params;
        program.blocks[block_idx].terminator = terminator;
        return;
    };

    let mut known_const: collections::Vec<Option<u64>> = collections::vec![None; value_count];
    let mut used_in_terminator = collections::vec![false; value_count];

    // Pass 1: collect Const producers.
    for inst in &ops {
        if !inst.op.is_primitive() {
            continue;
        }
        if !inst.args[0].is_none() || !inst.args[1].is_none() {
            continue;
        }
        if inst.result.is_none() {
            continue;
        }
        let pool_idx = inst.op.as_primitive_idx().expect("primitive op") as usize;
        let kind = &program.primitive_pool[pool_idx];
        if let Some(bits) = const_bits_of_primitive(kind) {
            let value = inst.result;
            if let Some(slot) = value_slot_mut(&mut known_const, value_base, value) {
                *slot = Some(bits);
            }
        }
    }
    mark_terminator_uses(&terminator, value_base, &mut used_in_terminator);
    for inst in &ops {
        if inst.op == SsaOp::CALL {
            if let Some(call) = program.call_ops.get(inst.meta as usize) {
                mark_call_op_uses(call, value_base, &mut used_in_terminator);
            }
        }
    }

    // Pass 2: try to fold fully-constant ops and absorb const operands.
    for inst in ops.iter_mut() {
        let Some(pool_idx) = inst.op.as_primitive_idx() else {
            continue;
        };

        let current_kind = program.primitive_pool[pool_idx as usize].clone();
        let args_len = inline_arg_count(inst);

        if args_len > 0
            && primitive_op::stack_effect(&current_kind).0 <= 2
            && can_accept_const_operand(&current_kind)
        {
            // Gather const bit values for each arg. Fully evaluating an op is
            // restricted to one- and two-input primitives; three-input select
            // may still absorb constants from its two inline value operands
            // in the separate pass below.
            let mut const_args = [0_u64; 2];
            let mut const_args_len = 0;
            let mut all_const = true;
            for operand in inst.args.iter().take(args_len) {
                let bits = match operand.decode() {
                    super::ssa_ir::ir::DecodedOperand::Value(value) => {
                        value_slot(&known_const, value_base, value)
                            .copied()
                            .flatten()
                    }
                    super::ssa_ir::ir::DecodedOperand::Const(idx) => {
                        Some(program.const_pool[idx as usize])
                    }
                    super::ssa_ir::ir::DecodedOperand::None => None,
                };
                match bits {
                    Some(bits) => {
                        const_args[const_args_len] = bits;
                        const_args_len += 1;
                    }
                    None => {
                        all_const = false;
                        break;
                    }
                }
            }
            if all_const
                && const_args_len == args_len
                && Effect::for_primitive(&current_kind).can_eliminate(AliasClass::Unknown)
            {
                if let Some((result_bits, const_primitive)) =
                    try_eval(&current_kind, &const_args[..const_args_len])
                {
                    // Folding is best-effort: if the primitive pool is full
                    // (a u16-encoded SsaOp cannot address more entries), we
                    // leave the original op in place rather than miscompile.
                    if let Ok(new_pool_idx) = program.intern_primitive(const_primitive) {
                        let result = inst.result;
                        if result.is_some() {
                            if let Some(slot) = value_slot_mut(&mut known_const, value_base, result)
                            {
                                *slot = Some(result_bits);
                            }
                        }
                        inst.op = SsaOp::primitive(new_pool_idx);
                        inst.args = [SsaOperand::NONE, SsaOperand::NONE];
                        inst.meta = 0;
                        continue;
                    }
                }
            }
        }

        if can_accept_const_operand(&current_kind) {
            for operand in inst.args.iter_mut() {
                let Some(value) = operand.as_value() else {
                    continue;
                };
                if let Some(bits) = value_slot(&known_const, value_base, value)
                    .copied()
                    .flatten()
                {
                    if !value_slot(&used_in_terminator, value_base, value)
                        .copied()
                        .unwrap_or(true)
                    {
                        *operand = program.intern_const(bits);
                    }
                }
            }
        }
    }

    let mut branch_folded = false;
    if fold_branches {
        if let SsaTerminator::Branch {
            cond,
            then_edge,
            else_edge,
        } = &terminator
        {
            if let Some(Some(bits)) = value_slot(&known_const, value_base, *cond) {
                let edge = if *bits as u32 != 0 {
                    then_edge
                } else {
                    else_edge
                };
                terminator = SsaTerminator::Goto(edge.clone());
                branch_folded = true;
            }
        }
    }

    // Pass 3: compute which SSA values are still used, including terminator,
    // then drop dead Const producers.
    let mut still_used = collections::vec![false; value_count];
    for inst in &ops {
        if inst.op.is_primitive() {
            for operand in inst.args.iter() {
                if let Some(value) = operand.as_value() {
                    mark_value_use(value, value_base, &mut still_used);
                }
            }
            let pool_idx = inst.op.as_primitive_idx().expect("primitive op") as usize;
            let kind = &program.primitive_pool[pool_idx];
            let extra_count = primitive_op::stack_effect(kind).0.saturating_sub(2);
            if extra_count != 0 {
                let start = inst.meta as usize;
                let end = start
                    .checked_add(extra_count)
                    .expect("primitive extra_args index overflow");
                if let Some(operands) = extra_args.get(start..end) {
                    for operand in operands {
                        if let Some(value) = operand.as_value() {
                            mark_value_use(value, value_base, &mut still_used);
                        }
                    }
                }
            }
        } else {
            match inst.op {
                crate::middle::wasm_adapter::stack_op::SPILL
                | crate::middle::wasm_adapter::stack_op::CELL_SET_SLOT
                | crate::middle::wasm_adapter::stack_op::CELL_SET_CACHE => {
                    if let Some(value) = inst.args[0].as_value() {
                        mark_value_use(value, value_base, &mut still_used);
                    }
                }
                SsaOp::CALL => {
                    if let Some(call) = program.call_ops.get(inst.meta as usize) {
                        mark_call_op_uses(call, value_base, &mut still_used);
                    }
                }
                _ => {}
            }
        }
    }
    if branch_folded {
        mark_terminator_uses(&terminator, value_base, &mut still_used);
    } else {
        for (index, used) in used_in_terminator.iter().copied().enumerate() {
            if used {
                still_used[index] = true;
            }
        }
    }

    ops.retain(|inst| {
        let Some(pool_idx) = inst.op.as_primitive_idx() else {
            return true;
        };
        // Candidate for removal only if this is a 0-arg 1-result op.
        if !inst.args[0].is_none() || !inst.args[1].is_none() {
            return true;
        }
        if inst.result.is_none() {
            return true;
        }
        let kind = &program.primitive_pool[pool_idx as usize];
        if !matches!(
            kind,
            PrimitiveOpKind::I32Const { .. }
                | PrimitiveOpKind::I64Const { .. }
                | PrimitiveOpKind::F32Const { .. }
                | PrimitiveOpKind::F64Const { .. }
        ) {
            return true;
        }
        if externally_used
            .get(inst.result.0 as usize)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        // Keep the producer if the value is still consumed anywhere.
        value_slot(&still_used, value_base, inst.result)
            .copied()
            .unwrap_or(true)
    });

    // Reattach the block pieces.
    program.blocks[block_idx].ops = ops;
    program.blocks[block_idx].extra_args = extra_args;
    program.blocks[block_idx].params = params;
    program.blocks[block_idx].terminator = terminator;
}

/// Count the number of present inline operands for a primitive op (0, 1, or 2).
///
/// This function intentionally only inspects the two inline slots: every
/// candidate for constant-folding in this pass (see `can_accept_const_operand`)
/// is a 0/1/2-arg op, so the 3rd operand (in `block.extra_args`) is
/// irrelevant here.
#[inline]
fn inline_arg_count(inst: &SsaInst) -> usize {
    let mut n = 0;
    for arg in &inst.args {
        if !arg.is_none() {
            n += 1;
        } else {
            break;
        }
    }
    n
}

#[inline]
fn const_bits_of_primitive(kind: &PrimitiveOpKind) -> Option<u64> {
    match kind {
        PrimitiveOpKind::I32Const { value } => Some(*value as u64),
        PrimitiveOpKind::I64Const { value } => Some(*value),
        PrimitiveOpKind::F32Const { value } => Some(*value as u64),
        PrimitiveOpKind::F64Const { value } => Some(*value),
        _ => None,
    }
}

/// Only fold/absorb constants into leaf ops whose machine lowering already
/// accepts `SsaOperand::Const`.
fn can_accept_const_operand(kind: &PrimitiveOpKind) -> bool {
    use PrimitiveOpKind as P;
    matches!(
        kind,
        P::I32Add
            | P::I32Sub
            | P::I32Mul
            | P::I32DivS
            | P::I32DivU
            | P::I32RemS
            | P::I32RemU
            | P::I32And
            | P::I32Or
            | P::I32Xor
            | P::I32Shl
            | P::I32ShrS
            | P::I32ShrU
            | P::I32Rotl
            | P::I32Rotr
            | P::I64Add
            | P::I64Sub
            | P::I64Mul
            | P::I64DivS
            | P::I64DivU
            | P::I64RemS
            | P::I64RemU
            | P::I64And
            | P::I64Or
            | P::I64Xor
            | P::I64Shl
            | P::I64ShrS
            | P::I64ShrU
            | P::I64Rotl
            | P::I64Rotr
            | P::F32Add
            | P::F32Sub
            | P::F32Mul
            | P::F32Div
            | P::F32Min
            | P::F32Max
            | P::F32Copysign
            | P::F64Add
            | P::F64Sub
            | P::F64Mul
            | P::F64Div
            | P::F64Min
            | P::F64Max
            | P::F64Copysign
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
            | P::F32Eq
            | P::F32Ne
            | P::F32Lt
            | P::F32Gt
            | P::F32Le
            | P::F32Ge
            | P::F64Eq
            | P::F64Ne
            | P::F64Lt
            | P::F64Gt
            | P::F64Le
            | P::F64Ge
            | P::Select
            | P::MemoryFill { .. }
            | P::MemoryCopy { .. }
            | P::MemoryInit { .. }
            | P::I32Eqz
            | P::I32Clz
            | P::I32Ctz
            | P::I32Popcnt
            | P::I64Eqz
            | P::I64Clz
            | P::I64Ctz
            | P::I64Popcnt
            | P::I32Extend8S
            | P::I32Extend16S
            | P::I64Extend8S
            | P::I64Extend16S
            | P::I64Extend32S
            | P::F32Abs
            | P::F32Neg
            | P::F32Ceil
            | P::F32Floor
            | P::F32Trunc
            | P::F32Nearest
            | P::F32Sqrt
            | P::F64Abs
            | P::F64Neg
            | P::F64Ceil
            | P::F64Floor
            | P::F64Trunc
            | P::F64Nearest
            | P::F64Sqrt
            | P::I32WrapI64
            | P::I64ExtendI32S
            | P::I64ExtendI32U
            | P::I32TruncF32S
            | P::I32TruncF32U
            | P::I32TruncF64S
            | P::I32TruncF64U
            | P::I64TruncF32S
            | P::I64TruncF32U
            | P::I64TruncF64S
            | P::I64TruncF64U
            | P::I32TruncSatF32S
            | P::I32TruncSatF32U
            | P::I32TruncSatF64S
            | P::I32TruncSatF64U
            | P::I64TruncSatF32S
            | P::I64TruncSatF32U
            | P::I64TruncSatF64S
            | P::I64TruncSatF64U
            | P::F32ConvertI32S
            | P::F32ConvertI32U
            | P::F32ConvertI64S
            | P::F32ConvertI64U
            | P::F64ConvertI32S
            | P::F64ConvertI32U
            | P::F64ConvertI64S
            | P::F64ConvertI64U
            | P::F32DemoteF64
            | P::F64PromoteF32
            | P::I32ReinterpretF32
            | P::I64ReinterpretF64
            | P::F32ReinterpretI32
            | P::F64ReinterpretI64
    )
}

/// Evaluate a pure primitive op at compile time when all operands are known
/// constants. Return `None` for trapping or backend-unsupported cases.
fn try_eval(kind: &PrimitiveOpKind, args: &[u64]) -> Option<(u64, PrimitiveOpKind)> {
    use PrimitiveOpKind as P;

    let result_ty = primitive_op::result_type(kind)?;
    let bits = match kind {
        P::I32Add => ((args[0] as u32).wrapping_add(args[1] as u32)) as u64,
        P::I32Sub => ((args[0] as u32).wrapping_sub(args[1] as u32)) as u64,
        P::I32Mul => ((args[0] as u32).wrapping_mul(args[1] as u32)) as u64,
        P::I32DivS => {
            let (a, b) = (args[0] as u32 as i32, args[1] as u32 as i32);
            if b == 0 || (a == i32::MIN && b == -1) {
                return None;
            }
            (a.wrapping_div(b) as u32) as u64
        }
        P::I32DivU => {
            let (a, b) = (args[0] as u32, args[1] as u32);
            if b == 0 {
                return None;
            }
            (a / b) as u64
        }
        P::I32RemS => {
            let (a, b) = (args[0] as u32 as i32, args[1] as u32 as i32);
            if b == 0 {
                return None;
            }
            (a.wrapping_rem(b) as u32) as u64
        }
        P::I32RemU => {
            let (a, b) = (args[0] as u32, args[1] as u32);
            if b == 0 {
                return None;
            }
            (a % b) as u64
        }
        P::I32And => (args[0] as u32 & args[1] as u32) as u64,
        P::I32Or => (args[0] as u32 | args[1] as u32) as u64,
        P::I32Xor => (args[0] as u32 ^ args[1] as u32) as u64,
        P::I32Shl => ((args[0] as u32).wrapping_shl(args[1] as u32 & 31)) as u64,
        P::I32ShrS => ((args[0] as u32 as i32).wrapping_shr(args[1] as u32 & 31) as u32) as u64,
        P::I32ShrU => ((args[0] as u32).wrapping_shr(args[1] as u32 & 31)) as u64,
        P::I32Rotl => ((args[0] as u32).rotate_left(args[1] as u32 & 31)) as u64,
        P::I32Rotr => ((args[0] as u32).rotate_right(args[1] as u32 & 31)) as u64,
        P::I64Add => args[0].wrapping_add(args[1]),
        P::I64Sub => args[0].wrapping_sub(args[1]),
        P::I64Mul => args[0].wrapping_mul(args[1]),
        P::I64DivS => {
            let (a, b) = (args[0] as i64, args[1] as i64);
            if b == 0 || (a == i64::MIN && b == -1) {
                return None;
            }
            a.wrapping_div(b) as u64
        }
        P::I64DivU => {
            if args[1] == 0 {
                return None;
            }
            args[0] / args[1]
        }
        P::I64RemS => {
            let (a, b) = (args[0] as i64, args[1] as i64);
            if b == 0 {
                return None;
            }
            a.wrapping_rem(b) as u64
        }
        P::I64RemU => {
            if args[1] == 0 {
                return None;
            }
            args[0] % args[1]
        }
        P::I64And => args[0] & args[1],
        P::I64Or => args[0] | args[1],
        P::I64Xor => args[0] ^ args[1],
        P::I64Shl => args[0].wrapping_shl((args[1] & 63) as u32),
        P::I64ShrS => (args[0] as i64).wrapping_shr((args[1] & 63) as u32) as u64,
        P::I64ShrU => args[0].wrapping_shr((args[1] & 63) as u32),
        P::I64Rotl => args[0].rotate_left((args[1] & 63) as u32),
        P::I64Rotr => args[0].rotate_right((args[1] & 63) as u32),
        P::F32Add => {
            canon_f32(f32::from_bits(args[0] as u32) + f32::from_bits(args[1] as u32)) as u64
        }
        P::F32Sub => {
            canon_f32(f32::from_bits(args[0] as u32) - f32::from_bits(args[1] as u32)) as u64
        }
        P::F32Mul => {
            canon_f32(f32::from_bits(args[0] as u32) * f32::from_bits(args[1] as u32)) as u64
        }
        P::F32Div => {
            canon_f32(f32::from_bits(args[0] as u32) / f32::from_bits(args[1] as u32)) as u64
        }
        P::F32Min => wasm_f32_min(args[0] as u32, args[1] as u32) as u64,
        P::F32Max => wasm_f32_max(args[0] as u32, args[1] as u32) as u64,
        P::F32Copysign => f32::from_bits(args[0] as u32)
            .copysign(f32::from_bits(args[1] as u32))
            .to_bits() as u64,
        P::F64Add => canon_f64(f64::from_bits(args[0]) + f64::from_bits(args[1])),
        P::F64Sub => canon_f64(f64::from_bits(args[0]) - f64::from_bits(args[1])),
        P::F64Mul => canon_f64(f64::from_bits(args[0]) * f64::from_bits(args[1])),
        P::F64Div => canon_f64(f64::from_bits(args[0]) / f64::from_bits(args[1])),
        P::F64Min => wasm_f64_min(args[0], args[1]),
        P::F64Max => wasm_f64_max(args[0], args[1]),
        P::F64Copysign => f64::from_bits(args[0])
            .copysign(f64::from_bits(args[1]))
            .to_bits(),
        P::I32Eq => bool32(args[0] as u32 == args[1] as u32),
        P::I32Ne => bool32(args[0] as u32 != args[1] as u32),
        P::I32LtS => bool32((args[0] as u32 as i32) < (args[1] as u32 as i32)),
        P::I32LtU => bool32((args[0] as u32) < (args[1] as u32)),
        P::I32GtS => bool32((args[0] as u32 as i32) > (args[1] as u32 as i32)),
        P::I32GtU => bool32((args[0] as u32) > (args[1] as u32)),
        P::I32LeS => bool32((args[0] as u32 as i32) <= (args[1] as u32 as i32)),
        P::I32LeU => bool32((args[0] as u32) <= (args[1] as u32)),
        P::I32GeS => bool32((args[0] as u32 as i32) >= (args[1] as u32 as i32)),
        P::I32GeU => bool32((args[0] as u32) >= (args[1] as u32)),
        P::I64Eq => bool32(args[0] == args[1]),
        P::I64Ne => bool32(args[0] != args[1]),
        P::I64LtS => bool32((args[0] as i64) < (args[1] as i64)),
        P::I64LtU => bool32(args[0] < args[1]),
        P::I64GtS => bool32((args[0] as i64) > (args[1] as i64)),
        P::I64GtU => bool32(args[0] > args[1]),
        P::I64LeS => bool32((args[0] as i64) <= (args[1] as i64)),
        P::I64LeU => bool32(args[0] <= args[1]),
        P::I64GeS => bool32((args[0] as i64) >= (args[1] as i64)),
        P::I64GeU => bool32(args[0] >= args[1]),
        P::F32Eq => bool32(f32::from_bits(args[0] as u32) == f32::from_bits(args[1] as u32)),
        P::F32Ne => bool32(f32::from_bits(args[0] as u32) != f32::from_bits(args[1] as u32)),
        P::F32Lt => bool32(f32::from_bits(args[0] as u32) < f32::from_bits(args[1] as u32)),
        P::F32Gt => bool32(f32::from_bits(args[0] as u32) > f32::from_bits(args[1] as u32)),
        P::F32Le => bool32(f32::from_bits(args[0] as u32) <= f32::from_bits(args[1] as u32)),
        P::F32Ge => bool32(f32::from_bits(args[0] as u32) >= f32::from_bits(args[1] as u32)),
        P::F64Eq => bool32(f64::from_bits(args[0]) == f64::from_bits(args[1])),
        P::F64Ne => bool32(f64::from_bits(args[0]) != f64::from_bits(args[1])),
        P::F64Lt => bool32(f64::from_bits(args[0]) < f64::from_bits(args[1])),
        P::F64Gt => bool32(f64::from_bits(args[0]) > f64::from_bits(args[1])),
        P::F64Le => bool32(f64::from_bits(args[0]) <= f64::from_bits(args[1])),
        P::F64Ge => bool32(f64::from_bits(args[0]) >= f64::from_bits(args[1])),
        P::I32Eqz => bool32(args[0] as u32 == 0),
        P::I64Eqz => bool32(args[0] == 0),
        P::I32Clz => (args[0] as u32).leading_zeros() as u64,
        P::I32Ctz => (args[0] as u32).trailing_zeros() as u64,
        P::I32Popcnt => (args[0] as u32).count_ones() as u64,
        P::I64Clz => args[0].leading_zeros() as u64,
        P::I64Ctz => args[0].trailing_zeros() as u64,
        P::I64Popcnt => args[0].count_ones() as u64,
        P::F32Abs => f32::from_bits(args[0] as u32).abs().to_bits() as u64,
        P::F32Neg => (-f32::from_bits(args[0] as u32)).to_bits() as u64,
        P::F32Ceil => soft_f32_ceil(args[0] as u32) as u64,
        P::F32Floor => soft_f32_floor(args[0] as u32) as u64,
        P::F32Trunc => soft_f32_trunc(args[0] as u32) as u64,
        P::F32Nearest => soft_f32_nearest(args[0] as u32) as u64,
        P::F32Sqrt => return None,
        P::F64Abs => f64::from_bits(args[0]).abs().to_bits(),
        P::F64Neg => (-f64::from_bits(args[0])).to_bits(),
        P::F64Ceil => soft_f64_ceil(args[0]),
        P::F64Floor => soft_f64_floor(args[0]),
        P::F64Trunc => soft_f64_trunc(args[0]),
        P::F64Nearest => soft_f64_nearest(args[0]),
        P::F64Sqrt => return None,
        P::I32Extend8S => ((args[0] as u32 as i8) as i32 as u32) as u64,
        P::I32Extend16S => ((args[0] as u32 as i16) as i32 as u32) as u64,
        P::I64Extend8S => (args[0] as i8 as i64) as u64,
        P::I64Extend16S => (args[0] as i16 as i64) as u64,
        P::I64Extend32S => (args[0] as i32 as i64) as u64,
        P::I32WrapI64 => (args[0] as u32) as u64,
        P::I64ExtendI32S => ((args[0] as u32 as i32) as i64) as u64,
        P::I64ExtendI32U => (args[0] as u32) as u64,
        P::I32ReinterpretF32 => args[0] & 0xFFFF_FFFF,
        P::I64ReinterpretF64 => args[0],
        P::F32ReinterpretI32 => args[0] & 0xFFFF_FFFF,
        P::F64ReinterpretI64 => args[0],
        P::F32ConvertI32S => (((args[0] as u32 as i32) as f32).to_bits()) as u64,
        P::F32ConvertI32U => (((args[0] as u32) as f32).to_bits()) as u64,
        P::F32ConvertI64S => (((args[0] as i64) as f32).to_bits()) as u64,
        P::F32ConvertI64U => ((args[0] as f32).to_bits()) as u64,
        P::F64ConvertI32S => ((args[0] as u32 as i32) as f64).to_bits(),
        P::F64ConvertI32U => ((args[0] as u32) as f64).to_bits(),
        P::F64ConvertI64S => ((args[0] as i64) as f64).to_bits(),
        P::F64ConvertI64U => (args[0] as f64).to_bits(),
        P::F32DemoteF64 => canon_f32(f64::from_bits(args[0]) as f32) as u64,
        P::F64PromoteF32 => canon_f64(f32::from_bits(args[0] as u32) as f64),
        P::I32TruncF32S => {
            let truncated = soft_f32_trunc(args[0] as u32);
            let f = f32::from_bits(truncated);
            if f.is_nan() || f < i32::MIN as f32 || f > i32::MAX as f32 {
                return None;
            }
            (f as i32 as u32) as u64
        }
        P::I32TruncF32U => {
            let truncated = soft_f32_trunc(args[0] as u32);
            let f = f32::from_bits(truncated);
            if f.is_nan() || f < 0.0 || f > u32::MAX as f32 {
                return None;
            }
            f as u32 as u64
        }
        P::I32TruncF64S => {
            let truncated = soft_f64_trunc(args[0]);
            let f = f64::from_bits(truncated);
            if f.is_nan() || f < i32::MIN as f64 || f > i32::MAX as f64 {
                return None;
            }
            (f as i32 as u32) as u64
        }
        P::I32TruncF64U => {
            let truncated = soft_f64_trunc(args[0]);
            let f = f64::from_bits(truncated);
            if f.is_nan() || f < 0.0 || f > u32::MAX as f64 {
                return None;
            }
            f as u32 as u64
        }
        P::I64TruncF32S => {
            let truncated = soft_f32_trunc(args[0] as u32);
            let f = f32::from_bits(truncated);
            if f.is_nan() || f < i64::MIN as f32 || f > i64::MAX as f32 {
                return None;
            }
            f as i64 as u64
        }
        P::I64TruncF32U => {
            let truncated = soft_f32_trunc(args[0] as u32);
            let f = f32::from_bits(truncated);
            if f.is_nan() || f < 0.0 || f > u64::MAX as f32 {
                return None;
            }
            f as u64
        }
        P::I64TruncF64S => {
            let truncated = soft_f64_trunc(args[0]);
            let f = f64::from_bits(truncated);
            if f.is_nan() || f < i64::MIN as f64 || f > i64::MAX as f64 {
                return None;
            }
            f as i64 as u64
        }
        P::I64TruncF64U => {
            let truncated = soft_f64_trunc(args[0]);
            let f = f64::from_bits(truncated);
            if f.is_nan() || f < 0.0 || f > u64::MAX as f64 {
                return None;
            }
            f as u64
        }
        P::I32TruncSatF32S => {
            (if f32::from_bits(args[0] as u32).is_nan() {
                0
            } else {
                (f32::from_bits(args[0] as u32) as i32)
                    .max(i32::MIN)
                    .min(i32::MAX)
            } as u32) as u64
        }
        P::I32TruncSatF32U => {
            let f = f32::from_bits(args[0] as u32);
            (if f.is_nan() || f < 0.0 {
                0u32
            } else if f >= u32::MAX as f32 {
                u32::MAX
            } else {
                f as u32
            }) as u64
        }
        P::I32TruncSatF64S => {
            let f = f64::from_bits(args[0]);
            (if f.is_nan() {
                0
            } else if f <= i32::MIN as f64 - 1.0 {
                i32::MIN
            } else if f >= i32::MAX as f64 + 1.0 {
                i32::MAX
            } else {
                f as i32
            } as u32) as u64
        }
        P::I32TruncSatF64U => {
            let f = f64::from_bits(args[0]);
            (if f.is_nan() || f < 0.0 {
                0u32
            } else if f >= u32::MAX as f64 + 1.0 {
                u32::MAX
            } else {
                f as u32
            }) as u64
        }
        P::I64TruncSatF32S => {
            let f = f32::from_bits(args[0] as u32);
            (if f.is_nan() {
                0i64
            } else {
                (f as i64).max(i64::MIN).min(i64::MAX)
            }) as u64
        }
        P::I64TruncSatF32U => {
            let f = f32::from_bits(args[0] as u32);
            if f.is_nan() || f < 0.0 {
                0
            } else if f >= u64::MAX as f32 {
                u64::MAX
            } else {
                f as u64
            }
        }
        P::I64TruncSatF64S => {
            let f = f64::from_bits(args[0]);
            (if f.is_nan() {
                0i64
            } else {
                (f as i64).max(i64::MIN).min(i64::MAX)
            }) as u64
        }
        P::I64TruncSatF64U => {
            let f = f64::from_bits(args[0]);
            if f.is_nan() || f < 0.0 {
                0
            } else if f >= u64::MAX as f64 {
                u64::MAX
            } else {
                f as u64
            }
        }
        _ => return None,
    };

    let const_primitive = match crate::middle::wasm_adapter::from_wasm(result_ty) {
        crate::middle::ssa_ir::core::Type::I32 => P::I32Const { value: bits as u32 },
        crate::middle::ssa_ir::core::Type::I64 => P::I64Const { value: bits },
        crate::middle::ssa_ir::core::Type::F32 => P::F32Const { value: bits as u32 },
        crate::middle::ssa_ir::core::Type::F64 => P::F64Const { value: bits },
        _ => return None,
    };
    Some((bits, const_primitive))
}

#[inline]
fn bool32(value: bool) -> u64 {
    if value {
        1
    } else {
        0
    }
}

#[inline]
fn canon_f32(value: f32) -> u32 {
    if value.is_nan() {
        0x7fc0_0000
    } else {
        value.to_bits()
    }
}

#[inline]
fn canon_f64(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        value.to_bits()
    }
}

fn wasm_f32_min(a: u32, b: u32) -> u32 {
    let (fa, fb) = (f32::from_bits(a), f32::from_bits(b));
    if fa.is_nan() || fb.is_nan() {
        return 0x7fc0_0000;
    }
    if fa == 0.0 && fb == 0.0 {
        return if (a | b) & 0x8000_0000 != 0 {
            0x8000_0000
        } else {
            0
        };
    }
    canon_f32(fa.min(fb))
}

fn wasm_f32_max(a: u32, b: u32) -> u32 {
    let (fa, fb) = (f32::from_bits(a), f32::from_bits(b));
    if fa.is_nan() || fb.is_nan() {
        return 0x7fc0_0000;
    }
    if fa == 0.0 && fb == 0.0 {
        return if (a & b) & 0x8000_0000 != 0 {
            0x8000_0000
        } else {
            0
        };
    }
    canon_f32(fa.max(fb))
}

fn wasm_f64_min(a: u64, b: u64) -> u64 {
    let (fa, fb) = (f64::from_bits(a), f64::from_bits(b));
    if fa.is_nan() || fb.is_nan() {
        return 0x7ff8_0000_0000_0000;
    }
    if fa == 0.0 && fb == 0.0 {
        return if (a | b) & 0x8000_0000_0000_0000 != 0 {
            0x8000_0000_0000_0000
        } else {
            0
        };
    }
    canon_f64(fa.min(fb))
}

fn wasm_f64_max(a: u64, b: u64) -> u64 {
    let (fa, fb) = (f64::from_bits(a), f64::from_bits(b));
    if fa.is_nan() || fb.is_nan() {
        return 0x7ff8_0000_0000_0000;
    }
    if fa == 0.0 && fb == 0.0 {
        return if (a & b) & 0x8000_0000_0000_0000 != 0 {
            0x8000_0000_0000_0000
        } else {
            0
        };
    }
    canon_f64(fa.max(fb))
}

fn soft_f32_trunc(bits: u32) -> u32 {
    let f = f32::from_bits(bits);
    if f.is_nan() || f.is_infinite() || f == 0.0 {
        return bits;
    }
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    if exp < 0 {
        return bits & 0x8000_0000;
    }
    if exp >= 23 {
        return bits;
    }
    f32::from_bits(bits & !(0x007F_FFFFu32 >> exp)).to_bits()
}

fn soft_f64_trunc(bits: u64) -> u64 {
    let f = f64::from_bits(bits);
    if f.is_nan() || f.is_infinite() || f == 0.0 {
        return bits;
    }
    let exp = ((bits >> 52) & 0x7FF) as i32 - 1023;
    if exp < 0 {
        return bits & 0x8000_0000_0000_0000;
    }
    if exp >= 52 {
        return bits;
    }
    f64::from_bits(bits & !(0x000F_FFFF_FFFF_FFFFu64 >> exp)).to_bits()
}

fn soft_f32_floor(bits: u32) -> u32 {
    let truncated = soft_f32_trunc(bits);
    let f = f32::from_bits(bits);
    let ft = f32::from_bits(truncated);
    if f < ft {
        (ft - 1.0).to_bits()
    } else {
        truncated
    }
}

fn soft_f64_floor(bits: u64) -> u64 {
    let truncated = soft_f64_trunc(bits);
    let f = f64::from_bits(bits);
    let ft = f64::from_bits(truncated);
    if f < ft {
        (ft - 1.0).to_bits()
    } else {
        truncated
    }
}

fn soft_f32_ceil(bits: u32) -> u32 {
    let truncated = soft_f32_trunc(bits);
    let f = f32::from_bits(bits);
    let ft = f32::from_bits(truncated);
    if f > ft {
        (ft + 1.0).to_bits()
    } else {
        truncated
    }
}

fn soft_f64_ceil(bits: u64) -> u64 {
    let truncated = soft_f64_trunc(bits);
    let f = f64::from_bits(bits);
    let ft = f64::from_bits(truncated);
    if f > ft {
        (ft + 1.0).to_bits()
    } else {
        truncated
    }
}

fn soft_f32_nearest(bits: u32) -> u32 {
    let f = f32::from_bits(bits);
    if f.is_nan() || f.is_infinite() || f == 0.0 {
        return bits;
    }
    let truncated = f32::from_bits(soft_f32_trunc(bits));
    let delta = (f - truncated).abs();
    if delta < 0.5 {
        return truncated.to_bits();
    }
    if delta > 0.5 {
        return (truncated + f.signum()).to_bits();
    }
    let rounded = truncated + f.signum();
    if (rounded as i64) % 2 == 0 {
        rounded.to_bits()
    } else {
        truncated.to_bits()
    }
}

fn soft_f64_nearest(bits: u64) -> u64 {
    let f = f64::from_bits(bits);
    if f.is_nan() || f.is_infinite() || f == 0.0 {
        return bits;
    }
    let truncated = f64::from_bits(soft_f64_trunc(bits));
    let delta = (f - truncated).abs();
    if delta < 0.5 {
        return truncated.to_bits();
    }
    if delta > 0.5 {
        return (truncated + f.signum()).to_bits();
    }
    let rounded = truncated + f.signum();
    if (rounded as i64) % 2 == 0 {
        rounded.to_bits()
    } else {
        truncated.to_bits()
    }
}

fn block_result_value_range(ops: &[SsaInst]) -> Option<(SsaValue, usize)> {
    let mut min_value = None;
    let mut max_value = None;
    for inst in ops {
        if inst.result.is_none() {
            continue;
        }
        min_value = Some(min_value.map_or(inst.result, |min: SsaValue| min.min(inst.result)));
        max_value = Some(max_value.map_or(inst.result, |max: SsaValue| max.max(inst.result)));
    }

    let min_value = min_value?;
    let max_value = max_value.expect("result range has a maximum");
    let count = (max_value.0 - min_value.0) as usize + 1;
    Some((min_value, count))
}

#[inline]
fn value_slot<'a, T>(slots: &'a [T], base: SsaValue, value: SsaValue) -> Option<&'a T> {
    let index = value.0.checked_sub(base.0)? as usize;
    slots.get(index)
}

#[inline]
fn value_slot_mut<'a, T>(slots: &'a mut [T], base: SsaValue, value: SsaValue) -> Option<&'a mut T> {
    let index = value.0.checked_sub(base.0)? as usize;
    slots.get_mut(index)
}

#[inline]
fn mark_value_use(value: SsaValue, base: SsaValue, used: &mut [bool]) {
    if let Some(slot) = value_slot_mut(used, base, value) {
        *slot = true;
    }
}

fn mark_terminator_uses(term: &SsaTerminator, base: SsaValue, used: &mut [bool]) {
    visit_term_uses(term, &mut |value| mark_value_use(value, base, used));
}

fn visit_term_uses(term: &SsaTerminator, mark: &mut impl FnMut(SsaValue)) {
    match term {
        SsaTerminator::Goto(edge) => {
            for binding in &edge.bindings {
                mark(binding.value);
            }
        }
        SsaTerminator::Branch {
            cond,
            then_edge,
            else_edge,
        } => {
            mark(*cond);
            for binding in &then_edge.bindings {
                mark(binding.value);
            }
            for binding in &else_edge.bindings {
                mark(binding.value);
            }
        }
        SsaTerminator::BrTable { index, entries } => {
            mark(*index);
            for edge in entries {
                for binding in &edge.bindings {
                    mark(binding.value);
                }
            }
        }
        SsaTerminator::Return { .. }
        | SsaTerminator::TrapUnreachable
        | SsaTerminator::EhThrow { .. }
        | SsaTerminator::EhThrowRef { .. } => {}
        SsaTerminator::ReturnScalar { result, .. } => {
            if let SsaScalarResultLoc::Live { value, .. } = result {
                mark(*value);
            }
        }
        SsaTerminator::TailCallDirect { args, .. } => {
            visit_args(args, mark);
        }
        SsaTerminator::TailCallIndirect { index, args, .. } => {
            visit_loc(index, mark);
            visit_args(args, mark);
        }
        SsaTerminator::TailCallRef {
            callee_ref, args, ..
        } => {
            visit_loc(callee_ref, mark);
            visit_args(args, mark);
        }
    }
}

fn mark_call_op_uses(call: &SsaCallOp, base: SsaValue, used: &mut [bool]) {
    visit_call_uses(call, &mut |value| mark_value_use(value, base, used));
}

fn visit_call_uses(call: &SsaCallOp, mark: &mut impl FnMut(SsaValue)) {
    match call {
        SsaCallOp::CallDirect { args, .. } => visit_args(args, mark),
        SsaCallOp::CallIndirect { index, args, .. } => {
            visit_loc(index, mark);
            visit_args(args, mark);
        }
        SsaCallOp::CallRef {
            callee_ref, args, ..
        } => {
            visit_loc(callee_ref, mark);
            visit_args(args, mark);
        }
        SsaCallOp::CallC { abi, args, .. } => {
            if let Some(sret) = abi.sret_dst {
                mark(sret);
            }
            visit_args(args, mark);
        }
        SsaCallOp::CallCIndirect {
            callee_ptr,
            abi,
            args,
            ..
        } => {
            visit_loc(callee_ptr, mark);
            if let Some(sret) = abi.sret_dst {
                mark(sret);
            }
            visit_args(args, mark);
        }
    }
}

fn visit_args(args: &SsaCallArgs, mark: &mut impl FnMut(SsaValue)) {
    for arg in &args.live_suffix {
        mark(arg.value);
    }
}
fn visit_loc(loc: &SsaCallOperandLoc, mark: &mut impl FnMut(SsaValue)) {
    if let SsaCallOperandLoc::Live { value, .. } = loc {
        mark(*value);
    }
}

#[cfg(test)]
mod tests {
    use crate::collections;

    use super::{fold_constants_into_operands, local_cse, SsaProgram};
    use crate::{
        middle::frame::{FrameSlot, FrameSpan},
        middle::ssa_ir::{
            ir::{
                SsaBlock, SsaCallArgs, SsaCallLiveArg, SsaCallOp, SsaEdge, SsaInst, SsaOp,
                SsaOperand, SsaTerminator, SsaValue,
            },
            target::SsaTarget,
        },
        sir::primitive_op::PrimitiveOpKind,
        value_type::ValueType,
    };

    fn empty_program() -> SsaProgram {
        SsaProgram {
            entry: SsaTarget(0),
            blocks: collections::Vec::new(),
            result_types: collections::Vec::new(),
            value_types: collections::Vec::new(),
            const_pool: collections::Vec::new(),
            primitive_pool: collections::Vec::new(),
            call_ops: collections::Vec::new(),
            try_scopes: Default::default(),
            block_try_scope: Default::default(),
        }
    }

    #[test]
    fn folding_preserves_constant_used_by_a_dominated_block() {
        use crate::middle::ssa_ir::{SsaBuilder, SsaScalarResultLoc, SsaType};
        for level in [crate::OptimizationLevel::O0, crate::OptimizationLevel::O2] {
            let mut b = SsaBuilder::new();
            let (entry, _) = b.create_block(&[]);
            let (next, _) = b.create_block(&[]);
            b.set_result_types(collections::vec![SsaType::I32]);
            b.switch_to(entry).unwrap();
            let value = b.value(SsaType::I32);
            let kind = b
                .add_primitive(PrimitiveOpKind::I32Const { value: 42 })
                .unwrap();
            b.append_inst(SsaInst::primitive(kind, value, [SsaOperand::NONE; 2], 0))
                .unwrap();
            b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(next, &[], &[])))
                .unwrap();
            b.switch_to(next).unwrap();
            b.set_terminator(SsaTerminator::ReturnScalar {
                result: SsaScalarResultLoc::Live {
                    value,
                    ty: SsaType::I32,
                    slot: FrameSlot(0),
                },
                results: FrameSpan::new(FrameSlot(0), 1),
            })
            .unwrap();
            let mut program = b.finish().unwrap();
            super::optimize_program(&mut program, level);
            crate::middle::ssa_ir::validate_program(&program).unwrap();
            assert_eq!(program.blocks[0].ops.len(), 1);
        }
    }

    #[test]
    fn folds_float_min_with_nan_and_negative_zero() {
        use crate::middle::ssa_ir::{SsaBuilder, SsaScalarResultLoc, SsaType};
        for (lhs, rhs, expected) in [
            (0u32, 0x8000_0000, 0x8000_0000),
            (0x7fc0_0031, 1.0f32.to_bits(), 0x7fc0_0000),
        ] {
            let mut b = SsaBuilder::new();
            b.create_block(&[]);
            b.set_result_types(collections::vec![SsaType::F32]);
            let lhs = b.constant(lhs.into());
            let rhs = b.constant(rhs.into());
            let op = b.add_primitive(PrimitiveOpKind::F32Min).unwrap();
            let result = b.value(SsaType::F32);
            b.append_inst(SsaInst::primitive(op, result, [lhs, rhs], 0))
                .unwrap();
            b.set_terminator(SsaTerminator::ReturnScalar {
                result: SsaScalarResultLoc::Live {
                    value: result,
                    ty: SsaType::F32,
                    slot: FrameSlot(0),
                },
                results: FrameSpan::new(FrameSlot(0), 1),
            })
            .unwrap();
            let mut program = b.finish().unwrap();
            super::optimize_program(&mut program, crate::OptimizationLevel::O2);
            assert!(
                matches!(program.primitive_pool[program.blocks[0].ops[0].op.as_primitive_idx().unwrap() as usize], PrimitiveOpKind::F32Const { value } if value == expected)
            );
        }
    }

    #[test]
    fn folds_only_known_branches_at_enabled_levels() {
        for (enabled, bits, expected) in [
            (false, Some(1), None),
            (true, None, None),
            (true, Some(0), Some(2)),
            (true, Some(u32::MAX), Some(1)),
        ] {
            let mut program = empty_program();
            let ops = if let Some(value) = bits {
                let op = program
                    .intern_primitive(PrimitiveOpKind::I32Const { value })
                    .unwrap();
                collections::vec![SsaInst::primitive(
                    op,
                    SsaValue(0),
                    [SsaOperand::NONE; 2],
                    0
                )]
            } else {
                collections::vec![crate::middle::wasm_adapter::stack_op::fill(
                    FrameSlot(0),
                    SsaValue(0)
                )]
            };
            program.blocks.push(SsaBlock {
                id: SsaTarget(0),
                params: collections::Vec::new(),
                ops,
                extra_args: collections::Vec::new(),
                terminator: SsaTerminator::Branch {
                    cond: SsaValue(0),
                    then_edge: SsaEdge {
                        target: SsaTarget(1),
                        ..Default::default()
                    },
                    else_edge: SsaEdge {
                        target: SsaTarget(2),
                        ..Default::default()
                    },
                },
            });
            fold_constants_into_operands(&mut program, 0, enabled);
            match (&program.blocks[0].terminator, expected) {
                (SsaTerminator::Goto(edge), Some(target)) => {
                    assert_eq!(edge.target, SsaTarget(target));
                    assert!(program.blocks[0].ops.is_empty());
                }
                (SsaTerminator::Branch { .. }, None) => assert_eq!(program.blocks[0].ops.len(), 1),
                (actual, _) => panic!("unexpected terminator: {actual:?}"),
            }
        }
    }

    #[test]
    fn folds_single_use_const_into_value_operand() {
        let mut program = empty_program();
        let const_pool_idx = program
            .intern_primitive(PrimitiveOpKind::I32Const { value: 7 })
            .unwrap();
        let add_pool_idx = program.intern_primitive(PrimitiveOpKind::I32Add).unwrap();
        let block = SsaBlock {
            id: SsaTarget(0),
            params: collections::Vec::new(),
            ops: collections::vec![
                SsaInst::primitive(
                    const_pool_idx,
                    SsaValue(0),
                    [SsaOperand::NONE, SsaOperand::NONE],
                    0,
                ),
                SsaInst::primitive(
                    add_pool_idx,
                    SsaValue(2),
                    [
                        SsaOperand::value(SsaValue(1)),
                        SsaOperand::value(SsaValue(0))
                    ],
                    0,
                ),
            ],
            extra_args: collections::Vec::new(),
            terminator: SsaTerminator::Return { results: None },
        };
        program.blocks.push(block);

        fold_constants_into_operands(&mut program, 0, false);

        let block = &program.blocks[0];
        assert_eq!(
            block.ops.len(),
            1,
            "dead const producer should be removed after folding"
        );
        let add_inst = &block.ops[0];
        assert!(add_inst.op.is_primitive());
        let absorbed_const = add_inst.args.iter().any(|operand| {
            matches!(
                operand.decode(),
                crate::middle::ssa_ir::ir::DecodedOperand::Const(idx)
                    if program.const_pool[idx as usize] == 7
            )
        });
        assert!(
            absorbed_const,
            "mixed arithmetic should absorb the const operand"
        );
    }

    #[test]
    fn folds_zero_value_operand_into_select() {
        let mut program = empty_program();
        let zero_pool_idx = program
            .intern_primitive(PrimitiveOpKind::I32Const { value: 0 })
            .unwrap();
        let select_pool_idx = program.intern_primitive(PrimitiveOpKind::Select).unwrap();
        program.blocks.push(SsaBlock {
            id: SsaTarget(0),
            params: collections::Vec::new(),
            ops: collections::vec![
                SsaInst::primitive(
                    zero_pool_idx,
                    SsaValue(1),
                    [SsaOperand::NONE, SsaOperand::NONE],
                    0,
                ),
                SsaInst::primitive(
                    select_pool_idx,
                    SsaValue(3),
                    [
                        SsaOperand::value(SsaValue(0)),
                        SsaOperand::value(SsaValue(1)),
                    ],
                    0,
                ),
            ],
            extra_args: collections::vec![SsaOperand::value(SsaValue(2))],
            terminator: SsaTerminator::Return { results: None },
        });

        fold_constants_into_operands(&mut program, 0, false);

        let block = &program.blocks[0];
        assert_eq!(block.ops.len(), 1, "the zero producer should be removed");
        assert_eq!(block.ops[0].op, SsaOp::primitive(select_pool_idx));
        assert!(matches!(
            block.ops[0].args[1].decode(),
            crate::middle::ssa_ir::ir::DecodedOperand::Const(index)
                if program.const_pool[index as usize] == 0
        ));
        assert_eq!(
            block.extra_args,
            collections::vec![SsaOperand::value(SsaValue(2))],
            "select's condition remains in the overflow operand pool"
        );
    }

    #[test]
    fn keeps_const_producer_when_value_is_used_by_terminator() {
        let mut program = empty_program();
        let const_pool_idx = program
            .intern_primitive(PrimitiveOpKind::I32Const { value: 1 })
            .unwrap();
        program.blocks.push(SsaBlock {
            id: SsaTarget(0),
            params: collections::Vec::new(),
            ops: collections::vec![SsaInst::primitive(
                const_pool_idx,
                SsaValue(0),
                [SsaOperand::NONE, SsaOperand::NONE],
                0,
            )],
            extra_args: collections::Vec::new(),
            terminator: SsaTerminator::Branch {
                cond: SsaValue(0),
                then_edge: SsaEdge {
                    target: SsaTarget(1),
                    bindings: collections::Vec::new(),
                },
                else_edge: SsaEdge {
                    target: SsaTarget(2),
                    bindings: collections::Vec::new(),
                },
            },
        });

        fold_constants_into_operands(&mut program, 0, false);

        let block = &program.blocks[0];
        assert_eq!(
            block.ops.len(),
            1,
            "terminator users must keep the const producer live"
        );
        let producer = &block.ops[0];
        assert_eq!(producer.op, SsaOp::primitive(const_pool_idx));
        assert!(producer.args[0].is_none() && producer.args[1].is_none());
        assert_eq!(producer.result, SsaValue(0));
        assert!(matches!(
            program.primitive_pool[const_pool_idx as usize],
            PrimitiveOpKind::I32Const { value: 1 }
        ));
    }

    #[test]
    fn keeps_const_producer_when_value_is_used_by_call_args() {
        let mut program = empty_program();
        let const_pool_idx = program
            .intern_primitive(PrimitiveOpKind::I32Const { value: 2 })
            .unwrap();
        program.call_ops.push(SsaCallOp::CallDirect {
            callee: 1,
            args: SsaCallArgs {
                frame_base: FrameSlot(0),
                total_params: 1,
                param_types: collections::vec![crate::middle::ssa_ir::core::Type::I32],
                stack_prefix_count: 0,
                live_suffix: collections::vec![SsaCallLiveArg {
                    param_index: 0,
                    value: SsaValue(0),
                    ty: crate::middle::ssa_ir::core::Type::I32,
                    frame_slot: FrameSlot(0),
                }],
            },
            results: FrameSpan::new(FrameSlot(0), 0),
            result_types: collections::Vec::new(),
        });
        program.blocks.push(SsaBlock {
            id: SsaTarget(0),
            params: collections::Vec::new(),
            ops: collections::vec![
                SsaInst::primitive(
                    const_pool_idx,
                    SsaValue(0),
                    [SsaOperand::NONE, SsaOperand::NONE],
                    0,
                ),
                SsaInst::call(0),
            ],
            extra_args: collections::Vec::new(),
            terminator: SsaTerminator::Return { results: None },
        });

        fold_constants_into_operands(&mut program, 0, false);

        let block = &program.blocks[0];
        assert_eq!(
            block.ops.len(),
            2,
            "call live arguments must keep their const producers live"
        );
        assert_eq!(block.ops[0].op, SsaOp::primitive(const_pool_idx));
        assert_eq!(block.ops[0].result, SsaValue(0));
        assert_eq!(block.ops[1].op, SsaOp::CALL);
    }
    #[test]
    fn local_cse_rewrites_duplicate_pure_expression_but_keeps_trapping_division() {
        let mut p = empty_program();
        let add = p.intern_primitive(PrimitiveOpKind::I32Add).unwrap();
        let div = p.intern_primitive(PrimitiveOpKind::I32DivS).unwrap();
        p.value_types = collections::vec![crate::middle::ssa_ir::core::Type::I32; 8];
        p.blocks.push(SsaBlock {
            id: SsaTarget(0),
            params: collections::Vec::new(),
            ops: collections::vec![
                SsaInst::primitive(
                    add,
                    SsaValue(2),
                    [
                        SsaOperand::value(SsaValue(0)),
                        SsaOperand::value(SsaValue(1))
                    ],
                    0
                ),
                SsaInst::primitive(
                    add,
                    SsaValue(3),
                    [
                        SsaOperand::value(SsaValue(0)),
                        SsaOperand::value(SsaValue(1))
                    ],
                    0
                ),
                SsaInst::primitive(
                    div,
                    SsaValue(4),
                    [
                        SsaOperand::value(SsaValue(0)),
                        SsaOperand::value(SsaValue(1))
                    ],
                    0
                ),
                SsaInst::primitive(
                    div,
                    SsaValue(5),
                    [
                        SsaOperand::value(SsaValue(0)),
                        SsaOperand::value(SsaValue(1))
                    ],
                    0
                ),
            ],
            extra_args: collections::Vec::new(),
            terminator: SsaTerminator::Branch {
                cond: SsaValue(3),
                then_edge: SsaEdge {
                    target: SsaTarget(1),
                    bindings: collections::Vec::new(),
                },
                else_edge: SsaEdge {
                    target: SsaTarget(2),
                    bindings: collections::Vec::new(),
                },
            },
        });
        local_cse(&mut p, 0);
        let b = &p.blocks[0];
        assert_eq!(b.ops[0].args[0].as_value(), Some(SsaValue(0)));
        assert_eq!(b.ops[2].args[0].as_value(), Some(SsaValue(0)));
        assert_eq!(
            b.terminator,
            SsaTerminator::Branch {
                cond: SsaValue(2),
                then_edge: SsaEdge {
                    target: SsaTarget(1),
                    bindings: collections::Vec::new()
                },
                else_edge: SsaEdge {
                    target: SsaTarget(2),
                    bindings: collections::Vec::new()
                }
            }
        );
    }
}
