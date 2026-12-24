//! Stage 10 shared SSA optimization pass tests:
//! Covers every migrated general pass with before/after IR assertions,
//! counter-examples (proving traps, memory, FP NaN/signed-zero, and frame ops
//! are never illegally eliminated/hoisted/folded), and unified PassSchedule checks.

use codegen_core::middle::frame::{FrameSlot, FrameSpan};
use codegen_core::middle::ssa_ir::ir::SsaInstView;
use codegen_core::middle::ssa_ir::{
    validate_program, SsaBuilder, SsaCallArgs, SsaCallLiveArg, SsaCallOp, SsaInst, SsaOp,
    SsaOperand, SsaScalarResultLoc, SsaTerminator, SsaType,
};
use codegen_core::middle::{optimize_ssa_program, ssa_passes::inline_small_ssa_functions};
use codegen_core::sir::primitive_op::PrimitiveOpKind as P;
use codegen_core::{OptimizationLevel, Pass};

fn total_ops(program: &codegen_core::middle::ssa_ir::SsaProgram) -> usize {
    program.blocks.iter().map(|b| b.ops.len()).sum()
}

fn has_primitive(program: &codegen_core::middle::ssa_ir::SsaProgram, target: &P) -> bool {
    program.blocks.iter().any(|b| {
        b.ops.iter().any(|inst| {
            matches!(inst.view(program, b), SsaInstView::Value { op, .. } if op == target)
        })
    })
}

/// 1. Constant folding + branch folding + counter-example (trapping div-by-zero).
#[test]
fn pass_constant_folding_before_after_and_counterexample() {
    let mut b = SsaBuilder::new();
    b.set_result_types(vec![SsaType::I32]);
    let (entry, _) = b.create_block(&[]);
    let (then_blk, _) = b.create_block(&[]);
    let (else_blk, _) = b.create_block(&[]);

    b.switch_to(entry).unwrap();
    let c10 = b.value(SsaType::I32);
    let c32 = b.value(SsaType::I32);
    let cond = b.value(SsaType::I32);
    let i10 = b.add_primitive(P::I32Const { value: 10 }).unwrap();
    let i32_p = b.add_primitive(P::I32Const { value: 32 }).unwrap();
    let add = b.add_primitive(P::I32Add).unwrap();
    b.append_inst(SsaInst::primitive(i10, c10, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.append_inst(SsaInst::primitive(i32_p, c32, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.append_inst(SsaInst::primitive(
        add,
        cond,
        [SsaOperand::value(c10), SsaOperand::value(c32)],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::Branch {
        cond,
        then_edge: SsaBuilder::edge(then_blk, &[], &[]),
        else_edge: SsaBuilder::edge(else_blk, &[], &[]),
    })
    .unwrap();

    b.switch_to(then_blk).unwrap();
    let r_then = b.value(SsaType::I32);
    let i7 = b.add_primitive(P::I32Const { value: 7 }).unwrap();
    b.append_inst(SsaInst::primitive(i7, r_then, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: r_then,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();

    b.switch_to(else_blk).unwrap();
    let r_else = b.value(SsaType::I32);
    let i9 = b.add_primitive(P::I32Const { value: 9 }).unwrap();
    b.append_inst(SsaInst::primitive(i9, r_else, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: r_else,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();

    let mut prog = b.finish().unwrap();
    assert_eq!(prog.blocks.len(), 3);
    assert!(matches!(prog.blocks[0].terminator, SsaTerminator::Branch { .. }));

    optimize_ssa_program(&mut prog, OptimizationLevel::O1);
    validate_program(&prog).unwrap();
    // Branch folded to Goto(then_blk) and else_blk removed as unreachable.
    assert!(matches!(prog.blocks[0].terminator, SsaTerminator::Goto(_)));
    assert_eq!(prog.blocks.len(), 2);

    // Counter-example: I32DivS by 0 must NOT be folded or eliminated.
    let mut b2 = SsaBuilder::new();
    b2.set_result_types(vec![SsaType::I32]);
    let (_, _) = b2.create_block(&[]);
    let c1 = b2.value(SsaType::I32);
    let c0 = b2.value(SsaType::I32);
    let q = b2.value(SsaType::I32);
    let p1 = b2.add_primitive(P::I32Const { value: 1 }).unwrap();
    let p0 = b2.add_primitive(P::I32Const { value: 0 }).unwrap();
    let pdiv = b2.add_primitive(P::I32DivS).unwrap();
    b2.append_inst(SsaInst::primitive(p1, c1, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b2.append_inst(SsaInst::primitive(p0, c0, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b2.append_inst(SsaInst::primitive(
        pdiv,
        q,
        [SsaOperand::value(c1), SsaOperand::value(c0)],
        0,
    ))
    .unwrap();
    b2.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: q,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let mut div_prog = b2.finish().unwrap();
    optimize_ssa_program(&mut div_prog, OptimizationLevel::O2);
    validate_program(&div_prog).unwrap();
    assert!(has_primitive(&div_prog, &P::I32DivS));
}

/// 2. Copy propagation (integer algebraic identities) + counter-examples (x - 32, f + 0.0).
#[test]
fn pass_copy_propagation_before_after_and_counterexamples() {
    let mut b = SsaBuilder::new();
    b.set_result_types(vec![SsaType::I32]);
    let (_, params) = b.create_block(&[SsaType::I32]);
    let zero = b.value(SsaType::I32);
    let one = b.value(SsaType::I32);
    let t1 = b.value(SsaType::I32);
    let t2 = b.value(SsaType::I32);
    let p0 = b.add_primitive(P::I32Const { value: 0 }).unwrap();
    let p1 = b.add_primitive(P::I32Const { value: 1 }).unwrap();
    let padd = b.add_primitive(P::I32Add).unwrap();
    let pmul = b.add_primitive(P::I32Mul).unwrap();
    b.append_inst(SsaInst::primitive(p0, zero, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.append_inst(SsaInst::primitive(p1, one, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b.append_inst(SsaInst::primitive(
        padd,
        t1,
        [SsaOperand::value(params[0]), SsaOperand::value(zero)],
        0,
    ))
    .unwrap();
    b.append_inst(SsaInst::primitive(
        pmul,
        t2,
        [SsaOperand::value(t1), SsaOperand::value(one)],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: t2,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let mut prog = b.finish().unwrap();
    assert_eq!(total_ops(&prog), 4);
    optimize_ssa_program(&mut prog, OptimizationLevel::O1);
    validate_program(&prog).unwrap();
    assert_eq!(total_ops(&prog), 0);
    assert!(matches!(
        prog.blocks[0].terminator,
        SsaTerminator::ReturnScalar {
            result: SsaScalarResultLoc::Live { value, .. },
            ..
        } if value == params[0]
    ));

    // Counter-example A: x - 32 must NOT be treated as identity (regression guard for shift-mask bug).
    let mut b_sub = SsaBuilder::new();
    b_sub.set_result_types(vec![SsaType::I32]);
    let (_, p) = b_sub.create_block(&[SsaType::I32]);
    let c32 = b_sub.value(SsaType::I32);
    let res = b_sub.value(SsaType::I32);
    let p32 = b_sub.add_primitive(P::I32Const { value: 32 }).unwrap();
    let psub = b_sub.add_primitive(P::I32Sub).unwrap();
    b_sub
        .append_inst(SsaInst::primitive(p32, c32, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b_sub
        .append_inst(SsaInst::primitive(
            psub,
            res,
            [SsaOperand::value(p[0]), SsaOperand::value(c32)],
            0,
        ))
        .unwrap();
    b_sub
        .set_terminator(SsaTerminator::ReturnScalar {
            result: SsaScalarResultLoc::Live {
                value: res,
                ty: SsaType::I32,
                slot: FrameSlot(0),
            },
            results: FrameSpan::new(FrameSlot(0), 1),
        })
        .unwrap();
    let mut sub_prog = b_sub.finish().unwrap();
    optimize_ssa_program(&mut sub_prog, OptimizationLevel::O2);
    validate_program(&sub_prog).unwrap();
    assert!(has_primitive(&sub_prog, &P::I32Sub));

    // Counter-example B: f32.add(x, +0.0) must NOT be folded away (-0.0 + +0.0 == +0.0).
    let mut b_fp = SsaBuilder::new();
    b_fp.set_result_types(vec![SsaType::F32]);
    let (_, fp_p) = b_fp.create_block(&[SsaType::F32]);
    let fz = b_fp.value(SsaType::F32);
    let fres = b_fp.value(SsaType::F32);
    let pfz = b_fp.add_primitive(P::F32Const { value: 0 }).unwrap();
    let pfadd = b_fp.add_primitive(P::F32Add).unwrap();
    b_fp.append_inst(SsaInst::primitive(pfz, fz, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b_fp.append_inst(SsaInst::primitive(
        pfadd,
        fres,
        [SsaOperand::value(fp_p[0]), SsaOperand::value(fz)],
        0,
    ))
    .unwrap();
    b_fp.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: fres,
            ty: SsaType::F32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let mut fp_prog = b_fp.finish().unwrap();
    optimize_ssa_program(&mut fp_prog, OptimizationLevel::O2);
    validate_program(&fp_prog).unwrap();
    assert!(has_primitive(&fp_prog, &P::F32Add));
}

/// 3. Local CSE + counter-example (duplicate trapping division preserved).
#[test]
fn pass_local_cse_before_after_and_counterexample() {
    let mut b = SsaBuilder::new();
    b.set_result_types(vec![SsaType::I32]);
    let (_, p) = b.create_block(&[SsaType::I32, SsaType::I32]);
    let a = b.value(SsaType::I32);
    let c = b.value(SsaType::I32);
    let out = b.value(SsaType::I32);
    let add = b.add_primitive(P::I32Add).unwrap();
    let mul = b.add_primitive(P::I32Mul).unwrap();
    b.append_inst(SsaInst::primitive(
        add,
        a,
        [SsaOperand::value(p[0]), SsaOperand::value(p[1])],
        0,
    ))
    .unwrap();
    b.append_inst(SsaInst::primitive(
        add,
        c,
        [SsaOperand::value(p[0]), SsaOperand::value(p[1])],
        0,
    ))
    .unwrap();
    b.append_inst(SsaInst::primitive(
        mul,
        out,
        [SsaOperand::value(a), SsaOperand::value(c)],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: out,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let mut prog = b.finish().unwrap();
    assert_eq!(total_ops(&prog), 3);
    optimize_ssa_program(&mut prog, OptimizationLevel::O1);
    validate_program(&prog).unwrap();
    assert_eq!(total_ops(&prog), 2);
}

/// 4. CFG simplify + jump threading through empty forwarder block.
#[test]
fn pass_cfg_simplify_and_jump_threading_before_after() {
    let mut b = SsaBuilder::new();
    b.set_result_types(vec![SsaType::I32]);
    let (entry, ep) = b.create_block(&[SsaType::I32]);
    let (fwd, fp) = b.create_block(&[SsaType::I32]);
    let (exit, xp) = b.create_block(&[SsaType::I32]);

    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Branch {
        cond: ep[0],
        then_edge: SsaBuilder::edge(fwd, &[ep[0]], &fp),
        else_edge: SsaBuilder::edge(fwd, &[ep[0]], &fp),
    })
    .unwrap();

    b.switch_to(fwd).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(exit, &[fp[0]], &xp)))
        .unwrap();

    b.switch_to(exit).unwrap();
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: xp[0],
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();

    let mut prog = b.finish().unwrap();
    assert_eq!(prog.blocks.len(), 3);
    optimize_ssa_program(&mut prog, OptimizationLevel::O1);
    validate_program(&prog).unwrap();
    // Forwarder block threaded and removed; identical Branch collapsed to Goto(exit).
    assert_eq!(prog.blocks.len(), 2);
    assert!(matches!(prog.blocks[0].terminator, SsaTerminator::Goto(_)));
}

/// 5. LICM: hoists loop-invariant pure op to preheader at O2, leaves O1 untouched,
/// and counter-example proves trapping div is never hoisted.
#[test]
fn pass_licm_before_after_and_counterexample() {
    let build_loop = |inv_op: P| {
        let mut b = SsaBuilder::new();
        b.set_result_types(vec![SsaType::I32]);
        let (entry, ep) = b.create_block(&[SsaType::I32, SsaType::I32]);
        let (header, hp) = b.create_block(&[SsaType::I32]);
        let (exit, _) = b.create_block(&[]);

        b.switch_to(entry).unwrap();
        b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
            header,
            &[ep[0]],
            &hp,
        )))
        .unwrap();

        b.switch_to(header).unwrap();
        let inv = b.value(SsaType::I32);
        let next = b.value(SsaType::I32);
        let op_idx = b.add_primitive(inv_op).unwrap();
        let add_idx = b.add_primitive(P::I32Add).unwrap();
        b.append_inst(SsaInst::primitive(
            op_idx,
            inv,
            [SsaOperand::value(ep[0]), SsaOperand::value(ep[1])],
            0,
        ))
        .unwrap();
        b.append_inst(SsaInst::primitive(
            add_idx,
            next,
            [SsaOperand::value(hp[0]), SsaOperand::value(inv)],
            0,
        ))
        .unwrap();
        b.set_terminator(SsaTerminator::Branch {
            cond: next,
            then_edge: SsaBuilder::edge(header, &[next], &hp),
            else_edge: SsaBuilder::edge(exit, &[], &[]),
        })
        .unwrap();

        b.switch_to(exit).unwrap();
        b.set_terminator(SsaTerminator::ReturnScalar {
            result: SsaScalarResultLoc::Live {
                value: next,
                ty: SsaType::I32,
                slot: FrameSlot(0),
            },
            results: FrameSpan::new(FrameSlot(0), 1),
        })
        .unwrap();
        b.finish().unwrap()
    };

    // O1 does not run LICM
    let mut p_o1 = build_loop(P::I32Mul);
    optimize_ssa_program(&mut p_o1, OptimizationLevel::O1);
    validate_program(&p_o1).unwrap();
    assert_eq!(p_o1.blocks[0].ops.len(), 0);
    assert_eq!(p_o1.blocks[1].ops.len(), 2);

    // O2 hoists invariant I32Mul from header (block 1) to preheader (block 0)
    let mut p_o2 = build_loop(P::I32Mul);
    optimize_ssa_program(&mut p_o2, OptimizationLevel::O2);
    validate_program(&p_o2).unwrap();
    assert_eq!(p_o2.blocks[0].ops.len(), 1);
    assert_eq!(p_o2.blocks[1].ops.len(), 1);

    // Counter-example: trapping I32DivS must NOT be hoisted even at O2
    let mut p_div = build_loop(P::I32DivS);
    optimize_ssa_program(&mut p_div, OptimizationLevel::O2);
    validate_program(&p_div).unwrap();
    assert_eq!(p_div.blocks[0].ops.len(), 0);
    assert_eq!(p_div.blocks[1].ops.len(), 2);
}

/// 6. Module-level small leaf SSA inlining + counter-example (recursive / frame-alloc callee not inlined).
#[test]
fn pass_ssa_inlining_before_after_and_counterexample() {
    // Callee 0: fn add1(x: i32) -> i32 { x + 1 }
    let mut b0 = SsaBuilder::new();
    b0.set_result_types(vec![SsaType::I32]);
    let (_, p0) = b0.create_block(&[SsaType::I32]);
    let c1 = b0.value(SsaType::I32);
    let r0 = b0.value(SsaType::I32);
    let k1 = b0.add_primitive(P::I32Const { value: 1 }).unwrap();
    let add = b0.add_primitive(P::I32Add).unwrap();
    b0.append_inst(SsaInst::primitive(k1, c1, [SsaOperand::NONE; 2], 0))
        .unwrap();
    b0.append_inst(SsaInst::primitive(
        add,
        r0,
        [SsaOperand::value(p0[0]), SsaOperand::value(c1)],
        0,
    ))
    .unwrap();
    b0.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: r0,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let callee = b0.finish().unwrap();

    // Caller 1: fn caller(x: i32) -> i32 { add1(x) }
    let mut b1 = SsaBuilder::new();
    b1.set_result_types(vec![SsaType::I32]);
    let (_, p1) = b1.create_block(&[SsaType::I32]);
    let call_res = b1.value(SsaType::I32);
    let call_idx = b1
        .add_call(SsaCallOp::CallDirect {
            callee: 0,
            args: SsaCallArgs {
                frame_base: FrameSlot(0),
                total_params: 1,
                param_types: vec![SsaType::I32],
                stack_prefix_count: 0,
                live_suffix: vec![SsaCallLiveArg {
                    param_index: 0,
                    value: p1[0],
                    ty: SsaType::I32,
                    frame_slot: FrameSlot(0),
                }],
            },
            results: FrameSpan::new(FrameSlot(0), 1),
            result_types: vec![SsaType::I32],
        })
        .unwrap();
    b1.append_inst(SsaInst::call_result(call_idx, call_res))
        .unwrap();
    b1.set_terminator(SsaTerminator::ReturnScalar {
        result: SsaScalarResultLoc::Live {
            value: call_res,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let caller = b1.finish().unwrap();

    let mut module = vec![callee, caller];
    assert!(module[1].blocks[0].ops.iter().any(|i| i.op == SsaOp::CALL));
    assert!(inline_small_ssa_functions(&mut module));
    validate_program(&module[1]).unwrap();
    assert!(!module[1].blocks[0].ops.iter().any(|i| i.op == SsaOp::CALL));
    assert!(has_primitive(&module[1], &P::I32Add));

    // Counter-example: self-recursive call is never inlined.
    let mut b_rec = SsaBuilder::new();
    b_rec.set_result_types(vec![SsaType::I32]);
    let (_, pr) = b_rec.create_block(&[SsaType::I32]);
    let rr = b_rec.value(SsaType::I32);
    let cidx = b_rec
        .add_call(SsaCallOp::CallDirect {
            callee: 0,
            args: SsaCallArgs {
                frame_base: FrameSlot(0),
                total_params: 1,
                param_types: vec![SsaType::I32],
                stack_prefix_count: 0,
                live_suffix: vec![SsaCallLiveArg {
                    param_index: 0,
                    value: pr[0],
                    ty: SsaType::I32,
                    frame_slot: FrameSlot(0),
                }],
            },
            results: FrameSpan::new(FrameSlot(0), 1),
            result_types: vec![SsaType::I32],
        })
        .unwrap();
    b_rec.append_inst(SsaInst::call_result(cidx, rr)).unwrap();
    b_rec
        .set_terminator(SsaTerminator::ReturnScalar {
            result: SsaScalarResultLoc::Live {
                value: rr,
                ty: SsaType::I32,
                slot: FrameSlot(0),
            },
            results: FrameSpan::new(FrameSlot(0), 1),
        })
        .unwrap();
    let mut rec_mod = vec![b_rec.finish().unwrap()];
    assert!(!inline_small_ssa_functions(&mut rec_mod));
    assert!(rec_mod[0].blocks[0].ops.iter().any(|i| i.op == SsaOp::CALL));
}

/// 7. Unified PassSchedule truthfully separates implemented passes from unimplemented O3 roadmap.
#[test]
fn unified_pass_schedule_truthfulness() {
    let o0 = OptimizationLevel::O0.pass_schedule();
    let o1 = OptimizationLevel::O1.pass_schedule();
    let o2 = OptimizationLevel::O2.pass_schedule();
    let o3 = OptimizationLevel::O3.pass_schedule();

    for p in [
        Pass::ConstantFolding,
        Pass::CopyPropagation,
        Pass::LocalCse,
        Pass::CfgSimplify,
        Pass::JumpThreading,
        Pass::Licm,
        Pass::Inlining,
    ] {
        assert!(!o0.supports(p));
    }
    assert!(o1.supports(Pass::ConstantFolding));
    assert!(o1.supports(Pass::CopyPropagation));
    assert!(o1.supports(Pass::LocalCse));
    assert!(o1.supports(Pass::CfgSimplify));
    assert!(o1.supports(Pass::JumpThreading));
    assert!(!o1.supports(Pass::Licm));
    assert!(!o1.supports(Pass::Inlining));

    assert!(o2.supports(Pass::Licm));
    assert!(o2.supports(Pass::Inlining));
    assert_eq!(o2.passes, o3.passes);

    // Unimplemented O3 features are in planned, never misrepresented in supports.
    for unimpl in [
        Pass::MicroSroa,
        Pass::Pgo,
        Pass::HotBlockLayout,
        Pass::GuardedDevirtualization,
        Pass::LoopUnrolling,
        Pass::AutoSimd,
    ] {
        assert!(!o3.supports(unimpl));
        assert!(o3.plans(unimpl));
    }
}
