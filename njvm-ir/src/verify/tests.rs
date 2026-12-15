//! Fixtures for the NJVM-IR verifier. Every bad fixture asserts the error
//! kind and the exact op position, not just `is_err`.

use crate::collections::{vec, Vec};
use crate::{
    lower_function, verify_module, BinaryOp, Catch, ConstVal, DataLabelFixup, DataSegment, Expr,
    Function, FunctionBuilder, FunctionType, Global, GlobalType, InitExpr, LabelId, MemType,
    Module, ModuleBuilder, Op, OpName, SegmentMode, TableType, Tag, Type, UnaryOp, VerifyError,
    VerifyErrorKind,
};

fn c32(v: i32) -> Expr {
    Expr::Const {
        ty: Type::I32,
        val: ConstVal::I32(v),
    }
}

fn f32c(v: f32) -> Expr {
    Expr::Const {
        ty: Type::F32,
        val: ConstVal::f32(v),
    }
}

fn label(id: LabelId) -> Op {
    Op::Label { id, params: vec![] }
}

fn ret() -> Op {
    Op::Return { vals: vec![] }
}

fn func(params: Vec<Type>, results: Vec<Type>, locals: Vec<Type>, body: Vec<Op>) -> Function {
    Function {
        params,
        results,
        locals,
        body,
    }
}

fn module(funcs: Vec<Function>) -> Module {
    let mut mb = ModuleBuilder::new();
    for f in funcs {
        mb.add_function(f);
    }
    mb.build()
}

fn verify_one(f: Function) -> Result<(), VerifyError> {
    verify_module(&module(vec![f]))
}

/// Run and expect an error at `at` in function 0.
fn err_at(f: Function, at: &[usize]) -> VerifyErrorKind {
    let e = verify_one(f).expect_err("verifier accepted a bad fixture");
    assert_eq!(e.func, 0, "{e}");
    assert_eq!(e.at, at, "{e}");
    e.kind
}

// ── Good inputs ─────────────────────────────────────────────────────────────

/// N1's `add`: Label; Return(a + b).
#[test]
fn ok_n1_add() {
    let mut fb = FunctionBuilder::new(vec![Type::I32, Type::I32], vec![Type::I32], vec![]);
    let entry = fb.next_label();
    fb.label(entry, vec![]);
    fb.push_op(Op::Return {
        vals: vec![Expr::binary(
            BinaryOp::Add,
            Expr::LocalGet(0),
            Expr::LocalGet(1),
            Type::I32,
        )],
    });
    verify_one(fb.build()).unwrap();
}

/// N1's two-label counting loop.
#[test]
fn ok_n1_two_label_loop() {
    let mut fb = FunctionBuilder::new(vec![], vec![], vec![Type::I32]);
    fb.push_op(Op::LocalSet {
        idx: 0,
        val: c32(0),
    });
    let head = fb.next_label();
    let exit = fb.next_label();
    fb.label(head, vec![]);
    fb.jmp_if(
        Expr::binary(BinaryOp::Ge, Expr::LocalGet(0), c32(10), Type::I32),
        exit,
    );
    fb.push_op(Op::LocalSet {
        idx: 0,
        val: Expr::binary(BinaryOp::Add, Expr::LocalGet(0), c32(1), Type::I32),
    });
    fb.jmp(head);
    fb.label(exit, vec![]);
    fb.push_op(ret());
    verify_one(fb.build()).unwrap();
}

fn inc(idx: u32) -> Op {
    Op::LocalSet {
        idx,
        val: Expr::binary(BinaryOp::Add, Expr::LocalGet(idx), c32(1), Type::I32),
    }
}

fn ge10(idx: u32) -> Expr {
    Expr::binary(BinaryOp::Ge, Expr::LocalGet(idx), c32(10), Type::I32)
}

/// Two nested flat loops: for i { for j { } }.
#[test]
fn ok_nested_loop() {
    let (oh, ox, ih, ix) = (0, 1, 2, 3);
    let body = vec![
        Op::LocalSet {
            idx: 0,
            val: c32(0),
        },
        label(oh),
        Op::JmpIf {
            cond: ge10(0),
            target: ox,
        },
        Op::LocalSet {
            idx: 1,
            val: c32(0),
        },
        label(ih),
        Op::JmpIf {
            cond: ge10(1),
            target: ix,
        },
        inc(1),
        Op::Jmp { target: ih },
        label(ix),
        inc(0),
        Op::Jmp { target: oh },
        label(ox),
        ret(),
    ];
    verify_one(func(vec![], vec![], vec![Type::I32, Type::I32], body)).unwrap();
}

/// A flat loop nested in structured control: labels inside `Block`/`If` bodies,
/// with a back edge from inside the `If` to a label in the enclosing `Block`.
#[test]
fn ok_loop_inside_structured() {
    let body = vec![
        Op::Block {
            body: vec![
                label(0),
                inc(0),
                Op::If {
                    cond: ge10(0),
                    then_body: vec![Op::Nop],
                    else_body: vec![Op::Jmp { target: 0 }],
                },
            ],
        },
        ret(),
    ];
    verify_one(func(vec![], vec![], vec![Type::I32], body)).unwrap();
}

// Computed goto fixtures. Labels: D dispatch, T trap, L1 and L2 address-taken
// (numbers 1 and 2). Param 0 is a condition, local 1 is `sel`.
const D: LabelId = 10;
const T: LabelId = 11;
const L1: LabelId = 1;
const L2: LabelId = 2;
const SEL: u32 = 1;

fn set_sel(n: i32) -> Op {
    Op::LocalSet {
        idx: SEL,
        val: c32(n),
    }
}

/// `D: BrTable(sel - 1) [L1, L2] default T; T: Unreachable`
fn dispatch() -> Vec<Op> {
    vec![
        label(D),
        Op::BrTable {
            index: Expr::binary(BinaryOp::Sub, Expr::LocalGet(SEL), c32(1), Type::I32),
            targets: vec![L1, L2],
            default: T,
        },
        label(T),
        Op::Unreachable,
    ]
}

/// `fallthrough_via_dispatch` decides whether the entry falls straight into
/// L1 (the bad shape) or sets `sel = 1` and jumps to D (the lowered shape).
fn computed_goto(fallthrough_via_dispatch: bool) -> Function {
    let mut body = vec![
        set_sel(2),
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: D,
        }, // goto *&&L2 when p0
    ];
    if fallthrough_via_dispatch {
        body.push(set_sel(1));
        body.push(Op::Jmp { target: D });
    }
    body.extend([
        label(L1),
        set_sel(2),
        Op::Jmp { target: D }, // goto *p, p = &&L2
    ]);
    body.extend(dispatch());
    body.extend([
        label(L2),
        set_sel(1),
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: D,
        }, // goto *&&L1 when p0
        ret(),
    ]);
    func(vec![Type::I32], vec![], vec![Type::I32], body)
}

#[test]
fn ok_computed_goto() {
    verify_one(computed_goto(true)).unwrap();
}

/// The direct fallthrough into L1 is kept: the cycle L1 -> D -> L1 is entered
/// both at D (body[1]) and at L1 (body[1] falling through), so D no longer
/// dominates L1. The DFS from the entry reaches D first, then L1, and the
/// retreating edge is L1's `Jmp D` at body[4].
#[test]
fn bad_computed_goto_direct_fallthrough() {
    let f = computed_goto(false);
    assert_eq!(f.body[2], label(L1));
    assert_eq!(f.body[4], Op::Jmp { target: D });
    assert_eq!(f.body[5], label(D));
    let k = err_at(f, &[4]);
    assert_eq!(
        k,
        VerifyErrorKind::Irreducible {
            label: Some(D),
            target: vec![5]
        }
    );
}

/// The real lowering of a source function with `&&L`/`goto *p` produces a body
/// the verifier accepts.
#[test]
fn ok_lowered_computed_goto() {
    let body = vec![
        Op::LocalSet {
            idx: 1,
            val: Expr::LabelAddr(L2),
        },
        label(L1),
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: L2,
        },
        Op::GotoIndirect {
            target: Expr::LocalGet(1),
        },
        label(L2),
        Op::LocalSet {
            idx: 1,
            val: Expr::LabelAddr(L1),
        },
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: L1,
        },
        Op::GotoIndirect {
            target: Expr::LocalGet(1),
        },
    ];
    let src = func(vec![Type::I32], vec![], vec![Type::I32], body);
    // Before lowering the markers are rejected.
    assert_eq!(
        err_at(src.clone(), &[0]),
        VerifyErrorKind::UnloweredComputedGoto
    );
    let lowered = lower_function(&src, 0).unwrap();
    verify_one(lowered.function).unwrap();
}

#[test]
fn ok_try_internal_and_outward_jumps() {
    let body = vec![
        Op::TryTable {
            body: vec![
                label(0),
                inc(0),
                Op::JmpIf {
                    cond: ge10(0),
                    target: 1,
                }, // leave the try
                Op::Jmp { target: 0 }, // loop inside the try
            ],
            catches: vec![Catch {
                tag: Some(0),
                bind: vec![],
                body: vec![Op::Jmp { target: 1 }],
            }],
        },
        label(1),
        ret(),
    ];
    let mut m = module(vec![func(vec![], vec![], vec![Type::I32], body)]);
    m.tags.push(Tag { params: vec![] });
    verify_module(&m).unwrap();
}

// ── Bad inputs ──────────────────────────────────────────────────────────────

#[test]
fn bad_binary_operand_types_differ() {
    let e = Expr::binary(BinaryOp::Add, c32(1), f32c(2.0), Type::I32);
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Nop, Op::Drop { val: e }]),
        &[1],
    );
    assert_eq!(
        k,
        VerifyErrorKind::TypeMismatch {
            expected: vec![Type::I32],
            got: Type::F32
        }
    );
}

#[test]
fn bad_convert_from_differs_from_operand() {
    let e = Expr::Convert {
        from: Type::I64,
        to: Type::F64,
        val: c32(1).boxed(),
    };
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::TypeMismatch {
            expected: vec![Type::I64],
            got: Type::I32
        }
    );
}

#[test]
fn bad_load_pointer_is_float() {
    let e = Expr::Load {
        ty: MemType::I32,
        ptr: f32c(0.0).boxed(),
        offset: 0,
        align: 2,
    };
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert!(
        matches!(k, VerifyErrorKind::TypeMismatch { got: Type::F32, .. }),
        "{k:?}"
    );
}

#[test]
fn bad_const_value_mismatch() {
    let k = err_at(
        func(
            vec![],
            vec![],
            vec![],
            vec![Op::Const {
                ty: Type::I32,
                val: ConstVal::F64(0),
            }],
        ),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::ConstMismatch {
            ty: Type::I32,
            val: ConstVal::F64(0)
        }
    );
}

#[test]
fn bad_sqrt_on_int() {
    let e = Expr::unary(UnaryOp::Sqrt, c32(9), Type::I32);
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::IllegalOp {
            op: OpName::Unary(UnaryOp::Sqrt),
            ty: Type::I32
        }
    );
}

#[test]
fn bad_copysign_on_int() {
    let e = Expr::binary(BinaryOp::Copysign, c32(1), c32(2), Type::I32);
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::IllegalOp {
            op: OpName::Binary(BinaryOp::Copysign),
            ty: Type::I32
        }
    );
}

#[test]
fn bad_clz_and_shl_on_float() {
    let e = Expr::unary(UnaryOp::Clz, f32c(1.0), Type::F32);
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::IllegalOp {
            op: OpName::Unary(UnaryOp::Clz),
            ty: Type::F32
        }
    );
    let e = Expr::binary(BinaryOp::Shl, f32c(1.0), f32c(2.0), Type::F32);
    let k = err_at(
        func(vec![], vec![], vec![], vec![Op::Drop { val: e }]),
        &[0],
    );
    assert_eq!(
        k,
        VerifyErrorKind::IllegalOp {
            op: OpName::Binary(BinaryOp::Shl),
            ty: Type::F32
        }
    );
}

/// The error is reported at the nested path: body[1] (If), child 1 (else), op 0.
#[test]
fn bad_type_in_nested_body_reports_path() {
    let body = vec![
        Op::Nop,
        Op::If {
            cond: c32(1),
            then_body: vec![Op::Nop],
            else_body: vec![Op::Drop {
                val: Expr::unary(UnaryOp::Popcnt, f32c(1.0), Type::F32),
            }],
        },
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[1, 1, 0]);
    assert!(matches!(k, VerifyErrorKind::IllegalOp { .. }));
}

#[test]
fn bad_local_out_of_range() {
    let body = vec![
        Op::Nop,
        Op::LocalSet {
            idx: 2,
            val: c32(0),
        },
    ];
    let k = err_at(func(vec![Type::I32], vec![], vec![Type::I32], body), &[1]);
    assert_eq!(k, VerifyErrorKind::LocalOutOfRange { idx: 2, count: 2 });
    let body = vec![Op::Drop {
        val: Expr::LocalGet(5),
    }];
    let k = err_at(func(vec![], vec![], vec![], body), &[0]);
    assert_eq!(k, VerifyErrorKind::LocalOutOfRange { idx: 5, count: 0 });
}

#[test]
fn bad_local_set_type() {
    let body = vec![Op::LocalSet {
        idx: 0,
        val: Expr::Const {
            ty: Type::I64,
            val: ConstVal::I64(0),
        },
    }];
    let k = err_at(func(vec![], vec![], vec![Type::I32], body), &[0]);
    assert_eq!(
        k,
        VerifyErrorKind::TypeMismatch {
            expected: vec![Type::I32],
            got: Type::I64
        }
    );
}

#[test]
fn bad_write_immutable_global() {
    let mut m = module(vec![func(
        vec![],
        vec![],
        vec![],
        vec![
            Op::Nop,
            Op::GlobalSet {
                idx: 0,
                val: c32(1),
            },
        ],
    )]);
    m.globals.push(Global {
        ty: GlobalType {
            ty: Type::I32,
            mutable: false,
        },
        init: InitExpr::i32(0),
    });
    let e = verify_module(&m).unwrap_err();
    assert_eq!((e.func, e.at.as_slice()), (0, &[1usize][..]));
    assert_eq!(e.kind, VerifyErrorKind::ImmutableGlobal { idx: 0 });
}

#[test]
fn bad_call_signature() {
    // Imported function 0: (i32) -> (); the defined function is index 1.
    let mut mb = ModuleBuilder::new();
    let ty = mb.add_type(FunctionType {
        params: vec![Type::I32],
        results: vec![],
    });
    mb.import_function("env", "f", ty);
    mb.add_function(func(
        vec![],
        vec![],
        vec![],
        vec![Op::Call {
            func_idx: 0,
            args: vec![f32c(1.0)],
        }],
    ));
    let e = verify_module(&mb.build()).unwrap_err();
    assert_eq!((e.func, e.at.as_slice()), (1, &[0usize][..]));
    assert_eq!(
        e.kind,
        VerifyErrorKind::ArgMismatch {
            expected: vec![Type::I32],
            got: vec![Type::F32]
        }
    );
}

#[test]
fn bad_call_index_out_of_range() {
    let k = err_at(
        func(
            vec![],
            vec![],
            vec![],
            vec![Op::Call {
                func_idx: 7,
                args: vec![],
            }],
        ),
        &[0],
    );
    assert_eq!(k, VerifyErrorKind::FuncOutOfRange { idx: 7, count: 1 });
}

#[test]
fn bad_call_indirect() {
    let call = |table_idx| Op::CallIndirect {
        type_idx: 0,
        table_idx,
        callee: c32(0),
        args: vec![],
    };
    let mut m = module(vec![func(vec![], vec![], vec![], vec![call(0)])]);
    m.types.push(FunctionType {
        params: vec![Type::I64],
        results: vec![],
    });
    // No table yet.
    assert_eq!(
        verify_module(&m).unwrap_err().kind,
        VerifyErrorKind::TableOutOfRange { idx: 0, count: 0 }
    );
    m.tables.push(TableType { min: 1, max: None });
    let e = verify_module(&m).unwrap_err();
    assert_eq!(e.at, vec![0]);
    assert_eq!(
        e.kind,
        VerifyErrorKind::ArgMismatch {
            expected: vec![Type::I64],
            got: vec![]
        }
    );
}

#[test]
fn bad_throw_args() {
    let mut m = module(vec![func(
        vec![],
        vec![],
        vec![],
        vec![Op::Throw {
            tag_idx: 0,
            args: vec![f32c(0.0)],
        }],
    )]);
    assert_eq!(
        verify_module(&m).unwrap_err().kind,
        VerifyErrorKind::TagOutOfRange { idx: 0, count: 0 }
    );
    m.tags.push(Tag {
        params: vec![Type::I32],
    });
    let e = verify_module(&m).unwrap_err();
    assert_eq!(e.at, vec![0]);
    assert_eq!(
        e.kind,
        VerifyErrorKind::ArgMismatch {
            expected: vec![Type::I32],
            got: vec![Type::F32]
        }
    );
}

#[test]
fn bad_return_count() {
    let body = vec![Op::Return {
        vals: vec![c32(1), c32(2)],
    }];
    let k = err_at(func(vec![], vec![Type::I32], vec![], body), &[0]);
    assert_eq!(
        k,
        VerifyErrorKind::ReturnMismatch {
            expected: vec![Type::I32],
            got: vec![Type::I32, Type::I32]
        }
    );
}

#[test]
fn bad_return_missing_value() {
    let k = err_at(func(vec![], vec![Type::I32], vec![], vec![ret()]), &[0]);
    assert_eq!(
        k,
        VerifyErrorKind::ReturnMismatch {
            expected: vec![Type::I32],
            got: vec![]
        }
    );
}

#[test]
fn bad_falls_off_end_with_results() {
    let k = err_at(
        func(vec![], vec![Type::I32], vec![], vec![Op::Nop, Op::Nop]),
        &[1],
    );
    assert_eq!(k, VerifyErrorKind::MissingReturn);
}

#[test]
fn bad_undeclared_label() {
    let body = vec![
        label(0),
        Op::JmpIf {
            cond: c32(1),
            target: 9,
        },
        ret(),
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[1]);
    assert_eq!(k, VerifyErrorKind::UndeclaredLabel { label: 9 });
}

#[test]
fn bad_brtable_undeclared_default() {
    let body = vec![
        label(0),
        Op::BrTable {
            index: c32(0),
            targets: vec![0],
            default: 4,
        },
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[1]);
    assert_eq!(k, VerifyErrorKind::UndeclaredLabel { label: 4 });
}

#[test]
fn bad_duplicate_label() {
    let body = vec![
        label(3),
        Op::Block {
            body: vec![Op::Nop, label(3)],
        },
        ret(),
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[1, 0, 1]);
    assert_eq!(
        k,
        VerifyErrorKind::DuplicateLabel {
            label: 3,
            first: vec![0]
        }
    );
}

#[test]
fn bad_label_params() {
    let body = vec![
        Op::Nop,
        Op::Label {
            id: 0,
            params: vec![Type::I32],
        },
        ret(),
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[1]);
    assert_eq!(k, VerifyErrorKind::LabelParams { label: 0 });
}

/// The classic two-entry loop: entry -> B and entry -> A, A <-> B.
///   0: JmpIf p0, B    1: A:    2: Jmp B    3: B:    4: JmpIf p0, A    5: Return
/// The DFS goes 0 -> 3 -> 4 -> 1 -> 2 and meets B on the stack; B does not
/// dominate body[2] (A is reachable from the entry without B).
pub(super) fn irreducible_fixture() -> Function {
    let (a, b) = (0, 1);
    let body = vec![
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: b,
        },
        label(a),
        Op::Jmp { target: b },
        label(b),
        Op::JmpIf {
            cond: Expr::LocalGet(0),
            target: a,
        },
        ret(),
    ];
    func(vec![Type::I32], vec![], vec![], body)
}

#[test]
fn bad_irreducible_cfg() {
    let k = err_at(irreducible_fixture(), &[2]);
    assert_eq!(
        k,
        VerifyErrorKind::Irreducible {
            label: Some(1),
            target: vec![3]
        }
    );
}

#[test]
fn bad_jump_into_try() {
    let body = vec![
        Op::Jmp { target: 0 },
        Op::TryTable {
            body: vec![label(0), ret()],
            catches: vec![],
        },
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[0]);
    assert_eq!(k, VerifyErrorKind::JumpIntoTry { label: 0 });
}

/// From one try body into a sibling try body, and from a catch handler back
/// into its own try body: both enter a try from outside.
#[test]
fn bad_jump_between_try_bodies() {
    let body = vec![
        Op::TryTable {
            body: vec![Op::Jmp { target: 1 }],
            catches: vec![],
        },
        Op::TryTable {
            body: vec![label(1), ret()],
            catches: vec![],
        },
    ];
    let k = err_at(func(vec![], vec![], vec![], body), &[0, 0, 0]);
    assert_eq!(k, VerifyErrorKind::JumpIntoTry { label: 1 });

    let body = vec![Op::TryTable {
        body: vec![label(0), ret()],
        catches: vec![Catch {
            tag: Some(0),
            bind: vec![],
            body: vec![Op::Jmp { target: 0 }],
        }],
    }];
    let mut m = module(vec![func(vec![], vec![], vec![], body)]);
    m.tags.push(Tag { params: vec![] });
    let e = verify_module(&m).unwrap_err();
    assert_eq!(e.at, vec![0, 1, 0]);
    assert_eq!(e.kind, VerifyErrorKind::JumpIntoTry { label: 0 });
}

#[test]
fn bad_unlowered_markers() {
    let k = err_at(
        func(
            vec![],
            vec![],
            vec![],
            vec![Op::GotoIndirect { target: c32(0) }],
        ),
        &[0],
    );
    assert_eq!(k, VerifyErrorKind::UnloweredComputedGoto);
    let k = err_at(
        func(
            vec![],
            vec![],
            vec![Type::I32],
            vec![
                label(0),
                Op::LocalSet {
                    idx: 0,
                    val: Expr::LabelAddr(0),
                },
            ],
        ),
        &[1],
    );
    assert_eq!(k, VerifyErrorKind::UnloweredComputedGoto);
}

/// Errors carry the function index in the unified space, and the first
/// function in order wins.
#[test]
fn error_names_the_failing_function() {
    let good = func(vec![], vec![], vec![], vec![ret()]);
    let bad = func(
        vec![],
        vec![],
        vec![],
        vec![Op::Nop, Op::Nop, Op::Jmp { target: 0 }],
    );
    let e = verify_module(&module(vec![good.clone(), good, bad])).unwrap_err();
    assert_eq!((e.func, e.at), (2, vec![2]));
    assert_eq!(e.kind, VerifyErrorKind::UndeclaredLabel { label: 0 });
}

/// A data word that still waits for a computed-goto label number is a
/// pre-lowering marker like the two above: only lower_module can fill it in.
#[test]
fn data_label_fixup_is_an_unlowered_marker() {
    let body = vec![
        label(0),
        Op::LocalSet {
            idx: 0,
            val: Expr::LabelAddr(1),
        },
        label(1),
        ret(),
    ];
    let mut m = module(vec![func(vec![], vec![], vec![Type::I32], body)]);
    m.data.push(DataSegment {
        mode: SegmentMode::Passive,
        bytes: vec![0; 4],
    });
    m.data_label_fixups.push(DataLabelFixup {
        segment: 0,
        offset: 0,
        function: 0,
        label: 1,
    });
    let e = verify_module(&m).unwrap_err();
    assert_eq!(e.kind, VerifyErrorKind::UnloweredComputedGoto);
    assert_eq!(e.at, vec![]);
    // Lowering empties the list, and then the same module verifies.
    let lowered = crate::computed_goto::lower_module(&m).unwrap();
    assert!(lowered.data_label_fixups.is_empty());
}

// ── NJVM v2 verifier tests ──────────────────────────────────────────────────

use crate::{
    AbiField, AbiStructId, AbiStructLayout, AbiType, CallCSig, Endian, ExternFunc, ExternGlobal,
    SimdBinaryOp, SimdLaneShape, SimdLoadKind, SimdShiftOp, SimdTernaryOp, SimdUnaryOp, TargetKind,
    TargetLayout,
};

fn c64(v: i64) -> Expr {
    Expr::Const {
        ty: Type::I64,
        val: ConstVal::I64(v),
    }
}

fn ptr64(v: i64) -> Expr {
    Expr::Const {
        ty: Type::Ptr,
        val: ConstVal::I64(v),
    }
}

fn ptr32(v: i32) -> Expr {
    Expr::Const {
        ty: Type::Ptr,
        val: ConstVal::I32(v),
    }
}

fn v128c(b: u8) -> Expr {
    Expr::Const {
        ty: Type::V128,
        val: ConstVal::V128([b; 16]),
    }
}

fn module_with_layout(layout: TargetLayout, funcs: Vec<Function>) -> Module {
    let mut mb = ModuleBuilder::with_target_layout(layout);
    for f in funcs {
        mb.add_function(f);
    }
    mb.build()
}

#[test]
fn ok_v2_target_layouts() {
    for layout in [
        TargetLayout::wasm32(),
        TargetLayout::linux_x86_64(),
        TargetLayout::linux_arm64(),
        TargetLayout::darwin_arm64(),
        TargetLayout::ios_arm64(),
    ] {
        let m = module_with_layout(layout, vec![func(vec![], vec![], vec![], vec![Op::Nop])]);
        verify_module(&m).unwrap();
    }
}

#[test]
fn err_v2_invalid_target_layout() {
    let bad_wasm = TargetLayout {
        target: TargetKind::Wasm32,
        ptr_bytes: 8,
        ptr_align: 8,
        long_bytes: 8,
        endian: Endian::Little,
    };
    assert!(matches!(
        verify_module(&module_with_layout(bad_wasm, vec![])).unwrap_err().kind,
        VerifyErrorKind::InvalidTargetLayout { .. }
    ));

    let bad_native = TargetLayout {
        target: TargetKind::LinuxX86_64,
        ptr_bytes: 4,
        ptr_align: 4,
        long_bytes: 4,
        endian: Endian::Little,
    };
    assert!(matches!(
        verify_module(&module_with_layout(bad_native, vec![])).unwrap_err().kind,
        VerifyErrorKind::InvalidTargetLayout { .. }
    ));
}

#[test]
fn ok_and_err_v2_ptr_32_vs_64() {
    let f32 = func(
        vec![Type::Ptr],
        vec![Type::Ptr],
        vec![],
        vec![
            Op::Store {
                ty: MemType::Ptr,
                ptr: Expr::LocalGet(0),
                val: ptr32(16),
                offset: 0,
                align: 4,
            },
            Op::Return {
                vals: vec![Expr::Load {
                    ty: MemType::Ptr,
                    ptr: c32(0).boxed(),
                    offset: 0,
                    align: 4,
                }],
            },
        ],
    );
    verify_module(&module_with_layout(TargetLayout::wasm32(), vec![f32])).unwrap();

    let bad_wasm_ptr = func(
        vec![],
        vec![Type::Ptr],
        vec![],
        vec![Op::Return { vals: vec![ptr64(0)] }],
    );
    assert_eq!(
        verify_module(&module_with_layout(TargetLayout::wasm32(), vec![bad_wasm_ptr]))
            .unwrap_err()
            .kind,
        VerifyErrorKind::ConstMismatch {
            ty: Type::Ptr,
            val: ConstVal::I64(0),
        }
    );

    let f64 = func(
        vec![Type::Ptr],
        vec![Type::Ptr],
        vec![],
        vec![
            Op::Store {
                ty: MemType::Ptr,
                ptr: Expr::LocalGet(0),
                val: ptr64(0x1000),
                offset: 0,
                align: 8,
            },
            Op::Return {
                vals: vec![Expr::Load {
                    ty: MemType::Ptr,
                    ptr: Expr::LocalGet(0).boxed(),
                    offset: 0,
                    align: 8,
                }],
            },
        ],
    );
    verify_module(&module_with_layout(TargetLayout::linux_x86_64(), vec![f64])).unwrap();

    let bad_nat_const = func(
        vec![],
        vec![Type::Ptr],
        vec![],
        vec![Op::Return { vals: vec![ptr32(0)] }],
    );
    assert_eq!(
        verify_module(&module_with_layout(
            TargetLayout::linux_x86_64(),
            vec![bad_nat_const],
        ))
        .unwrap_err()
        .kind,
        VerifyErrorKind::ConstMismatch {
            ty: Type::Ptr,
            val: ConstVal::I32(0),
        }
    );

    let bad_nat_addr = func(
        vec![],
        vec![Type::I32],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::Load {
                ty: MemType::I32,
                ptr: c32(0).boxed(),
                offset: 0,
                align: 4,
            }],
        }],
    );
    assert_eq!(
        verify_module(&module_with_layout(
            TargetLayout::linux_arm64(),
            vec![bad_nat_addr],
        ))
        .unwrap_err()
        .kind,
        VerifyErrorKind::TypeMismatch {
            expected: vec![Type::Ptr],
            got: Type::I32,
        }
    );
}

#[test]
fn ok_v2_simd128_ops() {
    let v0 = Expr::LocalGet(0);
    let p = Expr::LocalGet(1);
    let splat = Expr::SimdSplat {
        shape: SimdLaneShape::I32x4,
        val: c32(7).boxed(),
    };
    let added = Expr::SimdBinary {
        op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
        lhs: v0.clone().boxed(),
        rhs: splat.boxed(),
    };
    let shifted = Expr::SimdShift {
        op: SimdShiftOp::Shl(SimdLaneShape::I32x4),
        vec: added.boxed(),
        shift: c32(2).boxed(),
    };
    let blended = Expr::SimdTernary {
        op: SimdTernaryOp::V128Bitselect,
        a: shifted.boxed(),
        b: v128c(0xff).boxed(),
        c: v0.clone().boxed(),
    };
    let shuf = Expr::SimdShuffle {
        lanes: [0, 1, 2, 3, 16, 17, 18, 19, 4, 5, 6, 7, 20, 21, 22, 23],
        lhs: blended.boxed(),
        rhs: v0.clone().boxed(),
    };
    let loaded = Expr::SimdLoadExt {
        kind: SimdLoadKind::Load32Splat,
        ptr: p.clone().boxed(),
        offset: 0,
        align: 4,
    };
    let load_lane = Expr::SimdLoadLane {
        width_bits: 32,
        lane: 2,
        ptr: p.clone().boxed(),
        vec: loaded.boxed(),
        offset: 0,
        align: 4,
    };
    let replaced = Expr::SimdReplaceLane {
        shape: SimdLaneShape::I32x4,
        lane: 3,
        vec: load_lane.boxed(),
        val: Expr::SimdUnary {
            op: SimdUnaryOp::AllTrue(SimdLaneShape::I32x4),
            val: shuf.boxed(),
        }
        .boxed(),
    };
    let extracted = Expr::SimdExtractLane {
        shape: SimdLaneShape::I32x4,
        signed: true,
        lane: 3,
        vec: replaced.clone().boxed(),
    };
    let f = func(
        vec![Type::V128, Type::Ptr],
        vec![Type::I32],
        vec![],
        vec![
            Op::Store {
                ty: MemType::V128,
                ptr: p.clone(),
                val: replaced,
                offset: 0,
                align: 16,
            },
            Op::SimdStoreLane {
                width_bits: 64,
                lane: 1,
                ptr: p,
                vec: v0,
                offset: 0,
                align: 8,
            },
            Op::Return { vals: vec![extracted] },
        ],
    );
    verify_module(&module_with_layout(TargetLayout::linux_x86_64(), vec![f])).unwrap();
}

#[test]
fn err_v2_simd128_validation() {
    let bad_lane = func(
        vec![Type::V128],
        vec![Type::I32],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::SimdExtractLane {
                shape: SimdLaneShape::I32x4,
                signed: false,
                lane: 4,
                vec: Expr::LocalGet(0).boxed(),
            }],
        }],
    );
    assert_eq!(
        err_at(bad_lane, &[0]),
        VerifyErrorKind::SimdLaneOutOfRange {
            lane: 4,
            max_lanes: 4,
        }
    );

    let bad_shuf = func(
        vec![Type::V128],
        vec![Type::V128],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::SimdShuffle {
                lanes: [32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                lhs: Expr::LocalGet(0).boxed(),
                rhs: Expr::LocalGet(0).boxed(),
            }],
        }],
    );
    assert_eq!(
        err_at(bad_shuf, &[0]),
        VerifyErrorKind::SimdLaneOutOfRange {
            lane: 32,
            max_lanes: 32,
        }
    );

    let bad_ty = func(
        vec![Type::I32],
        vec![Type::V128],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::SimdUnary {
                op: SimdUnaryOp::V128Not,
                val: Expr::LocalGet(0).boxed(),
            }],
        }],
    );
    assert_eq!(
        err_at(bad_ty, &[0]),
        VerifyErrorKind::SimdTypeMismatch {
            expected: Type::V128,
            got: Type::I32,
        }
    );

    let bad_mul = func(
        vec![Type::V128],
        vec![Type::V128],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::SimdBinary {
                op: SimdBinaryOp::Mul(SimdLaneShape::I8x16),
                lhs: Expr::LocalGet(0).boxed(),
                rhs: Expr::LocalGet(0).boxed(),
            }],
        }],
    );
    assert_eq!(
        err_at(bad_mul, &[0]),
        VerifyErrorKind::IllegalOp {
            op: OpName::SimdBinary(SimdBinaryOp::Mul(SimdLaneShape::I8x16)),
            ty: Type::V128,
        }
    );

    let bad_scalar = func(
        vec![Type::V128],
        vec![Type::V128],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::binary(
                BinaryOp::Add,
                Expr::LocalGet(0),
                Expr::LocalGet(0),
                Type::V128,
            )],
        }],
    );
    assert_eq!(
        err_at(bad_scalar, &[0]),
        VerifyErrorKind::IllegalOp {
            op: OpName::Binary(BinaryOp::Add),
            ty: Type::V128,
        }
    );
}

#[test]
fn ok_and_err_v2_extern_globals() {
    let mut mb = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    let stdout_id = mb.add_extern_global(ExternGlobal {
        name: "stdout".into(),
        ty: Type::Ptr,
        mutable: false,
        size: 8,
        align: 8,
    });
    let errno_id = mb.add_extern_global(ExternGlobal {
        name: "my_global".into(),
        ty: Type::I32,
        mutable: true,
        size: 4,
        align: 4,
    });
    mb.add_function(func(
        vec![],
        vec![Type::Ptr],
        vec![],
        vec![
            Op::Store {
                ty: MemType::I32,
                ptr: Expr::ExternGlobalAddr(errno_id),
                val: c32(42),
                offset: 0,
                align: 4,
            },
            Op::Return {
                vals: vec![Expr::Load {
                    ty: MemType::Ptr,
                    ptr: Expr::ExternGlobalAddr(stdout_id).boxed(),
                    offset: 0,
                    align: 8,
                }],
            },
        ],
    ));
    verify_module(&mb.build()).unwrap();

    let mut mb2 = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    let ro_id = mb2.add_extern_global(ExternGlobal {
        name: "stdout".into(),
        ty: Type::Ptr,
        mutable: false,
        size: 8,
        align: 8,
    });
    mb2.add_function(func(
        vec![],
        vec![],
        vec![],
        vec![Op::Store {
            ty: MemType::Ptr,
            ptr: Expr::ExternGlobalAddr(ro_id),
            val: ptr64(0),
            offset: 0,
            align: 8,
        }],
    ));
    assert_eq!(
        verify_module(&mb2.build()).unwrap_err().kind,
        VerifyErrorKind::ImmutableGlobal { idx: ro_id }
    );

    let bad_oob = func(
        vec![],
        vec![Type::Ptr],
        vec![],
        vec![Op::Return {
            vals: vec![Expr::ExternGlobalAddr(0)],
        }],
    );
    assert_eq!(
        err_at(bad_oob, &[0]),
        VerifyErrorKind::ExternGlobalOutOfRange { idx: 0, count: 0 }
    );
}

#[test]
fn ok_and_err_v2_call_c_and_abi_structs() {
    let mut mb = ModuleBuilder::with_target_layout(TargetLayout::darwin_arm64());
    let div_t = mb.add_abi_struct(AbiStructLayout {
        size: 8,
        align: 4,
        fields: vec![
            AbiField {
                offset: 0,
                ty: AbiType::I32,
            },
            AbiField {
                offset: 4,
                ty: AbiType::I32,
            },
        ],
    });
    let div_sig = mb.add_call_c_sig(CallCSig {
        params: vec![AbiType::I32, AbiType::I32],
        ret: AbiType::Struct(div_t),
        fixed_args: None,
    });
    let printf_base = mb.add_call_c_sig(CallCSig {
        params: vec![AbiType::Ptr],
        ret: AbiType::I32,
        fixed_args: Some(1),
    });
    let printf_callsite = mb.add_call_c_sig(CallCSig {
        params: vec![AbiType::Ptr, AbiType::I32, AbiType::F64],
        ret: AbiType::I32,
        fixed_args: Some(1),
    });
    let pass_struct_sig = mb.add_call_c_sig(CallCSig {
        params: vec![AbiType::Struct(div_t)],
        ret: AbiType::Void,
        fixed_args: None,
    });
    let div_fn = mb.add_extern_func(ExternFunc {
        name: "div".into(),
        sig: div_sig,
    });
    let printf_fn = mb.add_extern_func(ExternFunc {
        name: "printf".into(),
        sig: printf_base,
    });
    mb.add_function(func(
        vec![Type::Ptr, Type::Ptr],
        vec![Type::I32],
        vec![Type::I32],
        vec![
            Op::CallC {
                func_idx: div_fn,
                sig_override: None,
                args: vec![c32(10), c32(3)],
                sret_dst: Some(Expr::LocalGet(0)),
                ret_local: None,
            },
            Op::CallCIndirect {
                sig_idx: pass_struct_sig,
                callee: Expr::LocalGet(1),
                args: vec![Expr::LocalGet(0)],
                sret_dst: None,
                ret_local: None,
            },
            Op::CallC {
                func_idx: printf_fn,
                sig_override: Some(printf_callsite),
                args: vec![
                    Expr::LocalGet(0),
                    c32(1),
                    Expr::Const {
                        ty: Type::F64,
                        val: ConstVal::f64(2.5),
                    },
                ],
                sret_dst: None,
                ret_local: Some(2),
            },
            Op::Return {
                vals: vec![Expr::CallC {
                    func_idx: printf_fn,
                    sig_override: Some(printf_callsite),
                    args: vec![
                        Expr::LocalGet(0),
                        c32(1),
                        Expr::Const {
                            ty: Type::F64,
                            val: ConstVal::f64(2.5),
                        },
                    ],
                }],
            },
        ],
    ));
    verify_module(&mb.build()).unwrap();

    let mut mb_bad = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    let st = mb_bad.add_abi_struct(AbiStructLayout {
        size: 8,
        align: 4,
        fields: vec![AbiField {
            offset: 0,
            ty: AbiType::I32,
        }],
    });
    let sig = mb_bad.add_call_c_sig(CallCSig {
        params: vec![],
        ret: AbiType::Struct(st),
        fixed_args: None,
    });
    let fidx = mb_bad.add_extern_func(ExternFunc {
        name: "f".into(),
        sig,
    });
    mb_bad.add_function(func(
        vec![],
        vec![],
        vec![],
        vec![Op::CallC {
            func_idx: fidx,
            sig_override: None,
            args: vec![],
            sret_dst: None,
            ret_local: None,
        }],
    ));
    assert_eq!(
        verify_module(&mb_bad.build()).unwrap_err().kind,
        VerifyErrorKind::CallCSretMismatch
    );

    let mut mb_cyc = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    mb_cyc.add_abi_struct(AbiStructLayout {
        size: 8,
        align: 8,
        fields: vec![AbiField {
            offset: 0,
            ty: AbiType::Struct(AbiStructId(1)),
        }],
    });
    mb_cyc.add_abi_struct(AbiStructLayout {
        size: 8,
        align: 8,
        fields: vec![AbiField {
            offset: 0,
            ty: AbiType::Struct(AbiStructId(0)),
        }],
    });
    assert_eq!(
        verify_module(&mb_cyc.build()).unwrap_err().kind,
        VerifyErrorKind::AbiStructCycle { id: AbiStructId(0) }
    );

    let mut mb_ovf = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    mb_ovf.add_abi_struct(AbiStructLayout {
        size: 4,
        align: 4,
        fields: vec![AbiField {
            offset: 0,
            ty: AbiType::I64,
        }],
    });
    assert_eq!(
        verify_module(&mb_ovf.build()).unwrap_err().kind,
        VerifyErrorKind::AbiStructInvalidLayout { id: AbiStructId(0) }
    );

    let mut mb_va = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    mb_va.add_call_c_sig(CallCSig {
        params: vec![AbiType::Ptr],
        ret: AbiType::I32,
        fixed_args: Some(2),
    });
    assert_eq!(
        verify_module(&mb_va.build()).unwrap_err().kind,
        VerifyErrorKind::CallCFixedArgsOutOfRange {
            fixed_args: 2,
            param_count: 1,
        }
    );

    let mut mb_arg = ModuleBuilder::with_target_layout(TargetLayout::linux_x86_64());
    let s_id = mb_arg.add_call_c_sig(CallCSig {
        params: vec![AbiType::Ptr],
        ret: AbiType::Void,
        fixed_args: None,
    });
    let fn_id = mb_arg.add_extern_func(ExternFunc {
        name: "puts".into(),
        sig: s_id,
    });
    mb_arg.add_function(func(
        vec![],
        vec![],
        vec![],
        vec![Op::CallC {
            func_idx: fn_id,
            sig_override: None,
            args: vec![c32(0)],
            sret_dst: None,
            ret_local: None,
        }],
    ));
    assert_eq!(
        verify_module(&mb_arg.build()).unwrap_err().kind,
        VerifyErrorKind::CallCArgMismatch {
            arg_index: 0,
            expected: AbiType::Ptr,
            got: Type::I32,
        }
    );
}

#[test]
fn ok_and_err_v2_syscall() {
    let sys_fn = || {
        func(
            vec![Type::Ptr],
            vec![Type::I64],
            vec![Type::I64],
            vec![
                Op::Syscall {
                    nr: c64(1),
                    args: vec![c64(1), Expr::LocalGet(0), c64(5)],
                    dest: Some(1),
                },
                Op::Return {
                    vals: vec![Expr::LocalGet(1)],
                },
            ],
        )
    };

    verify_module(&module_with_layout(TargetLayout::linux_x86_64(), vec![sys_fn()])).unwrap();
    verify_module(&module_with_layout(TargetLayout::linux_arm64(), vec![sys_fn()])).unwrap();

    for layout in [
        TargetLayout::wasm32(),
        TargetLayout::darwin_arm64(),
        TargetLayout::ios_arm64(),
    ] {
        assert_eq!(
            verify_module(&module_with_layout(layout, vec![sys_fn()]))
                .unwrap_err()
                .kind,
            VerifyErrorKind::DisallowedSyscall {
                target: layout.target,
            }
        );
    }

    let too_many = func(
        vec![],
        vec![],
        vec![],
        vec![Op::Syscall {
            nr: c64(0),
            args: vec![c64(0), c64(1), c64(2), c64(3), c64(4), c64(5), c64(6)],
            dest: None,
        }],
    );
    assert_eq!(
        verify_module(&module_with_layout(TargetLayout::linux_x86_64(), vec![too_many]))
            .unwrap_err()
            .kind,
        VerifyErrorKind::SyscallArgCount { got: 7 }
    );
}
