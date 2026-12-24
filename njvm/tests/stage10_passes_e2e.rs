#![cfg(all(
    feature = "jit",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use codegen_core::middle::optimize_ssa_program;
use codegen_core::{OptimizationLevel, TargetSpec};
use jit_core::{dlsym::HostProcess, LoadedArtifact};
use njvm_ir::{
    BinaryOp, ConstVal, Export, ExportKind, Expr, Function, Module, Op, TargetLayout, Type,
};

fn host_target_and_layout() -> (TargetSpec, TargetLayout) {
    #[cfg(target_arch = "x86_64")]
    {
        (
            TargetSpec::linux_x86_64_native(),
            TargetLayout::linux_x86_64(),
        )
    }
    #[cfg(target_arch = "aarch64")]
    {
        (TargetSpec::linux_arm64_native(), TargetLayout::linux_arm64())
    }
}

fn c_i32(v: i32) -> Expr {
    Expr::Const {
        ty: Type::I32,
        val: ConstVal::I32(v),
    }
}

fn bin(op: BinaryOp, a: Expr, b: Expr) -> Expr {
    Expr::Binary {
        op,
        lhs: Box::new(a),
        rhs: Box::new(b),
        ty: Type::I32,
    }
}

fn build_passes_module(layout: TargetLayout) -> Module {
    let mut m = Module::new();
    m.target_layout = layout;

    // Function 0: leaf helper add_const(x) = x + 5 (tests inlining at O2)
    let mut f_leaf = Function::new(vec![Type::I32], vec![Type::I32], vec![Type::I32]);
    f_leaf.body = vec![Op::Return {
        vals: vec![bin(BinaryOp::Add, Expr::LocalGet(0), c_i32(5))],
    }];
    m.functions.push(f_leaf);

    // Function 1: exercises fold, copy-prop (x+0, x*1, x-32 counterexample), CSE ((x+y)*(x+y)),
    // CFG simplify / jump threading, LICM (invariant a*b inside loop), and call to leaf helper.
    let mut f_main = Function::new(
        vec![Type::I32, Type::I32, Type::I32],
        vec![Type::I32],
        vec![Type::I32; 8],
    );
    // locals: 0=x, 1=y, 2=n, 3=i, 4=acc, 5=tmp1, 6=tmp2, 7=helper_res
    f_main.body = vec![
        // Copy-prop identities: tmp1 = (x + 0) * 1
        Op::LocalSet {
            idx: 5,
            val: bin(
                BinaryOp::Mul,
                bin(BinaryOp::Add, Expr::LocalGet(0), c_i32(0)),
                c_i32(1),
            ),
        },
        // Local CSE: (tmp1 + y) + (tmp1 + y)
        Op::LocalSet {
            idx: 6,
            val: bin(
                BinaryOp::Add,
                bin(BinaryOp::Add, Expr::LocalGet(5), Expr::LocalGet(1)),
                bin(BinaryOp::Add, Expr::LocalGet(5), Expr::LocalGet(1)),
            ),
        },
        // Constant branch fold + empty forwarder jump threading
        Op::JmpIf {
            cond: bin(BinaryOp::Add, c_i32(2), c_i32(3)),
            target: 1,
        },
        Op::LocalSet {
            idx: 6,
            val: c_i32(-999),
        },
        Op::Label {
            id: 1,
            params: vec![],
        },
        Op::Jmp { target: 2 },
        Op::Label {
            id: 2,
            params: vec![],
        },
        // Loop with invariant x * y (LICM candidate)
        Op::LocalSet {
            idx: 3,
            val: c_i32(0),
        },
        Op::LocalSet {
            idx: 4,
            val: Expr::LocalGet(6),
        },
        Op::Label {
            id: 3,
            params: vec![],
        },
        Op::JmpIf {
            cond: bin(BinaryOp::Ge, Expr::LocalGet(3), Expr::LocalGet(2)),
            target: 4,
        },
        Op::LocalSet {
            idx: 4,
            val: bin(
                BinaryOp::Add,
                Expr::LocalGet(4),
                bin(BinaryOp::Mul, Expr::LocalGet(0), Expr::LocalGet(1)),
            ),
        },
        Op::LocalSet {
            idx: 3,
            val: bin(BinaryOp::Add, Expr::LocalGet(3), c_i32(1)),
        },
        Op::Jmp { target: 3 },
        Op::Label {
            id: 4,
            params: vec![],
        },
        // Call leaf helper (inlining candidate at O2) + counterexample (acc - 32)
        Op::LocalSet {
            idx: 7,
            val: Expr::Call {
                func_idx: 0,
                args: vec![Expr::LocalGet(4)],
            },
        },
        Op::Return {
            vals: vec![bin(BinaryOp::Sub, Expr::LocalGet(7), c_i32(32))],
        },
    ];
    m.functions.push(f_main);
    m.exports.push(Export {
        name: "run_all".into(),
        kind: ExportKind::Function,
        index: 1,
    });
    m
}

#[test]
fn njvm_frontend_shared_passes_ir_and_runtime_o0_through_o3() {
    let (target, layout) = host_target_and_layout();
    let module = build_passes_module(layout);

    // Check before/after shared SSA IR directly on O0 lowered SSA
    let ssa_o0 = njvm::lower_to_ssa(target, &module, OptimizationLevel::O0).unwrap();
    let mut ssa_opt = ssa_o0.functions[1].program.clone();
    let before_ops: usize = ssa_opt.blocks.iter().map(|b| b.ops.len()).sum();
    let before_blocks = ssa_opt.blocks.len();
    optimize_ssa_program(&mut ssa_opt, OptimizationLevel::O2);
    let after_ops: usize = ssa_opt.blocks.iter().map(|b| b.ops.len()).sum();
    let after_blocks = ssa_opt.blocks.len();
    assert!(
        after_ops < before_ops || after_blocks < before_blocks,
        "shared SSA optimizer should reduce ops/blocks on NJVM function: before=({before_blocks} blks, {before_ops} ops), after=({after_blocks} blks, {after_ops} ops)"
    );

    // Execute across O0..O3 on NJVM JIT and verify identical exact results.
    // Expected: tmp1=x, tmp2=2*(x+y), loop adds n*(x*y), helper adds 5, then -32.
    let expected = |x: i32, y: i32, n: i32| -> i32 { 2 * (x + y) + n * (x * y) + 5 - 32 };
    let host = HostProcess::open().unwrap();
    for level in [
        OptimizationLevel::O0,
        OptimizationLevel::O1,
        OptimizationLevel::O2,
        OptimizationLevel::O3,
    ] {
        let artifact = njvm::compile_artifact(target, &module, level, None).unwrap();
        let loaded = LoadedArtifact::load(&artifact, &host).unwrap();
        let sym = loaded.symbol_addr("run_all").unwrap();
        let func: extern "C" fn(i32, i32, i32) -> i32 = unsafe { core::mem::transmute(sym) };
        for (x, y, n) in [(3, 4, 10), (10, -2, 5), (0, 7, 0), (100, 3, 2)] {
            assert_eq!(
                func(x, y, n),
                expected(x, y, n),
                "NJVM JIT mismatch at {level:?} for ({x},{y},{n})"
            );
        }
    }
}
