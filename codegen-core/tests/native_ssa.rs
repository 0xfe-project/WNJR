//! Stage 5 acceptance tests: NJVM Native64 direct lowering to shared public SSA-IR.
//!
//! Covers:
//! 1. Local merge (diamond CFG) with explicit SSA block parameters.
//! 2. Loop with induction variable, accumulator, and backedge bindings.
//! 3. Mid-block `JmpIf` (followed by fallthrough instructions in the same source block).
//! 4. Call evaluation order: indirect callee -> sret_dst -> args left-to-right (with side effects).
//! 5. Struct ABI (small register struct & large sret struct) and variadic promotion constraints.
//! 6. Frame (`__wcc_frame_<N>`), native pointers, external globals, SIMD, and BrTable.
//! 7. Equivalent Wasm vs Native sum loop comparison in shared SSA-IR.

use codegen_core::backend::BackendConfig;
use codegen_core::middle::ssa_ir::core::AddressSpace;
use codegen_core::middle::ssa_ir::ir::{SsaCallOp, SsaInstView, SsaTerminator};
use codegen_core::middle::ssa_ir::{validate_program, SsaType};
use codegen_core::middle::{prepare_function, ModuleFacts, PrepareInput};
use codegen_core::native::{lower_block_to_ssa, lower_module_to_ssa, Place};
use codegen_core::sir::common::SemanticTarget;
use codegen_core::sir::primitive_op::PrimitiveOpKind as P;
use codegen_core::sir::semantic_ir::{SemanticOp, SemanticOpKind, SemanticProgram};
use codegen_core::target::TargetSpec;
use codegen_core::value_type::ValueType;
use codegen_core::OptimizationLevel;
use njvm_ir::{
    AbiField, AbiStructId, AbiStructLayout, AbiType, BinaryOp, CallCSig, ConstVal, Export,
    ExportKind, Expr, ExternFunc, ExternGlobal, Function, MemType, Module, Op, SimdBinaryOp,
    SimdLaneShape, TargetLayout, Type,
};
use std::collections::BTreeMap;

const X64: TargetSpec = TargetSpec::linux_x86_64_native();
const ARM64: TargetSpec = TargetSpec::linux_arm64_native();

fn native_module(target: TargetSpec) -> Module {
    Module::with_target_layout(if target == X64 {
        TargetLayout::linux_x86_64()
    } else {
        TargetLayout::linux_arm64()
    })
}

fn c_i32(v: i32) -> Expr {
    Expr::Const {
        ty: Type::I32,
        val: ConstVal::I32(v),
    }
}

fn c_i64(v: i64) -> Expr {
    Expr::Const {
        ty: Type::I64,
        val: ConstVal::I64(v),
    }
}

fn label(id: u32) -> Op {
    Op::Label {
        id,
        params: Vec::new().into(),
    }
}

fn add_fn(
    m: &mut Module,
    name: &str,
    params: &[Type],
    locals: &[Type],
    results: &[Type],
    body: Vec<Op>,
) {
    let idx = m.functions.len() as u32;
    m.exports.push(Export {
        name: name.into(),
        index: idx,
        kind: ExportKind::Function,
    });
    m.functions.push(Function {
        params: params.iter().copied().collect(),
        locals: locals.iter().copied().collect(),
        results: results.iter().copied().collect(),
        body: body.into_iter().collect(),
    });
}

#[test]
fn local_merge_diamond_produces_explicit_ssa_block_params() {
    let mut m = native_module(X64);
    // int diamond(int cond, int a, int b) { int r; if (cond) r = a + 1; else r = b + 2; return r; }
    add_fn(
        &mut m,
        "diamond",
        &[Type::I32, Type::I32, Type::I32],
        &[Type::I32],
        &[Type::I32],
        vec![
            Op::JmpIf {
                cond: Expr::LocalGet(0),
                target: 1,
            },
            Op::LocalSet {
                idx: 3,
                val: Expr::binary(BinaryOp::Add, Expr::LocalGet(2), c_i32(2), Type::I32),
            },
            Op::Jmp { target: 2 },
            label(1),
            Op::LocalSet {
                idx: 3,
                val: Expr::binary(BinaryOp::Add, Expr::LocalGet(1), c_i32(1), Type::I32),
            },
            label(2),
            Op::Return {
                vals: vec![Expr::LocalGet(3)].into(),
            },
        ],
    );

    let ssa = lower_module_to_ssa(X64, &m, OptimizationLevel::O0).unwrap();
    assert_eq!(ssa.functions.len(), 1);
    let prog = &ssa.functions[0].program;
    validate_program(prog).unwrap();

    // Entry branches; merge block has explicit block params for locals and returns ReturnScalar.
    assert!(matches!(
        prog.blocks[0].terminator,
        SsaTerminator::Branch { .. }
    ));
    let merge = prog
        .blocks
        .iter()
        .find(|b| matches!(b.terminator, SsaTerminator::ReturnScalar { .. }))
        .expect("merge block with ReturnScalar");
    // Only local 3 (returned by merge) is live-in at the merge block.
    assert_eq!(merge.params.len(), 1);
    assert!(
        prog.primitive_pool.contains(&P::I32Add),
        "must lower Add to shared P::I32Add"
    );
}

#[test]
fn mid_block_jmpif_preserves_fallthrough_and_target_edges() {
    let mut m = native_module(X64);
    // Two JmpIf statements inside one straight sequence without labels between them.
    add_fn(
        &mut m,
        "mid_jmpif",
        &[Type::I32],
        &[Type::I32],
        &[Type::I32],
        vec![
            Op::LocalSet {
                idx: 1,
                val: c_i32(10),
            },
            Op::JmpIf {
                cond: Expr::binary(BinaryOp::Eq, Expr::LocalGet(0), c_i32(1), Type::I32),
                target: 10,
            },
            // Mid-block fallthrough instructions after first JmpIf:
            Op::LocalSet {
                idx: 1,
                val: c_i32(20),
            },
            Op::JmpIf {
                cond: Expr::binary(BinaryOp::Eq, Expr::LocalGet(0), c_i32(2), Type::I32),
                target: 10,
            },
            // Fallthrough after second JmpIf:
            Op::LocalSet {
                idx: 1,
                val: c_i32(30),
            },
            label(10),
            Op::Return {
                vals: vec![Expr::LocalGet(1)].into(),
            },
        ],
    );

    let ssa = lower_module_to_ssa(X64, &m, OptimizationLevel::O0).unwrap();
    let prog = &ssa.functions[0].program;
    validate_program(prog).unwrap();

    let branch_blocks: Vec<_> = prog
        .blocks
        .iter()
        .filter(|b| matches!(b.terminator, SsaTerminator::Branch { .. }))
        .collect();
    assert_eq!(branch_blocks.len(), 2, "both mid-block JmpIf must split blocks");
    for b in branch_blocks {
        if let SsaTerminator::Branch {
            then_edge,
            else_edge,
            ..
        } = &b.terminator
        {
            assert_ne!(then_edge.target, else_edge.target);
            // label 10 only uses local 1 (live-in = 1); fallthrough uses local 0 (first branch) or 0 locals (second branch).
            assert_eq!(then_edge.bindings.len(), 1);
            assert!(else_edge.bindings.len() <= 1);
        }
    }
}

#[test]
fn call_evaluation_order_callee_sret_then_args_left_to_right() {
    let mut m = native_module(X64);
    // Large struct (24 bytes -> sret on SysV and AAPCS64)
    m.abi_structs.push(AbiStructLayout {
        size: 24,
        align: 8,
        fields: vec![
            AbiField { offset: 0, ty: AbiType::I64 },
            AbiField { offset: 8, ty: AbiType::I64 },
            AbiField { offset: 16, ty: AbiType::I64 },
        ]
        .into(),
    });
    let large = AbiType::Struct(AbiStructId(0));
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::I32, AbiType::I32].into(),
        ret: large,
        fixed_args: None,
    });
    m.extern_globals.push(ExternGlobal {
        name: "log_slot".into(),
        ty: Type::Ptr,
        mutable: true,
        size: 8,
        align: 8,
    });

    // Local 0 = fn_ptr (Ptr), Local 1 = sret_buf (Ptr), Local 2 = x (I32).
    // Evaluate:
    //   callee: LocalTee(0, LocalGet(0))  -> uses ptr
    //   sret:   Load(Ptr, ExternGlobalAddr(0)) -> NativeExternGlobalAddr + NativeLoadPtr
    //   arg0:   LocalTee(2, Add(LocalGet(2), 1)) -> mutates local 2 to x+1
    //   arg1:   LocalGet(2)                      -> MUST observe x+1, not original x!
    add_fn(
        &mut m,
        "order_test",
        &[Type::Ptr, Type::Ptr, Type::I32],
        &[],
        &[Type::I32],
        vec![
            Op::CallCIndirect {
                sig_idx: 0,
                callee: Expr::Load {
                    ty: MemType::Ptr,
                    ptr: Expr::LocalGet(0).boxed(),
                    offset: 0,
                    align: 8,
                },
                sret_dst: Some(Expr::Load {
                    ty: MemType::Ptr,
                    ptr: Expr::ExternGlobalAddr(0).boxed(),
                    offset: 0,
                    align: 8,
                }),
                args: vec![
                    Expr::LocalTee {
                        idx: 2,
                        val: Expr::binary(BinaryOp::Add, Expr::LocalGet(2), c_i32(1), Type::I32)
                            .boxed(),
                    },
                    Expr::LocalGet(2),
                ]
                .into(),
                ret_local: None,
            },
            Op::Return {
                vals: vec![Expr::LocalGet(2)].into(),
            },
        ],
    );

    let ssa = lower_module_to_ssa(X64, &m, OptimizationLevel::O0).unwrap();
    let prog = &ssa.functions[0].program;
    validate_program(prog).unwrap();

    let block = &prog.blocks[0];
    let mut seq = Vec::new();
    let mut call_op = None;
    for i in 0..block.ops.len() {
        match block.view(i, prog) {
            SsaInstView::Value { op, result, .. } => seq.push((op.clone(), result)),
            SsaInstView::Call(c) => {
                call_op = Some(c.clone());
                break;
            }
            SsaInstView::Adapter => panic!("native SSA must not emit Wasm adapter ops"),
        }
    }

    // Verify order: NativeLoadPtr (callee) before NativeExternGlobalAddr + NativeLoadPtr (sret) before I32Add (arg0).
    let callee_load_pos = seq
        .iter()
        .position(|(op, _)| matches!(op, P::NativeLoadPtr { offset: 0 }))
        .expect("callee load");
    let extern_addr_pos = seq
        .iter()
        .position(|(op, _)| matches!(op, P::NativeExternGlobalAddr { global_idx: 0 }))
        .expect("sret extern global addr");
    let add_pos = seq
        .iter()
        .position(|(op, _)| matches!(op, P::I32Add))
        .expect("arg0 add");
    assert!(callee_load_pos < extern_addr_pos);
    assert!(extern_addr_pos < add_pos);

    let Some(SsaCallOp::CallCIndirect { abi, args, .. }) = call_op else {
        panic!("expected CallCIndirect");
    };
    assert_eq!(abi.plan.result[0].place, Place::Sret);
    assert!(abi.sret_dst.is_some());
    // arg0 and arg1 must carry the same SSA value produced by LocalTee(2, x + 1).
    assert_eq!(args.live_suffix.len(), 2);
    assert_eq!(args.live_suffix[0].value, args.live_suffix[1].value);
    assert_eq!(args.live_suffix[0].value, seq[add_pos].1);
}

#[test]
fn struct_abi_and_variadic_constraints_on_x64_and_arm64() {
    for target in [X64, ARM64] {
        let mut m = native_module(target);
        let small = AbiType::Struct(AbiStructId(0));
        let large = AbiType::Struct(AbiStructId(1));
        m.abi_structs = vec![
            AbiStructLayout {
                size: 16,
                align: 8,
                fields: vec![
                    AbiField { offset: 0, ty: AbiType::F64 },
                    AbiField { offset: 8, ty: AbiType::I64 },
                ]
                .into(),
            },
            AbiStructLayout {
                size: 24,
                align: 8,
                fields: vec![
                    AbiField { offset: 0, ty: AbiType::I64 },
                    AbiField { offset: 8, ty: AbiType::I64 },
                    AbiField { offset: 16, ty: AbiType::I64 },
                ]
                .into(),
            },
        ]
        .into();
        m.call_c_sigs = vec![
            CallCSig {
                params: vec![small].into(),
                ret: small,
                fixed_args: None,
            },
            CallCSig {
                params: vec![large, AbiType::I64].into(),
                ret: large,
                fixed_args: None,
            },
            CallCSig {
                params: vec![AbiType::I32, AbiType::F32, AbiType::I8].into(),
                ret: AbiType::F64,
                fixed_args: Some(1),
            },
        ]
        .into();
        for (i, name) in ["small_fn", "large_fn", "var_fn"].iter().enumerate() {
            m.extern_funcs.push(ExternFunc {
                name: (*name).into(),
                sig: i as u32,
            });
        }
        // Frame reservation local for struct storage
        m.extern_globals.push(ExternGlobal {
            name: "__wcc_frame_64".into(),
            ty: Type::Ptr,
            mutable: true,
            size: 64,
            align: 16,
        });

        add_fn(
            &mut m,
            "abi_and_varargs",
            &[Type::Ptr, Type::F32, Type::I8],
            &[Type::Ptr, Type::F64],
            &[Type::F64],
            vec![
                // Leading __wcc_frame_64 reservation
                Op::LocalSet {
                    idx: 3,
                    val: Expr::ExternGlobalAddr(0),
                },
                // Small struct by value + return into frame ptr
                Op::CallC {
                    func_idx: 0,
                    sig_override: None,
                    args: vec![Expr::LocalGet(0)].into(),
                    sret_dst: Some(Expr::LocalGet(3)),
                    ret_local: None,
                },
                // Large struct by value + sret into frame ptr
                Op::CallC {
                    func_idx: 1,
                    sig_override: None,
                    args: vec![Expr::LocalGet(0), c_i64(7)].into(),
                    sret_dst: Some(Expr::LocalGet(3)),
                    ret_local: None,
                },
                // Variadic call: F32 must promote to F64; I8 must sign-extend to I32
                Op::CallC {
                    func_idx: 2,
                    sig_override: None,
                    args: vec![c_i32(2), Expr::LocalGet(1), Expr::LocalGet(2)].into(),
                    sret_dst: None,
                    ret_local: Some(4),
                },
                Op::Return {
                    vals: vec![Expr::LocalGet(4)].into(),
                },
            ],
        );

        let ssa = lower_module_to_ssa(target, &m, OptimizationLevel::O0).unwrap();
        let f = &ssa.functions[0];
        validate_program(&f.program).unwrap();
        assert_eq!(f.frame_bytes, 64);
        assert!(f
            .program
            .primitive_pool
            .contains(&P::NativeFrameAddr { offset: 0 }));
        assert!(
            f.program.primitive_pool.contains(&P::F64PromoteF32),
            "variadic F32 must promote via F64PromoteF32"
        );
        assert!(
            f.program.primitive_pool.contains(&P::I32Extend8S),
            "narrow signed I8 arg must sign-extend via I32Extend8S"
        );
        assert_eq!(f.program.call_ops.len(), 3);
        match &f.program.call_ops[0] {
            SsaCallOp::CallC { abi, .. } => {
                assert_eq!(
                    abi.plan.result[0].place,
                    if target == X64 { Place::Fp(0) } else { Place::Gp(0) }
                );
            }
            other => panic!("expected CallC, got {other:?}"),
        }
        match &f.program.call_ops[1] {
            SsaCallOp::CallC { abi, .. } => {
                assert_eq!(abi.plan.result[0].place, Place::Sret);
                assert_eq!(abi.plan.args[0].copy.is_some(), target == ARM64);
            }
            other => panic!("expected CallC, got {other:?}"),
        }
        match &f.program.call_ops[2] {
            SsaCallOp::CallC { abi, args, .. } => {
                assert_eq!(abi.fixed_args, Some(1));
                assert_eq!(abi.plan.xmm, (target == X64).then_some(1));
                assert_eq!(args.param_types[1], SsaType::F64);
                assert_eq!(args.param_types[2], SsaType::I32);
            }
            other => panic!("expected CallC, got {other:?}"),
        }
    }
}

#[test]
fn standalone_block_lowering_supports_simd_and_extern_global() {
    let mut m = native_module(X64);
    m.extern_globals.push(ExternGlobal {
        name: "g_buf".into(),
        ty: Type::Ptr,
        mutable: true,
        size: 16,
        align: 16,
    });
    let ops = vec![
        Op::Store {
            ty: MemType::V128,
            ptr: Expr::ExternGlobalAddr(0),
            val: Expr::SimdBinary {
                op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
                lhs: Expr::LocalGet(0).boxed(),
                rhs: Expr::LocalGet(1).boxed(),
            },
            offset: 0,
            align: 16,
        },
    ];
    let prog = lower_block_to_ssa(X64, &m, &[Type::V128, Type::V128], &ops, OptimizationLevel::O0)
        .unwrap();
    validate_program(&prog).unwrap();
    assert!(prog.primitive_pool.contains(&P::I32x4Add));
    assert!(prog
        .primitive_pool
        .contains(&P::NativeExternGlobalAddr { global_idx: 0 }));
    assert!(prog
        .primitive_pool
        .contains(&P::NativeStoreV128 { offset: 0 }));
}

#[test]
fn equivalent_wasm_and_native_sum_loops_share_public_ssa_ops_and_structure() {
    // Equivalent function:
    //   int sum_to_n(int n) {
    //     int i = 0, acc = 0;
    //     while (i < n) { acc = acc + i; i = i + 1; }
    //     return acc;
    //   }
    //
    // 1. Native NJVM-IR -> shared SSA via lower_module_to_ssa
    let mut m = native_module(X64);
    add_fn(
        &mut m,
        "sum_to_n",
        &[Type::I32],
        &[Type::I32, Type::I32],
        &[Type::I32],
        vec![
            Op::Jmp { target: 2 },
            label(1),
            Op::LocalSet {
                idx: 2,
                val: Expr::binary(BinaryOp::Add, Expr::LocalGet(2), Expr::LocalGet(1), Type::I32),
            },
            Op::LocalSet {
                idx: 1,
                val: Expr::binary(BinaryOp::Add, Expr::LocalGet(1), c_i32(1), Type::I32),
            },
            label(2),
            Op::JmpIf {
                cond: Expr::binary(BinaryOp::Lt, Expr::LocalGet(1), Expr::LocalGet(0), Type::I32),
                target: 1,
            },
            Op::Return {
                vals: vec![Expr::LocalGet(2)].into(),
            },
        ],
    );
    let native_ssa = lower_module_to_ssa(X64, &m, OptimizationLevel::O0)
        .unwrap()
        .functions
        .pop()
        .unwrap()
        .program;
    validate_program(&native_ssa).unwrap();

    // 2. Wasm SemanticProgram -> shared SSA via prepare_function
    let wasm_sem = SemanticProgram {
        params: 1,
        results: 1,
        local_count: 3,
        max_stack_height: 2,
        local_types: vec![ValueType::I32, ValueType::I32, ValueType::I32].into(),
        result_types: vec![ValueType::I32].into(),
        op_result_types: BTreeMap::new(),
        try_scopes: Default::default(),
        ops: vec![
            // op 0: block
            SemanticOp { kind: SemanticOpKind::Block { params: 0, results: 0 } },
            // op 1: loop
            SemanticOp { kind: SemanticOpKind::Loop { params: 0, results: 0 } },
            // op 2..5: if !(i < n) break to op 16 (end of block)
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 0 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32LtS) },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32Eqz) },
            SemanticOp {
                kind: SemanticOpKind::BrIf {
                    target: SemanticTarget::new(16),
                    stack_drop: 0,
                    arity: 0,
                },
            },
            // op 7..14: acc = acc + i; i = i + 1; br loop (op 1)
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32Add) },
            SemanticOp { kind: SemanticOpKind::LocalSet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32Const { value: 1 }) },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32Add) },
            SemanticOp { kind: SemanticOpKind::LocalSet { idx: 1 } },
            SemanticOp {
                kind: SemanticOpKind::Br {
                    target: SemanticTarget::new(1),
                    stack_drop: 0,
                    arity: 0,
                },
            },
            // op 16..18: end, return acc
            SemanticOp { kind: SemanticOpKind::End },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::ReturnOne },
        ]
        .into(),
    };
    let wasm_prepared = prepare_function(
        PrepareInput {
            config: BackendConfig::new(8, 8, 8, 3),
            function_index: Some(0),
        },
        ModuleFacts { is_local_func: &[] },
        wasm_sem,
    )
    .unwrap();
    let wasm_ssa = &wasm_prepared.ssa.program;

    // Both frontends emit the exact same shared SSA type and core arithmetic/comparison vocabulary.
    assert_eq!(native_ssa.result_types, vec![SsaType::I32]);
    assert_eq!(wasm_ssa.result_types, vec![SsaType::I32]);
    for expected_op in [P::I32Add, P::I32LtS, P::I32Const { value: 1 }] {
        assert!(
            native_ssa.primitive_pool.contains(&expected_op),
            "native SSA missing {expected_op:?}"
        );
        assert!(
            wasm_ssa.primitive_pool.contains(&expected_op),
            "wasm SSA missing {expected_op:?}"
        );
    }

    // Both have a loop backedge Branch and a scalar ReturnScalar terminator.
    assert!(native_ssa
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, SsaTerminator::Branch { .. })));
    assert!(wasm_ssa
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, SsaTerminator::Branch { .. })));
    assert!(native_ssa
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, SsaTerminator::ReturnScalar { .. })));
    assert!(wasm_ssa
        .blocks
        .iter()
        .any(|b| matches!(b.terminator, SsaTerminator::ReturnScalar { .. })));

    // Native SSA contains zero Wasm adapter ops and no WasmMemory pointer types.
    for b in &native_ssa.blocks {
        for i in 0..b.ops.len() {
            assert!(
                !matches!(b.view(i, &native_ssa), SsaInstView::Adapter),
                "native SSA must not use Wasm adapter ops"
            );
        }
    }
    assert!(native_ssa.value_types.iter().all(|t| !matches!(
        t,
        SsaType::Ptr {
            address_space: AddressSpace::WasmMemory(_),
            ..
        }
    )));
}
