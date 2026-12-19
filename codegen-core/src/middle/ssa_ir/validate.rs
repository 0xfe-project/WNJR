//! Structural validation for prepared SSA-IR.

use crate::collections;

use tracked_alloc::collections::BTreeMap;

use super::core::Type;
use crate::error::WasmError;
use crate::middle::frame::FrameSlot;

use super::ir::SsaProgram;
use super::ir::{
    SsaBinding, SsaBlock, SsaEdge, SsaInstView, SsaOp, SsaScalarResultLoc, SsaTerminator, SsaValue,
};

fn located(error: WasmError, _block: usize, where_: &str) -> WasmError {
    let message = match where_ {
        "edge" | "then edge" | "else edge" => match error.message {
            "SSA-IR edge binding count does not match target params" => {
                "SSA-IR block edge binding count does not match target params"
            }
            "SSA-IR edge binding type does not match target param type" => {
                "SSA-IR block edge binding type does not match target param type"
            }
            _ => "SSA-IR block edge validation failed",
        },
        "instruction" => "SSA-IR block instruction validation failed",
        _ => "SSA-IR block validation failed",
    };
    WasmError::internal(message)
}

pub fn validate_program(program: &SsaProgram) -> Result<(), WasmError> {
    if program.blocks.is_empty() {
        if program.entry.as_usize() != 0 {
            return Err(WasmError::internal(
                "empty SSA-IR program must use entry block 0".into(),
            ));
        }
        return Ok(());
    }

    if program.entry.as_usize() >= program.blocks.len() {
        return Err(WasmError::internal(
            "SSA-IR entry block is out of range for blocks",
        ));
    }

    if program.cell_types.len() != program.cell_info.len() {
        return Err(WasmError::internal(
            "SSA-IR local slot facts contain types but info entries",
        ));
    }

    if !program.block_entry_cached_cells.is_empty()
        && program.blocks.len() != program.block_entry_cached_cells.len()
    {
        return Err(WasmError::internal(
            "SSA-IR has blocks but block-entry cache rows",
        ));
    }

    if !program.block_entry_cache_requirements.is_empty()
        && program.blocks.len() != program.block_entry_cache_requirements.len()
    {
        return Err(WasmError::internal(
            "SSA-IR block-entry cache-requirement row vector desynced from blocks",
        ));
    }

    // The lane row is parallel 1:1 with the cached-slot row per block; the machine
    // reader indexes them together, so a length divergence is a hard error.
    if program.block_entry_cached_cells.len() == program.block_entry_cache_requirements.len() {
        for (slots, lanes) in program
            .block_entry_cached_cells
            .iter()
            .zip(program.block_entry_cache_requirements.iter())
        {
            if slots.len() != lanes.len() {
                return Err(WasmError::internal(
                    "SSA-IR block-entry cache-requirement row length diverged from its cached-slot row",
                ));
            }
        }
    }

    for (index, block) in program.blocks.iter().enumerate() {
        validate_block_id(block, index).map_err(|e| located(e, index, "block"))?;
        validate_params(&block.params).map_err(|e| located(e, index, "params"))?;

        match &block.terminator {
            SsaTerminator::Goto(edge) => {
                validate_edge(program, edge).map_err(|e| located(e, index, "edge"))?
            }
            SsaTerminator::Branch {
                then_edge,
                else_edge,
                ..
            } => {
                validate_edge(program, then_edge).map_err(|e| located(e, index, "then edge"))?;
                validate_edge(program, else_edge).map_err(|e| located(e, index, "else edge"))?;
            }
            SsaTerminator::BrTable { entries, .. } => {
                if entries.is_empty() {
                    return Err(WasmError::invalid("SSA block br_table has no default edge"));
                }
                for edge in entries {
                    validate_edge(program, edge).map_err(|e| located(e, index, "edge"))?;
                }
            }
            SsaTerminator::Return { results } => {
                // Legacy prepared functions can carry only a frame result span.
                if !program.result_types.is_empty()
                    && results.map_or(0, |span| usize::from(span.count))
                        != program.result_types.len()
                {
                    return Err(WasmError::invalid("SSA block return result count mismatch"));
                }
            }
            SsaTerminator::ReturnScalar { result, results } => {
                let ty = match result {
                    SsaScalarResultLoc::Live { value, ty, .. } => {
                        if !program
                            .value_types
                            .get(value.0 as usize)
                            .is_some_and(|actual| actual.is_compatible_with(ty))
                        {
                            return Err(WasmError::invalid(
                                "SSA block return operand type mismatch",
                            ));
                        }
                        ty
                    }
                    SsaScalarResultLoc::Stack { ty, .. } => ty,
                };
                if results.count != 1
                    || program.result_types.len() != 1
                    || !ty.is_compatible_with(&program.result_types[0])
                {
                    return Err(WasmError::invalid("SSA block return result type mismatch"));
                }
            }
            SsaTerminator::TailCallDirect { .. }
            | SsaTerminator::TailCallIndirect { .. }
            | SsaTerminator::TailCallRef { .. }
            | SsaTerminator::TrapUnreachable
            | SsaTerminator::EhThrow { .. }
            | SsaTerminator::EhThrowRef { .. } => {}
        }
    }

    validate_value_dominance(program)?;
    if !program.value_types.is_empty() {
        validate_value_type_coverage(program)?;
        validate_cached_cell_slot_types(program)?;
    }

    Ok(())
}

fn validate_value_dominance(program: &SsaProgram) -> Result<(), WasmError> {
    if program.value_types.is_empty() {
        return Ok(());
    }
    let n = program.blocks.len();
    if n == 0 {
        return Ok(());
    }
    let mut preds = collections::vec![collections::Vec::<usize>::new(); n];
    for block in &program.blocks {
        let mut add = |edge: &SsaEdge| {
            if edge.target.as_usize() < n {
                preds[edge.target.as_usize()].push(block.id.as_usize());
            }
        };
        match &block.terminator {
            SsaTerminator::Goto(e) => add(e),
            SsaTerminator::Branch {
                then_edge,
                else_edge,
                ..
            } => {
                add(then_edge);
                add(else_edge);
            }
            SsaTerminator::BrTable { entries, .. } => {
                for e in entries {
                    add(e);
                }
            }
            _ => {}
        }
    }
    let entry = program.entry.as_usize();
    let mut reachable = collections::vec![false; n];
    let mut successors = collections::vec![collections::Vec::<usize>::new(); n];
    for (to, incoming) in preds.iter().enumerate() {
        for &from in incoming {
            successors[from].push(to);
        }
    }
    let mut work = collections::vec![entry];
    reachable[entry] = true;
    while let Some(from) = work.pop() {
        for &to in &successors[from] {
            if !reachable[to] {
                reachable[to] = true;
                work.push(to);
            }
        }
    }
    drop(successors);
    let mut visited = collections::vec![false; n];
    let mut dominates = |definition: usize, use_block: usize| {
        if !reachable[use_block] || !reachable[definition] {
            return false;
        }
        visited.fill(false);
        work.clear();
        visited[use_block] = true;
        work.push(use_block);
        while let Some(current) = work.pop() {
            if current == entry {
                return false;
            }
            for &previous in &preds[current] {
                if previous != definition && reachable[previous] && !visited[previous] {
                    visited[previous] = true;
                    work.push(previous);
                }
            }
        }
        true
    };
    let mut defs = collections::vec![None; program.value_types.len()];
    for (b, block) in program.blocks.iter().enumerate() {
        for &v in &block.params {
            if let Some(d) = defs.get_mut(v.0 as usize) {
                if d.is_some() {
                    return Err(WasmError::internal("SSA-IR value has multiple definitions"));
                }
                *d = Some((b, usize::MAX));
            }
        }
        for (i, inst) in block.ops.iter().enumerate() {
            if inst.result.is_some() {
                let v = inst.result;
                if let Some(d) = defs.get_mut(v.0 as usize) {
                    if d.is_some() {
                        return Err(WasmError::internal("SSA-IR value has multiple definitions"));
                    }
                    *d = Some((b, i));
                }
            }
        }
    }
    let mut check = |v: SsaValue, b: usize, i: usize| -> Result<(), WasmError> {
        let Some(Some((db, di))) = defs.get(v.0 as usize) else {
            return Err(WasmError::internal("SSA-IR use has no definition"));
        };
        if *db == b {
            if *di != usize::MAX && *di >= i {
                return Err(WasmError::internal(
                    "SSA-IR value is used before its definition",
                ));
            }
        } else if !dominates(*db, b) {
            return Err(WasmError::internal(
                "SSA-IR value is used outside its dominator region",
            ));
        }
        Ok(())
    };
    for (b, block) in program.blocks.iter().enumerate() {
        for (i, _) in block.ops.iter().enumerate() {
            match block.view(i, program) {
                SsaInstView::Value { op, result, args } => {
                    use crate::sir::primitive_op::PrimitiveOpKind as P;
                    match op {
                        P::I32Add | P::I32Sub | P::I32Mul | P::I64Add | P::I64Sub | P::I64Mul => {
                            let ty = if matches!(op, P::I32Add | P::I32Sub | P::I32Mul) {
                                Type::I32
                            } else {
                                Type::I64
                            };
                            if program.value_types.get(result.0 as usize) != Some(&ty) {
                                return Err(WasmError::invalid(
                                    "SSA block instruction integer result type mismatch",
                                ));
                            }
                            if args.iter().any(|arg| {
                                arg.as_value().is_some_and(|value| {
                                    program.value_types.get(value.0 as usize) != Some(&ty)
                                })
                            }) {
                                return Err(WasmError::invalid(
                                    "SSA block instruction integer operand type mismatch",
                                ));
                            }
                        }
                        P::I32Load { .. } | P::I32Store { .. } => {
                            // The Wasm address is an integer offset; native pointers are not offsets.
                            if let Some(address) = args.iter().next().and_then(|arg| arg.as_value())
                            {
                                if !matches!(
                                    program.value_types.get(address.0 as usize),
                                    Some(Type::I32 | Type::I64)
                                ) {
                                    return Err(WasmError::invalid(
                                        "SSA block instruction Wasm memory address type mismatch",
                                    ));
                                }
                            }
                        }
                        _ => {}
                    }
                    for a in args.iter() {
                        if let Some(v) = a.as_value() {
                            check(v, b, i)?;
                        }
                    }
                }
                SsaInstView::Adapter => {
                    let inst = block.ops[i];
                    use crate::middle::wasm_adapter::stack_op::{decode_stack, StackOp};
                    match decode_stack(inst) {
                        Some(
                            StackOp::Spill { src, .. }
                            | StackOp::CellSetSlot { src, .. }
                            | StackOp::CellSetCache { src, .. },
                        ) => check(src, b, i)?,
                        Some(
                            StackOp::Fill { .. }
                            | StackOp::CellGetSlot { .. }
                            | StackOp::CellGetCache { .. }
                            | StackOp::CellEnsureCache { .. }
                            | StackOp::CellReserveCache { .. }
                            | StackOp::CellDropCache { .. },
                        ) => {}
                        None => {
                            return Err(WasmError::invalid(
                                "SSA block instruction has invalid adapter operands",
                            ))
                        }
                    }
                }
                SsaInstView::Call(call) => {
                    let args = match call {
                        super::ir::SsaCallOp::CallDirect { args, .. }
                        | super::ir::SsaCallOp::CallIndirect { args, .. }
                        | super::ir::SsaCallOp::CallRef { args, .. } => args,
                    };
                    let result_types = match call {
                        super::ir::SsaCallOp::CallDirect { result_types, .. }
                        | super::ir::SsaCallOp::CallIndirect { result_types, .. }
                        | super::ir::SsaCallOp::CallRef { result_types, .. } => result_types,
                    };
                    let total = usize::from(args.total_params);
                    let prefix = usize::from(args.stack_prefix_count);
                    if args.param_types.len() != total || prefix + args.live_suffix.len() != total {
                        return Err(WasmError::invalid(
                            "SSA block instruction call argument count mismatch",
                        ));
                    }
                    let result = block.ops[i].result;
                    if result.is_some()
                        && (result_types.len() != 1
                            || !program
                                .value_types
                                .get(result.0 as usize)
                                .is_some_and(|ty| result_types[0].is_compatible_with(ty)))
                    {
                        return Err(WasmError::invalid(
                            "SSA block instruction call result type mismatch",
                        ));
                    }
                    for (index, arg) in (prefix..).zip(&args.live_suffix) {
                        if usize::from(arg.param_index) != index
                            || !arg.ty.is_compatible_with(&args.param_types[index])
                        {
                            return Err(WasmError::invalid(
                                "SSA block instruction call argument signature mismatch",
                            ));
                        }
                        check(arg.value, b, i)?;
                        if program.value_types.get(arg.value.0 as usize) != Some(&arg.ty) {
                            return Err(WasmError::internal("SSA-IR call argument type mismatch"));
                        }
                    }
                    let mut check_loc =
                        |loc: &super::ir::SsaCallOperandLoc| -> Result<(), WasmError> {
                            if let super::ir::SsaCallOperandLoc::Live { value, ty, .. } = loc {
                                check(*value, b, i)?;
                                if program.value_types.get(value.0 as usize) != Some(ty) {
                                    return Err(WasmError::internal(
                                        "SSA-IR call operand type mismatch",
                                    ));
                                }
                            }
                            Ok(())
                        };
                    match call {
                        super::ir::SsaCallOp::CallIndirect { index, .. } => check_loc(index)?,
                        super::ir::SsaCallOp::CallRef { callee_ref, .. } => check_loc(callee_ref)?,
                        _ => {}
                    }
                }
            }
        }
        match &block.terminator {
            SsaTerminator::Goto(edge) => {
                for binding in &edge.bindings {
                    check(binding.value, b, block.ops.len())?;
                }
            }
            SsaTerminator::Branch {
                cond,
                then_edge,
                else_edge,
            } => {
                check(*cond, b, block.ops.len())?;
                for edge in [then_edge, else_edge] {
                    for binding in &edge.bindings {
                        check(binding.value, b, block.ops.len())?;
                    }
                }
            }
            SsaTerminator::BrTable { index, entries } => {
                check(*index, b, block.ops.len())?;
                for edge in entries {
                    for binding in &edge.bindings {
                        check(binding.value, b, block.ops.len())?;
                    }
                }
            }
            SsaTerminator::ReturnScalar {
                result: SsaScalarResultLoc::Live { value, .. },
                ..
            } => check(*value, b, block.ops.len())?,
            _ => {}
        }
    }
    Ok(())
}

fn validate_value_type_coverage(program: &SsaProgram) -> Result<(), WasmError> {
    let type_count = program.value_types.len();
    let check = |value: SsaValue| -> Result<(), WasmError> {
        if value.0 as usize >= type_count {
            return Err(WasmError::internal(
                "SSA-IR value is out of range for value_types table",
            ));
        }
        Ok(())
    };

    for block in &program.blocks {
        for param in &block.params {
            check(*param)?;
        }
        for inst_idx in 0..block.ops.len() {
            match block.view(inst_idx, program) {
                SsaInstView::Value { result, args, .. } => {
                    for arg in args.iter() {
                        if let Some(value) = arg.as_value() {
                            check(value)?;
                        }
                    }
                    if result.is_some() {
                        check(result)?;
                    }
                }
                SsaInstView::Adapter => {
                    let inst = block.ops[inst_idx];
                    match crate::middle::wasm_adapter::stack_op::decode_stack(inst)
                        .expect("adapter view decodes")
                    {
                        crate::middle::wasm_adapter::stack_op::StackOp::Fill { dst, .. }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellGetSlot {
                            dst, ..
                        }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellGetCache {
                            dst,
                            ..
                        } => check(dst)?,
                        crate::middle::wasm_adapter::stack_op::StackOp::Spill { src, .. }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellSetSlot {
                            src, ..
                        }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellSetCache {
                            src,
                            ..
                        } => check(src)?,
                        crate::middle::wasm_adapter::stack_op::StackOp::CellEnsureCache {
                            ..
                        }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellReserveCache {
                            ..
                        }
                        | crate::middle::wasm_adapter::stack_op::StackOp::CellDropCache {
                            ..
                        } => {}
                    }
                }
                SsaInstView::Call(_) => {
                    let inst = &block.ops[inst_idx];
                    if inst.result.is_some() {
                        check(inst.result)?;
                    }
                }
            }
        }
        match &block.terminator {
            SsaTerminator::Goto(edge) => validate_edge_values(edge, &check)?,
            SsaTerminator::Branch {
                cond,
                then_edge,
                else_edge,
            } => {
                check(*cond)?;
                validate_edge_values(then_edge, &check)?;
                validate_edge_values(else_edge, &check)?;
            }
            SsaTerminator::BrTable { index, entries } => {
                check(*index)?;
                for edge in entries {
                    validate_edge_values(edge, &check)?;
                }
            }
            SsaTerminator::Return { .. }
            | SsaTerminator::TailCallDirect { .. }
            | SsaTerminator::TailCallIndirect { .. }
            | SsaTerminator::TailCallRef { .. }
            | SsaTerminator::TrapUnreachable
            | SsaTerminator::EhThrow { .. }
            | SsaTerminator::EhThrowRef { .. } => {}
            SsaTerminator::ReturnScalar { result, .. } => {
                validate_scalar_result_value(result, &check)?
            }
        }
    }
    Ok(())
}

fn validate_scalar_result_value(
    result: &SsaScalarResultLoc,
    check: &dyn Fn(SsaValue) -> Result<(), WasmError>,
) -> Result<(), WasmError> {
    if let SsaScalarResultLoc::Live { value, .. } = result {
        check(*value)?;
    }
    Ok(())
}

fn validate_edge_values(
    edge: &SsaEdge,
    check: &dyn Fn(SsaValue) -> Result<(), WasmError>,
) -> Result<(), WasmError> {
    for binding in &edge.bindings {
        check(binding.param)?;
        check(binding.value)?;
    }
    Ok(())
}

fn validate_cached_cell_slot_types(program: &SsaProgram) -> Result<(), WasmError> {
    let mut cached_slot_types = BTreeMap::<FrameSlot, Type>::new();
    for block in &program.blocks {
        for inst in &block.ops {
            match inst.op {
                crate::middle::wasm_adapter::stack_op::CELL_GET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let dst = inst.result;
                    if let Some(ty) = program.value_types.get(dst.0 as usize).copied() {
                        cached_slot_types.entry(slot).or_insert(ty);
                    }
                }
                crate::middle::wasm_adapter::stack_op::CELL_SET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let src = inst.args[0]
                        .as_value()
                        .expect("CellSetCache src must be a value");
                    if let Some(ty) = program.value_types.get(src.0 as usize).copied() {
                        cached_slot_types.entry(slot).or_insert(ty);
                    }
                }
                _ => {}
            }
        }
    }

    for (block_idx, block) in program.blocks.iter().enumerate() {
        for (op_idx, inst) in block.ops.iter().enumerate() {
            match inst.op {
                crate::middle::wasm_adapter::stack_op::CELL_GET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let dst = inst.result;
                    validate_cached_slot_value_type(
                        program,
                        &cached_slot_types,
                        slot,
                        dst,
                        block_idx,
                        op_idx,
                        "CellGetCache dst",
                    )?;
                }
                crate::middle::wasm_adapter::stack_op::CELL_SET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let src = inst.args[0]
                        .as_value()
                        .expect("CellSetCache src must be a value");
                    validate_cached_slot_value_type(
                        program,
                        &cached_slot_types,
                        slot,
                        src,
                        block_idx,
                        op_idx,
                        "CellSetCache src",
                    )?;
                }
                _ => {}
            }
        }
    }

    Ok(())
}

fn validate_cached_slot_value_type(
    program: &SsaProgram,
    cached_slot_types: &BTreeMap<FrameSlot, Type>,
    slot: FrameSlot,
    value: SsaValue,
    _block_idx: usize,
    _op_idx: usize,
    role: &str,
) -> Result<(), WasmError> {
    let Some(cached_ty) = cached_slot_types.get(&slot).copied() else {
        return Ok(());
    };
    let Some(value_ty) = program.value_types.get(value.0 as usize).copied() else {
        return Err(WasmError::internal(
            "SSA-IR cached local value is out of range for value_types table",
        ));
    };
    if !cached_slot_value_type_matches(role, value_ty, cached_ty) {
        return Err(WasmError::internal(
            "cached local slot uses incompatible value type",
        ));
    }
    Ok(())
}

fn cached_slot_value_type_matches(role: &str, value_ty: Type, cached_ty: Type) -> bool {
    if matches!((value_ty, cached_ty), (Type::Ref(_), Type::Ref(_))) {
        return true;
    }
    match role {
        "CellSetCache src" => value_ty.is_compatible_with(&cached_ty),
        "CellGetCache dst" => cached_ty.is_compatible_with(&value_ty),
        _ => value_ty == cached_ty,
    }
}

fn validate_block_id(block: &SsaBlock, index: usize) -> Result<(), WasmError> {
    if block.id.as_usize() != index {
        return Err(WasmError::internal("SSA-IR block has mismatched id"));
    }
    Ok(())
}

fn validate_params(params: &[SsaValue]) -> Result<(), WasmError> {
    for (index, value) in params.iter().enumerate() {
        if params[..index].contains(value) {
            return Err(WasmError::internal("SSA-IR block contains duplicate param"));
        }
    }
    Ok(())
}

fn validate_edge(program: &SsaProgram, edge: &SsaEdge) -> Result<(), WasmError> {
    let Some(target) = program.blocks.get(edge.target.as_usize()) else {
        return Err(WasmError::internal(
            "SSA-IR block has edge to out-of-range target",
        ));
    };

    let mut seen_params = collections::Vec::with_capacity(edge.bindings.len());
    for binding in &edge.bindings {
        validate_binding(program, binding, target)?;
        if seen_params.contains(&binding.param) {
            return Err(WasmError::internal(
                "SSA-IR edge binds target param more than once",
            ));
        }
        seen_params.push(binding.param);
    }

    if edge.bindings.len() != target.params.len() {
        return Err(WasmError::internal(
            "SSA-IR edge binding count does not match target params",
        ));
    }

    for param in &target.params {
        if !seen_params.contains(param) {
            return Err(WasmError::internal(
                "SSA-IR edge does not bind target param",
            ));
        }
    }

    Ok(())
}

fn validate_binding(
    program: &SsaProgram,
    binding: &SsaBinding,
    target: &SsaBlock,
) -> Result<(), WasmError> {
    if !target.params.contains(&binding.param) {
        return Err(WasmError::internal(
            "SSA-IR edge binds unknown target param",
        ));
    }
    if !program.value_types.is_empty() {
        let param_ty = program.value_types.get(binding.param.0 as usize).copied();
        let value_ty = program.value_types.get(binding.value.0 as usize).copied();
        if let (Some(param_ty), Some(value_ty)) = (param_ty, value_ty) {
            if param_ty != value_ty {
                return Err(WasmError::internal(
                    "SSA-IR edge binds target param from value with mismatched type",
                ));
            }
        }
    }
    Ok(())
}
