//! Structural validation for prepared SSA-IR.

use crate::collections;

use super::core::Type;
use crate::error::WasmError;

use super::ir::Program;
use super::ir::{
    SsaBinding, SsaBlock, SsaEdge, SsaInst, SsaInstView, SsaOp, SsaScalarResultLoc, SsaTerminator,
    SsaValue,
};

pub fn validate_program(program: &Program) -> Result<(), WasmError> {
    validate_impl(program, true, |_| {
        Err(WasmError::invalid(
            "SSA block instruction requires an adapter",
        ))
    })
}

pub(crate) fn validate_with_adapter(
    program: &Program,
    adapter_input: impl Fn(SsaInst) -> Result<Option<SsaValue>, WasmError>,
) -> Result<(), WasmError> {
    validate_impl(program, false, adapter_input)
}

fn validate_impl(
    program: &Program,
    strict: bool,
    adapter_input: impl Fn(SsaInst) -> Result<Option<SsaValue>, WasmError>,
) -> Result<(), WasmError> {
    for (block_index, block) in program.blocks.iter().enumerate() {
        for (index, &inst) in block.ops.iter().enumerate() {
            let at =
                |message| WasmError::invalid(message).at(block_index, "instruction", Some(index));
            if inst.op == SsaOp::CALL {
                if usize::from(inst.meta) >= program.call_ops.len() {
                    return Err(at("SSA call index is out of range"));
                }
                continue;
            }
            let Some(pool) = inst.op.as_primitive_idx() else {
                adapter_input(inst).map_err(|e| e.at(block_index, "instruction", Some(index)))?;
                continue;
            };
            let op = program
                .primitive_pool
                .get(pool as usize)
                .ok_or_else(|| at("SSA primitive index is out of range"))?;
            let (inputs, outputs) = crate::sir::primitive_op::stack_effect(op);
            if strict && !matches!(op, crate::sir::primitive_op::PrimitiveOpKind::Atomic { .. }) {
                let has_expected_inputs = inst
                    .args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| arg.is_none() == (i >= inputs));
                if !has_expected_inputs || inst.result.is_some() != (outputs != 0) {
                    return Err(at("SSA primitive operand or result count mismatch"));
                }
            }
            let extra_count = inputs.saturating_sub(2);
            let extra = if extra_count == 0 {
                &[][..]
            } else {
                let start = usize::from(inst.meta);
                block
                    .extra_args
                    .get(start..start + extra_count)
                    .ok_or_else(|| at("SSA extra operand range is out of bounds"))?
            };
            for operand in inst.args.iter().chain(extra) {
                if let super::ir::DecodedOperand::Const(index) = operand.decode() {
                    if index as usize >= program.const_pool.len() {
                        return Err(at("SSA constant index is out of range"));
                    }
                }
            }
        }
    }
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

    for (index, block) in program.blocks.iter().enumerate() {
        validate_block_id(block, index).map_err(|e| e.at(index, "block", None))?;
        validate_params(&block.params).map_err(|e| e.at(index, "params", None))?;

        match &block.terminator {
            SsaTerminator::Goto(edge) => {
                validate_edge(program, edge).map_err(|e| e.at(index, "edge", None))?
            }
            SsaTerminator::Branch {
                cond,
                then_edge,
                else_edge,
            } => {
                if !program.value_types.is_empty()
                    && program.value_types.get(cond.0 as usize) != Some(&Type::I32)
                {
                    return Err(WasmError::invalid("SSA branch condition must be i32").at(
                        index,
                        "terminator",
                        None,
                    ));
                }
                validate_edge(program, then_edge).map_err(|e| e.at(index, "then edge", None))?;
                validate_edge(program, else_edge).map_err(|e| e.at(index, "else edge", None))?;
            }
            SsaTerminator::BrTable {
                index: selector,
                entries,
            } => {
                if !program.value_types.is_empty()
                    && program.value_types.get(selector.0 as usize) != Some(&Type::I32)
                {
                    return Err(WasmError::invalid("SSA br_table selector must be i32").at(
                        index,
                        "terminator",
                        None,
                    ));
                }
                if entries.is_empty() {
                    return Err(
                        WasmError::invalid("SSA block br_table has no default edge").at(
                            index,
                            "terminator",
                            None,
                        ),
                    );
                }
                for (edge_index, edge) in entries.iter().enumerate() {
                    validate_edge(program, edge)
                        .map_err(|e| e.at(index, "edge", Some(edge_index)))?;
                }
            }
            SsaTerminator::Return { results } => {
                // Legacy prepared functions can carry only a frame result span.
                if !program.result_types.is_empty()
                    && results.map_or(0, |span| usize::from(span.count))
                        != program.result_types.len()
                {
                    return Err(
                        WasmError::invalid("SSA block return result count mismatch").at(
                            index,
                            "terminator",
                            None,
                        ),
                    );
                }
            }
            SsaTerminator::ReturnScalar { result, results } => {
                let ty = match result {
                    SsaScalarResultLoc::Live { value, ty, .. } => {
                        // Decoded Wasm has already checked reference subtyping against
                        // the module type context, which is not stored in shared SSA.
                        if !program
                            .value_types
                            .get(value.0 as usize)
                            .is_some_and(|actual| {
                                actual.is_compatible_with(ty)
                                    || (!strict && actual.is_ref() && ty.is_ref())
                            })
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
                    return Err(
                        WasmError::invalid("SSA block return result type mismatch").at(
                            index,
                            "terminator",
                            None,
                        ),
                    );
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

    if strict || !program.value_types.is_empty() {
        validate_value_dominance(program, &adapter_input)?;
        validate_value_type_coverage(program)?;
    }

    Ok(())
}

fn validate_value_dominance(
    program: &Program,
    adapter_input: &impl Fn(SsaInst) -> Result<Option<SsaValue>, WasmError>,
) -> Result<(), WasmError> {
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
            (|| -> Result<(), WasmError> {
                match block.view(i, program) {
                    SsaInstView::Value { op, result, args } => {
                        use crate::sir::primitive_op::PrimitiveOpKind as P;
                        match op {
                            P::I32Add
                            | P::I32Sub
                            | P::I32Mul
                            | P::I64Add
                            | P::I64Sub
                            | P::I64Mul => {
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
                            P::NativeLoadI8S { .. }
                            | P::NativeLoadI8U { .. }
                            | P::NativeLoadI16S { .. }
                            | P::NativeLoadI16U { .. }
                            | P::NativeLoadI32 { .. }
                            | P::NativeLoadI64 { .. }
                            | P::NativeLoadF32 { .. }
                            | P::NativeLoadF64 { .. }
                            | P::NativeLoadPtr { .. }
                            | P::NativeLoadV128 { .. }
                            | P::NativeLoadLaneV128 { .. }
                            | P::NativeStoreI8 { .. }
                            | P::NativeStoreI16 { .. }
                            | P::NativeStoreI32 { .. }
                            | P::NativeStoreI64 { .. }
                            | P::NativeStoreF32 { .. }
                            | P::NativeStoreF64 { .. }
                            | P::NativeStorePtr { .. }
                            | P::NativeStoreV128 { .. }
                            | P::NativeStoreLaneV128 { .. } => {
                                use super::core::AddressSpace;
                                let is_native_ptr = |ty: Option<&Type>| {
                                    matches!(
                                        ty,
                                        Some(Type::Ptr {
                                            address_space: AddressSpace::Native,
                                            bits: 32 | 64
                                        })
                                    )
                                };
                                let mut operands = args.iter();
                                let address = operands
                                    .next()
                                    .and_then(|a| a.as_value())
                                    .and_then(|v| program.value_types.get(v.0 as usize));
                                if !is_native_ptr(address) {
                                    return Err(WasmError::invalid(
                                        "SSA block instruction native memory requires a native pointer",
                                    ));
                                }
                                let expected_ty = match op {
                                    P::NativeLoadI8S { .. }
                                    | P::NativeLoadI8U { .. }
                                    | P::NativeLoadI16S { .. }
                                    | P::NativeLoadI16U { .. }
                                    | P::NativeLoadI32 { .. }
                                    | P::NativeStoreI8 { .. }
                                    | P::NativeStoreI16 { .. }
                                    | P::NativeStoreI32 { .. } => Some(Type::I32),
                                    P::NativeLoadI64 { .. } | P::NativeStoreI64 { .. } => {
                                        Some(Type::I64)
                                    }
                                    P::NativeLoadF32 { .. } | P::NativeStoreF32 { .. } => {
                                        Some(Type::F32)
                                    }
                                    P::NativeLoadF64 { .. } | P::NativeStoreF64 { .. } => {
                                        Some(Type::F64)
                                    }
                                    P::NativeLoadV128 { .. }
                                    | P::NativeLoadLaneV128 { .. }
                                    | P::NativeStoreV128 { .. }
                                    | P::NativeStoreLaneV128 { .. } => Some(Type::V128),
                                    P::NativeLoadPtr { .. } | P::NativeStorePtr { .. } => None,
                                    _ => unreachable!(),
                                };
                                let is_load = matches!(
                                    op,
                                    P::NativeLoadI8S { .. }
                                        | P::NativeLoadI8U { .. }
                                        | P::NativeLoadI16S { .. }
                                        | P::NativeLoadI16U { .. }
                                        | P::NativeLoadI32 { .. }
                                        | P::NativeLoadI64 { .. }
                                        | P::NativeLoadF32 { .. }
                                        | P::NativeLoadF64 { .. }
                                        | P::NativeLoadPtr { .. }
                                        | P::NativeLoadV128 { .. }
                                        | P::NativeLoadLaneV128 { .. }
                                );
                                if is_load {
                                    let res_ty = program.value_types.get(result.0 as usize);
                                    let ok = match expected_ty {
                                        Some(t) => res_ty == Some(&t),
                                        None => is_native_ptr(res_ty),
                                    };
                                    if !ok {
                                        return Err(WasmError::invalid(
                                            "SSA block instruction native load result type mismatch",
                                        ));
                                    }
                                    if matches!(op, P::NativeLoadLaneV128 { .. }) {
                                        let vec_ty = operands
                                            .next()
                                            .and_then(|a| a.as_value())
                                            .and_then(|v| program.value_types.get(v.0 as usize));
                                        if vec_ty != Some(&Type::V128) {
                                            return Err(WasmError::invalid(
                                                "SSA block instruction native load lane requires v128 vector",
                                            ));
                                        }
                                    }
                                } else {
                                    let val_ty = operands
                                        .next()
                                        .and_then(|a| a.as_value())
                                        .and_then(|v| program.value_types.get(v.0 as usize));
                                    let ok = match expected_ty {
                                        Some(t) => val_ty == Some(&t),
                                        None => is_native_ptr(val_ty),
                                    };
                                    if result.is_some() || !ok {
                                        return Err(WasmError::invalid(
                                            "SSA block instruction native store operand type mismatch",
                                        ));
                                    }
                                }
                            }
                            P::NativeFrameAddr { .. } | P::NativeExternGlobalAddr { .. } => {
                                if !matches!(
                                    program.value_types.get(result.0 as usize),
                                    Some(Type::Ptr {
                                        address_space: super::core::AddressSpace::Native,
                                        bits: 32 | 64
                                    })
                                ) {
                                    return Err(WasmError::invalid(
                                        "SSA block instruction native address must produce native pointer",
                                    ));
                                }
                            }
                            P::NativeMemcpy { .. } => {
                                let is_native_ptr = |ty: Option<&Type>| {
                                    matches!(
                                        ty,
                                        Some(Type::Ptr {
                                            address_space: super::core::AddressSpace::Native,
                                            bits: 32 | 64
                                        })
                                    )
                                };
                                let mut operands = args.iter();
                                let dst = operands
                                    .next()
                                    .and_then(|a| a.as_value())
                                    .and_then(|v| program.value_types.get(v.0 as usize));
                                let src = operands
                                    .next()
                                    .and_then(|a| a.as_value())
                                    .and_then(|v| program.value_types.get(v.0 as usize));
                                if result.is_some() || !is_native_ptr(dst) || !is_native_ptr(src) {
                                    return Err(WasmError::invalid(
                                        "SSA block instruction native memcpy requires native pointers",
                                    ));
                                }
                            }
                            P::I32Load { memidx, .. } | P::I32Store { memidx, .. } => {
                                // The Wasm address is an integer offset; native pointers are not offsets.
                                if let Some(address) =
                                    args.iter().next().and_then(|arg| arg.as_value())
                                {
                                    let address_ty = program.value_types.get(address.0 as usize);
                                    if !matches!(address_ty, Some(Type::I32 | Type::I64))
                                        && !matches!(address_ty, Some(Type::Ptr { address_space: super::core::AddressSpace::WasmMemory(memory), bits: 32 | 64 }) if memory == memidx)
                                    {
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
                        if let Some(value) = adapter_input(block.ops[i])? {
                            check(value, b, i)?;
                        }
                    }
                    SsaInstView::Call(call) => {
                        let args = match call {
                            super::ir::SsaCallOp::CallDirect { args, .. }
                            | super::ir::SsaCallOp::CallIndirect { args, .. }
                            | super::ir::SsaCallOp::CallRef { args, .. }
                            | super::ir::SsaCallOp::CallC { args, .. }
                            | super::ir::SsaCallOp::CallCIndirect { args, .. } => args,
                        };
                        let (results, result_types) = match call {
                            super::ir::SsaCallOp::CallDirect {
                                results,
                                result_types,
                                ..
                            }
                            | super::ir::SsaCallOp::CallIndirect {
                                results,
                                result_types,
                                ..
                            }
                            | super::ir::SsaCallOp::CallRef {
                                results,
                                result_types,
                                ..
                            }
                            | super::ir::SsaCallOp::CallC {
                                results,
                                result_types,
                                ..
                            }
                            | super::ir::SsaCallOp::CallCIndirect {
                                results,
                                result_types,
                                ..
                            } => (results, result_types),
                        };
                        if usize::from(results.count) != result_types.len() {
                            return Err(WasmError::invalid(
                                "SSA call result span does not match signature",
                            ));
                        }
                        let total = usize::from(args.total_params);
                        let prefix = usize::from(args.stack_prefix_count);
                        if args.param_types.len() != total
                            || prefix + args.live_suffix.len() != total
                        {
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
                                return Err(WasmError::internal(
                                    "SSA-IR call argument type mismatch",
                                ));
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
                            super::ir::SsaCallOp::CallRef { callee_ref, .. } => {
                                check_loc(callee_ref)?
                            }
                            super::ir::SsaCallOp::CallC { abi, .. } => {
                                if let Some(sret) = abi.sret_dst {
                                    check(sret, b, i)?;
                                    if !matches!(
                                        program.value_types.get(sret.0 as usize),
                                        Some(Type::Ptr {
                                            address_space: super::core::AddressSpace::Native,
                                            bits: 32 | 64
                                        })
                                    ) {
                                        return Err(WasmError::invalid(
                                            "SSA CallC sret destination must be a native pointer",
                                        ));
                                    }
                                }
                            }
                            super::ir::SsaCallOp::CallCIndirect {
                                callee_ptr, abi, ..
                            } => {
                                check_loc(callee_ptr)?;
                                if let super::ir::SsaCallOperandLoc::Live { ty, .. } = callee_ptr {
                                    if !matches!(
                                        ty,
                                        Type::Ptr {
                                            address_space: super::core::AddressSpace::Native,
                                            bits: 32 | 64
                                        }
                                    ) {
                                        return Err(WasmError::invalid(
                                            "SSA CallCIndirect callee must be a native pointer",
                                        ));
                                    }
                                }
                                if let Some(sret) = abi.sret_dst {
                                    check(sret, b, i)?;
                                    if !matches!(
                                        program.value_types.get(sret.0 as usize),
                                        Some(Type::Ptr {
                                            address_space: super::core::AddressSpace::Native,
                                            bits: 32 | 64
                                        })
                                    ) {
                                        return Err(WasmError::invalid(
                                            "SSA CallCIndirect sret destination must be a native pointer",
                                        ));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ok(())
            })()
            .map_err(|e| e.at(b, "instruction", Some(i)))?;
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

fn validate_value_type_coverage(program: &Program) -> Result<(), WasmError> {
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
                    let result = block.ops[inst_idx].result;
                    if result.is_some() {
                        check(result)?;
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

fn validate_edge(program: &Program, edge: &SsaEdge) -> Result<(), WasmError> {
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
    program: &Program,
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
