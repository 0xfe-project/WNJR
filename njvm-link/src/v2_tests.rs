//! NJVM v2 Wasm32 backend tests: CallC lowering, SIMD128 encoding, and Wasm32 target guards.

use alloc::boxed::Box;
use crate::call_c::CallCLowerError;
use crate::collections::vec;
use crate::encode::{encode, EncodeError};
use crate::erase::EraseErrorKind;
use crate::{
    emit, verify_wasm32_module, AbiField, AbiStructId, AbiStructLayout, AbiType, CallCSig,
    ConstVal, ElementSegment, Expr, ExternFunc, FunctionBuilder, FunctionType,
    Global, GlobalType, InitExpr, MemType, MemoryType, Module, ModuleBuilder, Op, SegmentMode,
    SimdBinaryOp, SimdLaneShape, SimdLoadKind, SimdShiftOp, SimdTernaryOp, SimdUnaryOp,
    TableType, TargetKind, TargetLayout, Type, VerifyErrorKind,
};
use wasmparser::{Parser, Payload, Validator};
use wnjr_core::{Config, Engine, RuntimeWorld, Value};

fn validate_wasm(bytes: &[u8]) {
    let mut v = Validator::new();
    v.validate_all(bytes).expect("wasmparser validation failed");
}

fn collect_func_imports(bytes: &[u8]) -> alloc::vec::Vec<(alloc::string::String, alloc::string::String)> {
    let mut out = alloc::vec::Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        if let Payload::ImportSection(reader) = payload.expect("parse") {
            for group in reader {
                match group.expect("import group") {
                    wasmparser::Imports::Single(_, imp) => {
                        if matches!(imp.ty, wasmparser::TypeRef::Func(_)) {
                            out.push((imp.module.into(), imp.name.into()));
                        }
                    }
                    wasmparser::Imports::Compact1 { module, items } => {
                        for item in items {
                            let item = item.expect("item");
                            if matches!(item.ty, wasmparser::TypeRef::Func(_)) {
                                out.push((module.into(), item.name.into()));
                            }
                        }
                    }
                    wasmparser::Imports::Compact2 { module, ty, names } => {
                        if matches!(ty, wasmparser::TypeRef::Func(_)) {
                            for name in names {
                                out.push((module.into(), name.expect("name").into()));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

// ─── 1. Wasm32 target validation: reject 64-bit native pointer modules & Op::Syscall ───

#[test]
fn reject_64bit_native_pointer_modules() {
    for layout in [
        TargetLayout::linux_x86_64(),
        TargetLayout::linux_arm64(),
        TargetLayout::darwin_arm64(),
        TargetLayout::ios_arm64(),
    ] {
        let m = Module::with_target_layout(layout);
        let err = verify_wasm32_module(&m).expect_err("verify_wasm32_module must reject native64");
        assert_eq!(err.kind, VerifyErrorKind::Wasm32TargetRequired);

        let emit_err = emit(&m).expect_err("emit must reject native64");
        assert!(
            emit_err.contains("Wasm32TargetRequired"),
            "unexpected emit error: {emit_err}"
        );

        let enc_err = encode(&m).expect_err("encode must reject native64");
        assert_eq!(enc_err, EncodeError::Wasm32TargetRequired);
    }
}

#[test]
fn reject_syscall_on_wasm32() {
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(vec![], vec![], vec![]);
    let entry = fb.next_label();
    fb.label(entry, vec![]);
    fb.push_op(Op::Syscall {
        nr: Expr::Const {
            ty: Type::I64,
            val: ConstVal::I64(60),
        },
        args: vec![Expr::Const {
            ty: Type::I64,
            val: ConstVal::I64(0),
        }],
        dest: None,
    });
    fb.push_op(Op::Return { vals: vec![] });
    mb.add_function(fb.build());
    let m = mb.build();

    let err = verify_wasm32_module(&m).expect_err("verify_wasm32_module must reject Op::Syscall");
    assert_eq!(
        err.kind,
        VerifyErrorKind::DisallowedSyscall {
            target: TargetKind::Wasm32
        }
    );

    let emit_err = emit(&m).expect_err("emit must reject Op::Syscall");
    assert!(
        emit_err.contains("DisallowedSyscall"),
        "unexpected emit error: {emit_err}"
    );

    let enc_err = encode(&m).expect_err("encode must reject Op::Syscall");
    assert_eq!(
        enc_err,
        EncodeError::Body {
            index: 0,
            error: crate::erase::EraseError {
                at: Some(1),
                kind: EraseErrorKind::Unsupported { op: "Syscall" },
            },
        }
    );
}

// ─── 2. CallC / CallCIndirect lowering to Wasm named imports ───

#[test]
fn call_c_direct_and_index_shift() {
    let mut mb = ModuleBuilder::new();
    let mut helper = FunctionBuilder::new(vec![Type::I32], vec![Type::I32], vec![]);
    let l0 = helper.next_label();
    helper.label(l0, vec![]);
    helper.push_op(Op::Return {
        vals: vec![Expr::LocalGet(0)],
    });
    let helper_idx = 0u32;
    mb.add_function(helper.build());

    let mut main_fn = FunctionBuilder::new(vec![Type::I32], vec![Type::I32], vec![Type::I32]);
    let l1 = main_fn.next_label();
    main_fn.label(l1, vec![]);
    main_fn.push_op(Op::CallC {
        func_idx: 0,
        sig_override: None,
        args: vec![
            Expr::Call {
                func_idx: helper_idx,
                args: vec![Expr::LocalGet(0)],
            },
            Expr::Const {
                ty: Type::I32,
                val: ConstVal::I32(10),
            },
        ],
        sret_dst: None,
        ret_local: Some(1),
    });
    main_fn.push_op(Op::Return {
        vals: vec![Expr::CallC {
            func_idx: 0,
            sig_override: None,
            args: vec![
                Expr::LocalGet(1),
                Expr::Const {
                    ty: Type::I32,
                    val: ConstVal::I32(5),
                },
            ],
        }],
    });
    let main_idx = 1u32;
    mb.add_function(main_fn.build());
    mb.export_function("entry", main_idx);
    mb.add_table(TableType { min: 1, max: None });
    mb.add_element(ElementSegment {
        mode: SegmentMode::Active {
            index: 0,
            offset: InitExpr::i32(0),
        },
        funcs: vec![helper_idx],
    });

    let mut m = mb.build();
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::I32, AbiType::I32],
        ret: AbiType::I32,
        fixed_args: None,
    });
    m.extern_funcs.push(ExternFunc {
        name: "c_add".into(),
        sig: 0,
    });

    let wasm = emit(&m).expect("emit CallC module");
    validate_wasm(&wasm);
    let imports = collect_func_imports(&wasm);
    assert_eq!(imports, vec![("env".into(), "c_add".into())]);
}

#[test]
fn call_c_reuses_existing_env_import() {
    let mut mb = ModuleBuilder::new();
    let t0 = mb.add_type(FunctionType {
        params: vec![Type::I32],
        results: vec![Type::I32],
    });
    mb.import_function("env", "abs", t0);

    let mut fb = FunctionBuilder::new(vec![Type::I32], vec![Type::I32], vec![]);
    let l0 = fb.next_label();
    fb.label(l0, vec![]);
    fb.push_op(Op::Return {
        vals: vec![Expr::CallC {
            func_idx: 0,
            sig_override: None,
            args: vec![Expr::LocalGet(0)],
        }],
    });
    let fidx = 1u32;
    mb.add_function(fb.build());
    mb.export_function("f", fidx);

    let mut m = mb.build();
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::I32],
        ret: AbiType::I32,
        fixed_args: None,
    });
    m.extern_funcs.push(ExternFunc {
        name: "abs".into(),
        sig: 0,
    });

    let wasm = emit(&m).expect("emit reused import");
    validate_wasm(&wasm);
    let imports = collect_func_imports(&wasm);
    assert_eq!(imports, vec![("env".into(), "abs".into())]);
}

#[test]
fn call_c_struct_sret_and_byval() {
    let mut mb = ModuleBuilder::new();
    mb.add_memory(MemoryType { min: 1, max: None, shared: false });
    let mut fb = FunctionBuilder::new(vec![Type::Ptr, Type::Ptr], vec![], vec![]);
    let l0 = fb.next_label();
    fb.label(l0, vec![]);
    fb.push_op(Op::CallC {
        func_idx: 0,
        sig_override: None,
        args: vec![Expr::LocalGet(0)],
        sret_dst: Some(Expr::LocalGet(1)),
        ret_local: None,
    });
    fb.push_op(Op::Return { vals: vec![] });
    let fidx = 0u32;
    mb.add_function(fb.build());
    mb.export_function("call_struct", fidx);

    let mut m = mb.build();
    m.abi_structs.push(AbiStructLayout {
        size: 16,
        align: 8,
        fields: vec![
            AbiField { offset: 0, ty: AbiType::I64 },
            AbiField { offset: 8, ty: AbiType::I64 },
        ],
    });
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::Struct(AbiStructId(0))],
        ret: AbiType::Struct(AbiStructId(0)),
        fixed_args: None,
    });
    m.extern_funcs.push(ExternFunc {
        name: "pair_flip".into(),
        sig: 0,
    });

    let wasm = emit(&m).expect("emit struct CallC");
    validate_wasm(&wasm);
    let imports = collect_func_imports(&wasm);
    assert_eq!(imports, vec![("env".into(), "pair_flip".into())]);
}

#[test]
fn call_c_variadic_zero_and_multiple_varargs() {
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(vec![Type::Ptr], vec![Type::I32], vec![]);
    let l0 = fb.next_label();
    fb.label(l0, vec![]);
    fb.push_op(Op::Return {
        vals: vec![Expr::CallC {
            func_idx: 0,
            sig_override: None,
            args: vec![Expr::LocalGet(0)],
        }],
    });
    mb.add_function(fb.build());
    let mut m = mb.build();
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::Ptr],
        ret: AbiType::I32,
        fixed_args: Some(1),
    });
    m.extern_funcs.push(ExternFunc {
        name: "printf".into(),
        sig: 0,
    });
    let wasm = emit(&m).expect("emit variadic with 0 varargs");
    validate_wasm(&wasm);
    assert_eq!(collect_func_imports(&wasm), vec![("env".into(), "printf".into())]);

    let mut mb2 = ModuleBuilder::new();
    mb2.add_memory(MemoryType { min: 1, max: None, shared: false });
    let sp = 0u32;
    mb2.add_global(Global {
        ty: GlobalType { ty: Type::I32, mutable: true },
        init: InitExpr::i32(4096),
    });
    let mut fb2 = FunctionBuilder::new(vec![Type::Ptr, Type::I32, Type::F64], vec![Type::I32], vec![]);
    let l0 = fb2.next_label();
    fb2.label(l0, vec![]);
    fb2.push_op(Op::Return {
        vals: vec![Expr::CallC {
            func_idx: 0,
            sig_override: Some(1),
            args: vec![Expr::LocalGet(0), Expr::LocalGet(1), Expr::LocalGet(2)],
        }],
    });
    mb2.add_function(fb2.build());
    let mut m2 = mb2.build();
    m2.stack_pointer = Some(sp);
    m2.call_c_sigs.push(CallCSig {
        params: vec![AbiType::Ptr],
        ret: AbiType::I32,
        fixed_args: Some(1),
    });
    m2.call_c_sigs.push(CallCSig {
        params: vec![AbiType::Ptr, AbiType::I32, AbiType::F64],
        ret: AbiType::I32,
        fixed_args: Some(1),
    });
    m2.extern_funcs.push(ExternFunc {
        name: "printf".into(),
        sig: 0,
    });
    let wasm2 = emit(&m2).expect("emit variadic with 2 varargs");
    validate_wasm(&wasm2);
    assert_eq!(collect_func_imports(&wasm2), vec![("env".into(), "printf".into())]);

    m2.stack_pointer = None;
    let err = encode(&m2).expect_err("varargs without stack_pointer must fail");
    assert_eq!(
        err,
        EncodeError::CallC(CallCLowerError::MissingStackPointerForVarargs)
    );
}

#[test]
fn call_c_indirect_validates() {
    let mut mb = ModuleBuilder::new();
    mb.add_table(TableType { min: 4, max: None });
    let mut fb = FunctionBuilder::new(vec![Type::Ptr, Type::I32], vec![Type::I32], vec![]);
    let l0 = fb.next_label();
    fb.label(l0, vec![]);
    fb.push_op(Op::Return {
        vals: vec![Expr::CallCIndirect {
            sig_idx: 0,
            callee: Box::new(Expr::LocalGet(0)),
            args: vec![Expr::LocalGet(1)],
        }],
    });
    mb.add_function(fb.build());
    let mut m = mb.build();
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::I32],
        ret: AbiType::I32,
        fixed_args: None,
    });

    let wasm = emit(&m).expect("emit CallCIndirect");
    validate_wasm(&wasm);
}

// ─── 3. Type::V128 and full SIMD128 Wasm encoding ───

#[test]
fn simd128_all_ops_validate() {
    let mut mb = ModuleBuilder::new();
    mb.add_memory(MemoryType { min: 1, max: None, shared: false });
    let g_v128 = 0u32;
    mb.add_global(Global {
        ty: GlobalType { ty: Type::V128, mutable: true },
        init: InitExpr::Const(ConstVal::V128([1; 16])),
    });

    let mut fb = FunctionBuilder::new(
        vec![Type::V128, Type::V128, Type::V128, Type::Ptr],
        vec![Type::V128],
        vec![Type::V128, Type::I32],
    );
    let entry = fb.next_label();
    fb.label(entry, vec![]);

    let v0 = || Expr::LocalGet(0);
    let v1 = || Expr::LocalGet(1);
    let v2 = || Expr::LocalGet(2);
    let ptr = || Expr::LocalGet(3);
    let shift = || Expr::Const { ty: Type::I32, val: ConstVal::I32(2) };

    fb.push_op(Op::GlobalSet {
        idx: g_v128,
        val: Expr::Const {
            ty: Type::V128,
            val: ConstVal::V128([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
        },
    });
    fb.push_op(Op::LocalSet {
        idx: 4,
        val: Expr::Select {
            cond: Box::new(Expr::Const { ty: Type::I32, val: ConstVal::I32(1) }),
            then_val: Box::new(Expr::GlobalGet(g_v128)),
            else_val: Box::new(v0()),
        },
    });
    fb.push_op(Op::Store {
        ty: MemType::V128,
        ptr: ptr(),
        val: Expr::LocalGet(4),
        offset: 0,
        align: 4,
    });
    fb.push_op(Op::Drop {
        val: Expr::Load {
            ty: MemType::V128,
            ptr: Box::new(ptr()),
            offset: 0,
            align: 4,
        },
    });

    use SimdLaneShape::*;
    let unary_ops = [
        SimdUnaryOp::V128Not,
        SimdUnaryOp::V128AnyTrue,
        SimdUnaryOp::AllTrue(I8x16),
        SimdUnaryOp::AllTrue(I16x8),
        SimdUnaryOp::AllTrue(I32x4),
        SimdUnaryOp::AllTrue(I64x2),
        SimdUnaryOp::Bitmask(I8x16),
        SimdUnaryOp::Bitmask(I16x8),
        SimdUnaryOp::Bitmask(I32x4),
        SimdUnaryOp::Bitmask(I64x2),
        SimdUnaryOp::Abs(I8x16),
        SimdUnaryOp::Abs(I16x8),
        SimdUnaryOp::Abs(I32x4),
        SimdUnaryOp::Abs(I64x2),
        SimdUnaryOp::Abs(F32x4),
        SimdUnaryOp::Abs(F64x2),
        SimdUnaryOp::Neg(I8x16),
        SimdUnaryOp::Neg(I16x8),
        SimdUnaryOp::Neg(I32x4),
        SimdUnaryOp::Neg(I64x2),
        SimdUnaryOp::Neg(F32x4),
        SimdUnaryOp::Neg(F64x2),
        SimdUnaryOp::Sqrt(F32x4),
        SimdUnaryOp::Sqrt(F64x2),
        SimdUnaryOp::Ceil(F32x4),
        SimdUnaryOp::Ceil(F64x2),
        SimdUnaryOp::Floor(F32x4),
        SimdUnaryOp::Floor(F64x2),
        SimdUnaryOp::Trunc(F32x4),
        SimdUnaryOp::Trunc(F64x2),
        SimdUnaryOp::Nearest(F32x4),
        SimdUnaryOp::Nearest(F64x2),
        SimdUnaryOp::PopcntI8x16,
        SimdUnaryOp::ExtendLowS(I16x8),
        SimdUnaryOp::ExtendLowS(I32x4),
        SimdUnaryOp::ExtendLowS(I64x2),
        SimdUnaryOp::ExtendHighS(I16x8),
        SimdUnaryOp::ExtendHighS(I32x4),
        SimdUnaryOp::ExtendHighS(I64x2),
        SimdUnaryOp::ExtendLowU(I16x8),
        SimdUnaryOp::ExtendLowU(I32x4),
        SimdUnaryOp::ExtendLowU(I64x2),
        SimdUnaryOp::ExtendHighU(I16x8),
        SimdUnaryOp::ExtendHighU(I32x4),
        SimdUnaryOp::ExtendHighU(I64x2),
        SimdUnaryOp::TruncSatF32x4S,
        SimdUnaryOp::TruncSatF32x4U,
        SimdUnaryOp::ConvertI32x4S,
        SimdUnaryOp::ConvertI32x4U,
        SimdUnaryOp::DemoteF64x2Zero,
        SimdUnaryOp::PromoteLowF32x4,
    ];
    for op in unary_ops {
        fb.push_op(Op::Drop {
            val: Expr::SimdUnary { op, val: Box::new(v0()) },
        });
    }

    let binary_ops = [
        SimdBinaryOp::V128And,
        SimdBinaryOp::V128AndNot,
        SimdBinaryOp::V128Or,
        SimdBinaryOp::V128Xor,
        SimdBinaryOp::Add(I8x16),
        SimdBinaryOp::Add(I16x8),
        SimdBinaryOp::Add(I32x4),
        SimdBinaryOp::Add(I64x2),
        SimdBinaryOp::Add(F32x4),
        SimdBinaryOp::Add(F64x2),
        SimdBinaryOp::Sub(I8x16),
        SimdBinaryOp::Sub(I16x8),
        SimdBinaryOp::Sub(I32x4),
        SimdBinaryOp::Sub(I64x2),
        SimdBinaryOp::Sub(F32x4),
        SimdBinaryOp::Sub(F64x2),
        SimdBinaryOp::Mul(I16x8),
        SimdBinaryOp::Mul(I32x4),
        SimdBinaryOp::Mul(I64x2),
        SimdBinaryOp::Mul(F32x4),
        SimdBinaryOp::Mul(F64x2),
        SimdBinaryOp::Div(F32x4),
        SimdBinaryOp::Div(F64x2),
        SimdBinaryOp::MinS(I8x16),
        SimdBinaryOp::MinS(I16x8),
        SimdBinaryOp::MinS(I32x4),
        SimdBinaryOp::MinU(I8x16),
        SimdBinaryOp::MinU(I16x8),
        SimdBinaryOp::MinU(I32x4),
        SimdBinaryOp::MaxS(I8x16),
        SimdBinaryOp::MaxS(I16x8),
        SimdBinaryOp::MaxS(I32x4),
        SimdBinaryOp::MaxU(I8x16),
        SimdBinaryOp::MaxU(I16x8),
        SimdBinaryOp::MaxU(I32x4),
        SimdBinaryOp::MinF(F32x4),
        SimdBinaryOp::MinF(F64x2),
        SimdBinaryOp::MaxF(F32x4),
        SimdBinaryOp::MaxF(F64x2),
        SimdBinaryOp::PMin(F32x4),
        SimdBinaryOp::PMin(F64x2),
        SimdBinaryOp::PMax(F32x4),
        SimdBinaryOp::PMax(F64x2),
        SimdBinaryOp::AddSatS(I8x16),
        SimdBinaryOp::AddSatS(I16x8),
        SimdBinaryOp::AddSatU(I8x16),
        SimdBinaryOp::AddSatU(I16x8),
        SimdBinaryOp::SubSatS(I8x16),
        SimdBinaryOp::SubSatS(I16x8),
        SimdBinaryOp::SubSatU(I8x16),
        SimdBinaryOp::SubSatU(I16x8),
        SimdBinaryOp::Eq(I8x16),
        SimdBinaryOp::Eq(I16x8),
        SimdBinaryOp::Eq(I32x4),
        SimdBinaryOp::Eq(I64x2),
        SimdBinaryOp::Eq(F32x4),
        SimdBinaryOp::Eq(F64x2),
        SimdBinaryOp::Ne(I8x16),
        SimdBinaryOp::Ne(I16x8),
        SimdBinaryOp::Ne(I32x4),
        SimdBinaryOp::Ne(I64x2),
        SimdBinaryOp::Ne(F32x4),
        SimdBinaryOp::Ne(F64x2),
        SimdBinaryOp::LtS(I8x16),
        SimdBinaryOp::LtS(I16x8),
        SimdBinaryOp::LtS(I32x4),
        SimdBinaryOp::LtS(I64x2),
        SimdBinaryOp::LtU(I8x16),
        SimdBinaryOp::LtU(I16x8),
        SimdBinaryOp::LtU(I32x4),
        SimdBinaryOp::LtF(F32x4),
        SimdBinaryOp::LtF(F64x2),
        SimdBinaryOp::LeS(I8x16),
        SimdBinaryOp::LeS(I16x8),
        SimdBinaryOp::LeS(I32x4),
        SimdBinaryOp::LeS(I64x2),
        SimdBinaryOp::LeU(I8x16),
        SimdBinaryOp::LeU(I16x8),
        SimdBinaryOp::LeU(I32x4),
        SimdBinaryOp::LeF(F32x4),
        SimdBinaryOp::LeF(F64x2),
        SimdBinaryOp::GtS(I8x16),
        SimdBinaryOp::GtS(I16x8),
        SimdBinaryOp::GtS(I32x4),
        SimdBinaryOp::GtS(I64x2),
        SimdBinaryOp::GtU(I8x16),
        SimdBinaryOp::GtU(I16x8),
        SimdBinaryOp::GtU(I32x4),
        SimdBinaryOp::GtF(F32x4),
        SimdBinaryOp::GtF(F64x2),
        SimdBinaryOp::GeS(I8x16),
        SimdBinaryOp::GeS(I16x8),
        SimdBinaryOp::GeS(I32x4),
        SimdBinaryOp::GeS(I64x2),
        SimdBinaryOp::GeU(I8x16),
        SimdBinaryOp::GeU(I16x8),
        SimdBinaryOp::GeU(I32x4),
        SimdBinaryOp::GeF(F32x4),
        SimdBinaryOp::GeF(F64x2),
        SimdBinaryOp::SwizzleI8x16,
        SimdBinaryOp::NarrowI8x16S,
        SimdBinaryOp::NarrowI8x16U,
        SimdBinaryOp::NarrowI16x8S,
        SimdBinaryOp::NarrowI16x8U,
        SimdBinaryOp::DotI32x4I16x8S,
    ];
    for op in binary_ops {
        fb.push_op(Op::Drop {
            val: Expr::SimdBinary {
                op,
                lhs: Box::new(v0()),
                rhs: Box::new(v1()),
            },
        });
    }

    fb.push_op(Op::Drop {
        val: Expr::SimdTernary {
            op: SimdTernaryOp::V128Bitselect,
            a: Box::new(v0()),
            b: Box::new(v1()),
            c: Box::new(v2()),
        },
    });
    for shape in [I8x16, I16x8, I32x4, I64x2] {
        for op in [
            SimdShiftOp::Shl(shape),
            SimdShiftOp::ShrS(shape),
            SimdShiftOp::ShrU(shape),
        ] {
            fb.push_op(Op::Drop {
                val: Expr::SimdShift {
                    op,
                    vec: Box::new(v0()),
                    shift: Box::new(shift()),
                },
            });
        }
    }
    for (shape, val) in [
        (I8x16, Expr::Const { ty: Type::I32, val: ConstVal::I32(1) }),
        (I16x8, Expr::Const { ty: Type::I32, val: ConstVal::I32(2) }),
        (I32x4, Expr::Const { ty: Type::I32, val: ConstVal::I32(3) }),
        (I64x2, Expr::Const { ty: Type::I64, val: ConstVal::I64(4) }),
        (F32x4, Expr::Const { ty: Type::F32, val: ConstVal::f32(5.0) }),
        (F64x2, Expr::Const { ty: Type::F64, val: ConstVal::f64(6.0) }),
    ] {
        fb.push_op(Op::Drop {
            val: Expr::SimdSplat { shape, val: Box::new(val.clone()) },
        });
        fb.push_op(Op::Drop {
            val: Expr::SimdExtractLane { shape, signed: true, lane: 0, vec: Box::new(v0()) },
        });
        fb.push_op(Op::Drop {
            val: Expr::SimdExtractLane { shape, signed: false, lane: 0, vec: Box::new(v0()) },
        });
        fb.push_op(Op::Drop {
            val: Expr::SimdReplaceLane { shape, lane: 0, vec: Box::new(v0()), val: Box::new(val) },
        });
    }
    fb.push_op(Op::Drop {
        val: Expr::SimdShuffle {
            lanes: [0, 1, 2, 3, 16, 17, 18, 19, 4, 5, 6, 7, 20, 21, 22, 23],
            lhs: Box::new(v0()),
            rhs: Box::new(v1()),
        },
    });
    for kind in [
        SimdLoadKind::Load8x8S,
        SimdLoadKind::Load8x8U,
        SimdLoadKind::Load16x4S,
        SimdLoadKind::Load16x4U,
        SimdLoadKind::Load32x2S,
        SimdLoadKind::Load32x2U,
        SimdLoadKind::Load8Splat,
        SimdLoadKind::Load16Splat,
        SimdLoadKind::Load32Splat,
        SimdLoadKind::Load64Splat,
        SimdLoadKind::Load32Zero,
        SimdLoadKind::Load64Zero,
    ] {
        fb.push_op(Op::Drop {
            val: Expr::SimdLoadExt {
                kind,
                ptr: Box::new(ptr()),
                offset: 0,
                align: 0,
            },
        });
    }
    for width_bits in [8u8, 16, 32, 64] {
        fb.push_op(Op::Drop {
            val: Expr::SimdLoadLane {
                width_bits,
                lane: 0,
                ptr: Box::new(ptr()),
                vec: Box::new(v0()),
                offset: 0,
                align: 0,
            },
        });
        fb.push_op(Op::SimdStoreLane {
            width_bits,
            lane: 0,
            ptr: ptr(),
            vec: v0(),
            offset: 0,
            align: 0,
        });
    }

    fb.push_op(Op::Return { vals: vec![v0()] });
    mb.add_function(fb.build());
    let m = mb.build();

    let wasm = emit(&m).expect("emit full SIMD128 module");
    validate_wasm(&wasm);
}

#[test]
fn simd128_execute_on_wnjr() {
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(
        vec![Type::I32, Type::I32, Type::I32],
        vec![Type::I32],
        vec![Type::V128],
    );
    let entry = fb.next_label();
    fb.label(entry, vec![]);
    let va = Expr::SimdSplat {
        shape: SimdLaneShape::I32x4,
        val: Box::new(Expr::LocalGet(0)),
    };
    let vb = Expr::SimdReplaceLane {
        shape: SimdLaneShape::I32x4,
        lane: 2,
        vec: Box::new(Expr::SimdSplat {
            shape: SimdLaneShape::I32x4,
            val: Box::new(Expr::LocalGet(1)),
        }),
        val: Box::new(Expr::LocalGet(2)),
    };
    fb.push_op(Op::LocalSet {
        idx: 3,
        val: Expr::SimdBinary {
            op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
            lhs: Box::new(va),
            rhs: Box::new(vb),
        },
    });
    fb.push_op(Op::Return {
        vals: vec![Expr::SimdExtractLane {
            shape: SimdLaneShape::I32x4,
            signed: true,
            lane: 2,
            vec: Box::new(Expr::LocalGet(3)),
        }],
    });
    let fidx = 0u32;
    mb.add_function(fb.build());
    mb.export_function("simd_add_lane2", fidx);
    let m = mb.build();

    let bytes = emit(&m).expect("emit simd_add_lane2");
    validate_wasm(&bytes);

    let wasm_mod = wnjr_core::Module::new("simd_test", &bytes).expect("WNJR parse + validate");
    let engine = Engine::new(Config::new()).expect("engine");
    let mut world = RuntimeWorld::new();
    let id = world.instantiate(&engine, wasm_mod, &[]).expect("instantiate");
    let out = world
        .invoke(id, "simd_add_lane2", &[Value::I32(10), Value::I32(20), Value::I32(32)])
        .expect("invoke");
    world.free(id).expect("free");
    assert_eq!(out, vec![Value::I32(42)]);
}
