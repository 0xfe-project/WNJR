//! Consuming boundary from runtime Wasm decode to the common Wasm SSA adapter.
use super::{common as local_common, primitive_op, semantic_ir as decoded};
use crate::value_type as local;
use codegen_core::{
    sir::{common, semantic_ir as shared},
    value_type as ty,
};

pub(super) fn ref_type(ty: local::RefType) -> ty::RefType {
    use local::AbstractHeapType as L;
    use ty::AbstractHeapType as S;
    let heap_type = match ty.heap_type {
        local::HeapType::Concrete(index) => ty::HeapType::Concrete(index),
        local::HeapType::Abstract(kind) => ty::HeapType::Abstract(match kind {
            L::Func => S::Func,
            L::NoFunc => S::NoFunc,
            L::Extern => S::Extern,
            L::NoExtern => S::NoExtern,
            L::Exn => S::Exn,
            L::NoExn => S::NoExn,
            L::Any => S::Any,
            L::Eq => S::Eq,
            L::I31 => S::I31,
            L::Struct => S::Struct,
            L::Array => S::Array,
            L::None => S::None,
        }),
    };
    ty::RefType::new(ty.nullable, heap_type)
}

pub(crate) fn value_type(ty: local::ValueType) -> ty::ValueType {
    use local::ValueType as L;
    use ty::ValueType as S;
    match ty {
        L::I32 => S::I32,
        L::I64 => S::I64,
        L::F32 => S::F32,
        L::F64 => S::F64,
        L::V128 => S::V128,
        L::Unknown => S::Unknown,
        L::Ref(ty) => S::Ref(ref_type(ty)),
    }
}

fn shared_target(t: local_common::SemanticTarget) -> common::SemanticTarget {
    common::SemanticTarget::new(t.index().as_usize())
}

fn catch(c: decoded::SemanticCatchClause) -> shared::SemanticCatchClause {
    shared::SemanticCatchClause {
        tag_idx: c.tag_idx,
        payload_arity: c.payload_arity,
        forwards_exn: c.forwards_exn,
        stack_drop: c.stack_drop,
        target: shared_target(c.target),
    }
}

pub(crate) fn into_shared(program: decoded::SemanticProgram) -> shared::SemanticProgram {
    use decoded::SemanticOpKind as Local;
    use shared::SemanticOpKind as Shared;
    let ops = program
        .ops
        .into_iter()
        .map(|op| shared::SemanticOp {
            kind: match op.kind {
                Local::Primitive(op) => Shared::Primitive(primitive_op::into_shared(op)),
                Local::LocalGet { idx } => Shared::LocalGet { idx },
                Local::LocalSet { idx } => Shared::LocalSet { idx },
                Local::LocalTee { idx } => Shared::LocalTee { idx },
                Local::Block { params, results } => Shared::Block { params, results },
                Local::Loop { params, results } => Shared::Loop { params, results },
                Local::If {
                    params,
                    results,
                    else_target,
                } => Shared::If {
                    params,
                    results,
                    else_target: shared_target(else_target),
                },
                Local::Else { end_target } => Shared::Else {
                    end_target: shared_target(end_target),
                },
                Local::End => Shared::End,
                Local::Br {
                    stack_drop,
                    arity,
                    target,
                } => Shared::Br {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                },
                Local::BrIf {
                    stack_drop,
                    arity,
                    target,
                } => Shared::BrIf {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                },
                Local::BrOnNull {
                    stack_drop,
                    arity,
                    target,
                    ref_type,
                } => Shared::BrOnNull {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                    ref_type: value_type(ref_type),
                },
                Local::BrOnNonNull {
                    stack_drop,
                    arity,
                    target,
                    ref_type,
                } => Shared::BrOnNonNull {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                    ref_type: value_type(ref_type),
                },
                Local::BrOnCast {
                    stack_drop,
                    arity,
                    target,
                    fail_type,
                    cast_type,
                } => Shared::BrOnCast {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                    fail_type: value_type(fail_type),
                    cast_type: value_type(cast_type),
                },
                Local::BrOnCastFail {
                    stack_drop,
                    arity,
                    target,
                    fail_type,
                    cast_type,
                } => Shared::BrOnCastFail {
                    stack_drop,
                    arity,
                    target: shared_target(target),
                    fail_type: value_type(fail_type),
                    cast_type: value_type(cast_type),
                },
                Local::BrTable { entries } => Shared::BrTable {
                    entries: entries
                        .into_iter()
                        .map(|e| common::BrTableEntry {
                            target: shared_target(e.target),
                            stack_drop: e.stack_drop,
                            arity: e.arity,
                        })
                        .collect(),
                },
                Local::CallDirect {
                    callee,
                    params,
                    results,
                } => Shared::CallDirect {
                    callee,
                    params,
                    results,
                },
                Local::CallIndirect {
                    type_idx,
                    table_idx,
                    index64,
                    params,
                    results,
                } => Shared::CallIndirect {
                    type_idx,
                    table_idx,
                    index64,
                    params,
                    results,
                },
                Local::CallRef {
                    type_idx,
                    params,
                    results,
                } => Shared::CallRef {
                    type_idx,
                    params,
                    results,
                },
                Local::ReturnCallDirect {
                    callee,
                    params,
                    results,
                } => Shared::ReturnCallDirect {
                    callee,
                    params,
                    results,
                },
                Local::ReturnCallIndirect {
                    type_idx,
                    table_idx,
                    index64,
                    params,
                    results,
                } => Shared::ReturnCallIndirect {
                    type_idx,
                    table_idx,
                    index64,
                    params,
                    results,
                },
                Local::ReturnCallRef {
                    type_idx,
                    params,
                    results,
                } => Shared::ReturnCallRef {
                    type_idx,
                    params,
                    results,
                },
                Local::ReturnVoid => Shared::ReturnVoid,
                Local::ReturnOne => Shared::ReturnOne,
                Local::Return { arity } => Shared::Return { arity },
                Local::TryTable {
                    params,
                    results,
                    catches,
                } => Shared::TryTable {
                    params,
                    results,
                    catches: catches.into_iter().map(catch).collect(),
                },
                Local::Throw { tag_idx, arity } => Shared::Throw { tag_idx, arity },
                Local::AllocExnRef { tag_idx, arity } => Shared::AllocExnRef { tag_idx, arity },
                Local::ThrowRef => Shared::ThrowRef,
            },
        })
        .collect();
    shared::SemanticProgram {
        params: program.params,
        results: program.results,
        local_count: program.local_count,
        max_stack_height: program.max_stack_height,
        ops,
        local_types: program.local_types.into_iter().map(value_type).collect(),
        result_types: program.result_types.into_iter().map(value_type).collect(),
        op_result_types: program
            .op_result_types
            .into_iter()
            .map(|(i, types)| (i, types.into_iter().map(value_type).collect()))
            .collect(),
        try_scopes: program
            .try_scopes
            .into_iter()
            .map(|s| shared::SemanticTryScope {
                try_op: s.try_op,
                start: s.start,
                end: s.end,
                catches: s.catches.into_iter().map(catch).collect(),
            })
            .collect(),
    }
}
