use codegen_core::middle::frame::{FrameSlot, FrameSpan};
use codegen_core::middle::ssa_ir::{
    validate_program, SsaBuilder, SsaCallArgs, SsaCallOp, SsaCallOperandLoc, SsaInst, SsaOperand,
    SsaTerminator, SsaType,
};
use codegen_core::sir::primitive_op::PrimitiveOpKind;

#[test]
fn public_builder_creates_and_validates_cfg_with_loop_and_merge() {
    let mut b = SsaBuilder::new();
    let (entry, entry_params) = b.create_block(&[SsaType::I32]);
    let (loop_head, loop_params) = b.create_block(&[SsaType::I32, SsaType::I32]);
    let (exit, exit_params) = b.create_block(&[]);
    let (body, body_params) = b.create_block(&[SsaType::I32, SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
        loop_head,
        &[entry_params[0], entry_params[0]],
        &loop_params,
    )))
    .unwrap();
    b.switch_to(loop_head).unwrap();
    // Core SSA permits multiple consumers; both loop parameters feed two adds.
    let sum = b.value(SsaType::I32);
    let add_idx = b.add_primitive(PrimitiveOpKind::I32Add).unwrap();
    b.append_inst(SsaInst::primitive(
        add_idx,
        sum,
        [
            SsaOperand::value(loop_params[0]),
            SsaOperand::value(loop_params[1]),
        ],
        0,
    ))
    .unwrap();
    let redundant = b.value(SsaType::I32);
    b.append_inst(SsaInst::primitive(
        add_idx,
        redundant,
        [
            SsaOperand::value(loop_params[0]),
            SsaOperand::value(loop_params[1]),
        ],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::Branch {
        cond: sum,
        then_edge: SsaBuilder::edge(body, &[sum, redundant], &body_params),
        else_edge: SsaBuilder::edge(exit, &[], &exit_params),
    })
    .unwrap();
    b.switch_to(body).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
        loop_head,
        &body_params,
        &loop_params,
    )))
    .unwrap();
    b.switch_to(exit).unwrap();
    b.set_terminator(SsaTerminator::Return { results: None })
        .unwrap();
    let program = b.finish().unwrap();
    validate_program(&program).unwrap();
    let lowering_input = program;
    let frame = codegen_core::middle::frame::FrameLayoutPlan::default();
    let mut machine_counts = Vec::new();
    use codegen_core::target::{TargetArch, TargetOs, TargetSpec};
    let target = TargetSpec::wasm_aot(TargetArch::X86_64, TargetOs::Linux, false, false);
    for level in [
        codegen_core::OptimizationLevel::O0,
        codegen_core::OptimizationLevel::O2,
    ] {
        let mut backend =
            codegen_core::backend::BackendConfig::with_volatility(8, 6, 4, 1, 4, 0, 4, 4, false, 3);
        backend.optimization_level = level;
        let lowered = codegen_core::machine::lower_ssa_for_testing(
            backend,
            codegen_core::machine::machine_ir::MachineFuncId(0),
            frame,
            lowering_input.clone(),
            0,
        )
        .unwrap();
        let obj = codegen_core::machine::compile_ssa_to_object(
            target,
            level,
            frame,
            lowering_input.clone(),
        )
        .unwrap();
        assert!(obj.sections.iter().any(|section| section.kind
            == codegen_core::object::SectionKind::Text
            && !section.bytes.is_empty()));
        machine_counts.push(
            lowered
                .program
                .blocks
                .iter()
                .flat_map(|block| block.ops.iter())
                .filter(|op| !matches!(op.kind, codegen_core::machine::machine_ir::MachineInstKind::Move { .. }))
                .count(),
        );
    }
    assert_eq!(
        machine_counts,
        [2, 1],
        "O0/O2 MachineIR op counts: {machine_counts:?}"
    );
}

#[test]
fn verifier_rejects_edge_arity_with_block_edge_context() {
    let mut b = SsaBuilder::new();
    let (entry, _) = b.create_block(&[]);
    let (target, params) = b.create_block(&[SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(target, &[], &params)))
        .unwrap();
    b.switch_to(target).unwrap();
    b.set_terminator(SsaTerminator::TrapUnreachable).unwrap();
    let error = b.finish().unwrap_err();
    assert!(error.to_string().contains("block"));
    assert!(error.to_string().contains("(block 0 edge)"), "{error}");
}

#[test]
fn public_builder_accepts_direct_indirect_and_ref_call_shapes() {
    let mut b = SsaBuilder::new();
    let (entry, params) = b.create_block(&[SsaType::I32, SsaType::I32]);
    b.switch_to(entry).unwrap();
    let result1 = b.value(SsaType::I32);
    let args = SsaCallArgs {
        frame_base: FrameSlot(0),
        total_params: 1,
        param_types: vec![SsaType::I32],
        stack_prefix_count: 0,
        live_suffix: vec![codegen_core::middle::ssa_ir::SsaCallLiveArg {
            param_index: 0,
            value: params[0],
            ty: SsaType::I32,
            frame_slot: FrameSlot(0),
        }],
    };
    let direct = b
        .add_call(SsaCallOp::CallDirect {
            callee: 0,
            args: args.clone(),
            results: FrameSpan::new(FrameSlot(0), 1),
            result_types: vec![SsaType::I32],
        })
        .unwrap();
    b.append_inst(SsaInst::call_result(direct, result1))
        .unwrap();
    let indirect_result = b.value(SsaType::I32);
    let indirect = b
        .add_call(SsaCallOp::CallIndirect {
            type_idx: 0,
            table_idx: 0,
            index: SsaCallOperandLoc::Live {
                value: params[1],
                ty: SsaType::I32,
                slot: FrameSlot(1),
            },
            index64: false,
            args: args.clone(),
            results: FrameSpan::new(FrameSlot(0), 1),
            result_types: vec![SsaType::I32],
        })
        .unwrap();
    b.append_inst(SsaInst::call_result(indirect, indirect_result))
        .unwrap();
    let constant = b.value(SsaType::I32);
    let constant_op = b
        .add_primitive(PrimitiveOpKind::I32Const { value: 42 })
        .unwrap();
    b.append_inst(SsaInst::primitive(
        constant_op,
        constant,
        [SsaOperand::NONE; 2],
        0,
    ))
    .unwrap();
    let mut args = args;
    args.live_suffix[0].value = constant;
    let ref_result = b.value(SsaType::I32);
    let call_ref = b
        .add_call(SsaCallOp::CallRef {
            type_idx: 0,
            callee_ref: SsaCallOperandLoc::Stack { slot: FrameSlot(0) },
            args,
            results: FrameSpan::new(FrameSlot(0), 1),
            result_types: vec![SsaType::I32],
        })
        .unwrap();
    b.append_inst(SsaInst::call_result(call_ref, ref_result))
        .unwrap();
    let result2 = b.value(SsaType::I32);
    let add = b.add_primitive(PrimitiveOpKind::I32Add).unwrap();
    b.append_inst(SsaInst::primitive(
        add,
        result2,
        [
            SsaOperand::value(result1),
            SsaOperand::value(indirect_result),
        ],
        0,
    ))
    .unwrap();
    let result3 = b.value(SsaType::I32);
    b.append_inst(SsaInst::primitive(
        add,
        result3,
        [SsaOperand::value(result2), SsaOperand::value(ref_result)],
        0,
    ))
    .unwrap();
    b.set_result_types(vec![SsaType::I32]);
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: codegen_core::middle::ssa_ir::SsaScalarResultLoc::Live {
            value: result3,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    validate_program(&b.finish().unwrap()).unwrap();
}

#[test]
fn public_builder_accepts_wasm_bounded_memory_load_shape() {
    let mut b = SsaBuilder::new();
    let (entry, params) = b.create_block(&[SsaType::Ptr {
        address_space: codegen_core::middle::ssa_ir::core::AddressSpace::WasmMemory(0),
        bits: 32,
    }]);
    b.switch_to(entry).unwrap();
    let loaded = b.value(SsaType::I32);
    let op = b
        .add_primitive(PrimitiveOpKind::I32Load {
            offset: 4,
            memidx: 0,
        })
        .unwrap();
    b.append_inst(SsaInst::primitive(
        op,
        loaded,
        [SsaOperand::value(params[0]), SsaOperand::NONE],
        0,
    ))
    .unwrap();
    b.set_result_types(vec![SsaType::I32]);
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: codegen_core::middle::ssa_ir::SsaScalarResultLoc::Live {
            value: loaded,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let program = b.finish().unwrap();
    validate_program(&program).unwrap();
    for level in [
        codegen_core::OptimizationLevel::O0,
        codegen_core::OptimizationLevel::O2,
    ] {
        let mut backend =
            codegen_core::backend::BackendConfig::with_volatility(8, 6, 4, 1, 4, 0, 4, 4, true, 3);
        backend.optimization_level = level;
        let function = codegen_core::machine::lower_ssa_for_testing(
            backend,
            codegen_core::machine::machine_ir::MachineFuncId(0),
            Default::default(),
            program.clone(),
            1,
        )
        .unwrap();
        assert!(function
            .program
            .blocks
            .iter()
            .flat_map(|block| &block.ops)
            .any(|op| matches!(
                op.kind,
                codegen_core::machine::machine_ir::MachineInstKind::TrapIf {
                    kind: codegen_core::machine::machine_ir::MachineTrapKind::MemoryOutOfBounds,
                    ..
                }
            )));
    }
}

#[test]
fn verifier_rejects_wrong_scalar_return_type() {
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[SsaType::I32]);
    b.set_result_types(vec![SsaType::F32]);
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: codegen_core::middle::ssa_ir::SsaScalarResultLoc::Live {
            value: params[0],
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let error = b.finish().unwrap_err().to_string();
    assert!(error.contains("block return result type"), "{error}");
}

#[test]
fn verifier_rejects_empty_br_table() {
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[SsaType::I32]);
    b.set_terminator(SsaTerminator::BrTable {
        index: params[0],
        entries: vec![],
    })
    .unwrap();
    let error = b.finish().unwrap_err().to_string();
    assert!(
        error.contains("block br_table has no default edge"),
        "{error}"
    );
}

#[test]
fn builder_rejects_missing_block_terminator() {
    let mut b = SsaBuilder::new();
    b.create_block(&[]);
    let error = b.finish().unwrap_err().to_string();
    assert!(error.contains("block is missing its terminator"), "{error}");
}

#[test]
fn verifier_rejects_edge_type_mismatch() {
    let mut b = SsaBuilder::new();
    let (entry, values) = b.create_block(&[SsaType::I64]);
    let (target, params) = b.create_block(&[SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
        target, &values, &params,
    )))
    .unwrap();
    b.switch_to(target).unwrap();
    b.set_terminator(SsaTerminator::Return { results: None })
        .unwrap();
    let err = b.finish().unwrap_err().to_string();
    assert!(err.contains("edge"));
}

#[test]
fn verifier_rejects_non_dominating_value_use() {
    let mut b = SsaBuilder::new();
    let (entry, params) = b.create_block(&[SsaType::I32]);
    let (left, _) = b.create_block(&[]);
    let (right, _) = b.create_block(&[]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Branch {
        cond: params[0],
        then_edge: SsaBuilder::edge(left, &[], &[]),
        else_edge: SsaBuilder::edge(right, &[], &[]),
    })
    .unwrap();
    b.switch_to(left).unwrap();
    let value = b.value(SsaType::I32);
    let op = b.add_primitive(PrimitiveOpKind::I32Add).unwrap();
    b.append_inst(SsaInst::primitive(
        op,
        value,
        [SsaOperand::value(params[0]), SsaOperand::value(params[0])],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::Return { results: None })
        .unwrap();
    b.switch_to(right).unwrap();
    let result = b.value(SsaType::I32);
    b.append_inst(SsaInst::primitive(
        op,
        result,
        [SsaOperand::value(value), SsaOperand::value(params[0])],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::Return { results: None })
        .unwrap();
    let err = b.finish().unwrap_err().to_string();
    assert!(err.contains("dominator"));
}

#[test]
fn verifier_rejects_out_of_range_br_table_target() {
    let mut b = SsaBuilder::new();
    let (entry, params) = b.create_block(&[SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::BrTable {
        index: params[0],
        entries: vec![codegen_core::middle::ssa_ir::SsaEdge {
            target: codegen_core::middle::ssa_ir::SsaTarget(99),
            bindings: vec![],
        }],
    })
    .unwrap();
    let err = b.finish().unwrap_err().to_string();
    assert!(err.contains("block") || err.contains("edge"));
}

fn check_bad_call(kind: usize, issue: usize, expected: &str) {
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[SsaType::I32]);
    let result = b.value(if issue == 2 {
        SsaType::F32
    } else {
        SsaType::I32
    });
    let args = SsaCallArgs {
        frame_base: FrameSlot(0),
        total_params: 1,
        stack_prefix_count: 0,
        param_types: vec![if issue == 1 {
            SsaType::F32
        } else {
            SsaType::I32
        }],
        live_suffix: if issue == 0 {
            vec![]
        } else {
            vec![codegen_core::middle::ssa_ir::SsaCallLiveArg {
                param_index: 0,
                value: params[0],
                ty: SsaType::I32,
                frame_slot: FrameSlot(0),
            }]
        },
    };
    let results = FrameSpan::new(FrameSlot(0), 1);
    let result_types = vec![SsaType::I32];
    let slot = SsaCallOperandLoc::Stack { slot: FrameSlot(1) };
    let call = match kind {
        0 => SsaCallOp::CallDirect {
            callee: 0,
            args,
            results,
            result_types,
        },
        1 => SsaCallOp::CallIndirect {
            type_idx: 0,
            table_idx: 0,
            index: slot,
            index64: false,
            args,
            results,
            result_types,
        },
        _ => SsaCallOp::CallRef {
            type_idx: 0,
            callee_ref: slot,
            args,
            results,
            result_types,
        },
    };
    let id = b.add_call(call).unwrap();
    b.append_inst(SsaInst::call_result(id, result)).unwrap();
    b.set_terminator(SsaTerminator::TrapUnreachable).unwrap();
    let error = b.finish().unwrap_err().to_string();
    assert!(error.contains(expected), "{error}");
    assert!(error.contains("(block 0 instruction 0)"), "{error}");
}

#[test]
fn verifier_rejects_call_argument_counts() {
    for kind in 0..3 {
        check_bad_call(kind, 0, "block instruction call argument count");
    }
}

#[test]
fn verifier_rejects_call_argument_types() {
    for kind in 0..3 {
        check_bad_call(kind, 1, "block instruction call argument signature");
    }
}

#[test]
fn verifier_rejects_call_result_types() {
    for kind in 0..3 {
        check_bad_call(kind, 2, "block instruction call result type");
    }
}

fn reject_bad_primitive(
    kind: PrimitiveOpKind,
    input: SsaType,
    output: SsaType,
    binary: bool,
    expected: &str,
) {
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[input]);
    let op = b.add_primitive(kind).unwrap();
    let result = b.value(output);
    let input = SsaOperand::value(params[0]);
    let rhs = if binary { input } else { SsaOperand::NONE };
    b.append_inst(SsaInst::primitive(op, result, [input, rhs], 0))
        .unwrap();
    b.set_terminator(SsaTerminator::TrapUnreachable).unwrap();
    let error = b.finish().unwrap_err().to_string();
    assert!(error.contains(expected), "{error}");
    assert!(error.contains("(block 0 instruction 0)"), "{error}");
}

#[test]
fn verifier_rejects_integer_instruction_operand_type() {
    reject_bad_primitive(
        PrimitiveOpKind::I32Add,
        SsaType::F32,
        SsaType::I32,
        true,
        "block instruction integer operand",
    );
}

#[test]
fn verifier_rejects_integer_instruction_result_type() {
    reject_bad_primitive(
        PrimitiveOpKind::I32Add,
        SsaType::I32,
        SsaType::F32,
        true,
        "block instruction integer result",
    );
}

#[test]
fn verifier_rejects_native_pointer_as_wasm_address() {
    reject_bad_primitive(
        PrimitiveOpKind::I32Load {
            offset: 0,
            memidx: 0,
        },
        SsaType::Ptr {
            address_space: codegen_core::middle::ssa_ir::core::AddressSpace::Native,
            bits: 64,
        },
        SsaType::I32,
        false,
        "block instruction Wasm memory address",
    );
}

#[test]
fn public_builder_lowers_native_pointer_load_and_store() {
    use codegen_core::machine::machine_ir::{MachineFuncId, MachineInstKind};
    use codegen_core::middle::ssa_ir::core::AddressSpace;
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[SsaType::Ptr {
        address_space: AddressSpace::Native,
        bits: 64,
    }]);
    let loaded = b.value(SsaType::I32);
    let ptr = SsaOperand::value(params[0]);
    let load = b
        .add_primitive(PrimitiveOpKind::NativeLoadI32 { offset: 4 })
        .unwrap();
    let store = b
        .add_primitive(PrimitiveOpKind::NativeStoreI32 { offset: 8 })
        .unwrap();
    b.append_inst(SsaInst::primitive(load, loaded, [ptr, SsaOperand::NONE], 0))
        .unwrap();
    b.append_inst(SsaInst::primitive(
        store,
        codegen_core::middle::ssa_ir::SsaValue::NONE,
        [ptr, SsaOperand::value(loaded)],
        0,
    ))
    .unwrap();
    b.set_result_types(vec![SsaType::I32]);
    b.set_terminator(SsaTerminator::ReturnScalar {
        result: codegen_core::middle::ssa_ir::SsaScalarResultLoc::Live {
            value: loaded,
            ty: SsaType::I32,
            slot: FrameSlot(0),
        },
        results: FrameSpan::new(FrameSlot(0), 1),
    })
    .unwrap();
    let program = b.finish().unwrap();
    let mut backend =
        codegen_core::backend::BackendConfig::with_volatility(8, 6, 4, 1, 4, 0, 4, 4, true, 3);
    for level in [
        codegen_core::OptimizationLevel::O0,
        codegen_core::OptimizationLevel::O2,
    ] {
        backend.optimization_level = level;
        let lowered = codegen_core::machine::lower_ssa_for_testing(
            backend,
            MachineFuncId(0),
            Default::default(),
            program.clone(),
            1,
        )
        .unwrap();
        let ops = lowered.program.blocks.iter().flat_map(|b| &b.ops);
        assert!(ops
            .clone()
            .any(|op| matches!(&op.kind, MachineInstKind::Load { addr, .. } if addr.offset == 4)));
        assert!(ops
            .clone()
            .any(|op| matches!(&op.kind, MachineInstKind::Store { addr, .. } if addr.offset == 8)));
    }
}

#[test]
fn verifier_rejects_wasm_pointer_as_native_address() {
    reject_bad_primitive(
        PrimitiveOpKind::NativeLoadI32 { offset: 0 },
        SsaType::Ptr {
            address_space: codegen_core::middle::ssa_ir::core::AddressSpace::WasmMemory(0),
            bits: 32,
        },
        SsaType::I32,
        false,
        "block instruction native memory requires a native pointer",
    );
}

#[test]
fn optimizer_preserves_trap_memory_call_atomic_and_fp_operations() {
    use PrimitiveOpKind as P;
    let mut b = SsaBuilder::new();
    let (_, args) = b.create_block(&[SsaType::I32, SsaType::F32, SsaType::F32]);
    let addr = SsaOperand::value(args[0]);
    let load = b
        .add_primitive(P::I32Load {
            offset: 0,
            memidx: 0,
        })
        .unwrap();
    let store = b
        .add_primitive(P::I32Store {
            offset: 0,
            memidx: 0,
        })
        .unwrap();
    let div = b.add_primitive(P::I32DivS).unwrap();
    use codegen_core::middle::ssa_ir::core::AtomicOrder;
    let fences = [
        AtomicOrder::Relaxed,
        AtomicOrder::Acquire,
        AtomicOrder::Release,
        AtomicOrder::AcqRel,
        AtomicOrder::SeqCst,
    ]
    .map(|order| b.add_primitive(P::OrderedFence { order }).unwrap());
    let fp = b.add_primitive(P::F32Min).unwrap();
    let call = b
        .add_call(SsaCallOp::CallDirect {
            callee: 0,
            args: SsaCallArgs {
                frame_base: FrameSlot(0),
                total_params: 0,
                param_types: vec![],
                stack_prefix_count: 0,
                live_suffix: vec![],
            },
            results: FrameSpan::new(FrameSlot(0), 0),
            result_types: vec![],
        })
        .unwrap();
    for fence in fences.into_iter().cycle().take(10) {
        let loaded = b.value(SsaType::I32);
        let quotient = b.value(SsaType::I32);
        let fp_result = b.value(SsaType::F32);
        for inst in [
            SsaInst::primitive(load, loaded, [addr, SsaOperand::NONE], 0),
            SsaInst::primitive(
                store,
                codegen_core::middle::ssa_ir::SsaValue::NONE,
                [addr, SsaOperand::value(loaded)],
                0,
            ),
            SsaInst::primitive(div, quotient, [addr, addr], 0),
            SsaInst::primitive(
                fence,
                codegen_core::middle::ssa_ir::SsaValue::NONE,
                [SsaOperand::NONE; 2],
                0,
            ),
            SsaInst::call(call),
            SsaInst::primitive(
                fp,
                fp_result,
                [SsaOperand::value(args[1]), SsaOperand::value(args[2])],
                0,
            ),
        ] {
            b.append_inst(inst).unwrap();
        }
    }
    b.set_terminator(SsaTerminator::TrapUnreachable).unwrap();
    let mut program = b.finish().unwrap();
    let expected = program.blocks[0].ops.clone();
    codegen_core::middle::optimize_ssa_program(&mut program, codegen_core::OptimizationLevel::O2);
    validate_program(&program).unwrap();
    assert_eq!(program.blocks[0].ops, expected);
}

#[test]
fn object_compilation_propagates_invalid_ssa_at_both_levels() {
    use codegen_core::target::{TargetArch, TargetOs, TargetSpec};
    let mut b = SsaBuilder::new();
    let (_, params) = b.create_block(&[SsaType::I32]);
    let op = b.add_primitive(PrimitiveOpKind::I32Add).unwrap();
    let value = b.value(SsaType::I32);
    b.append_inst(SsaInst::primitive(
        op,
        value,
        [SsaOperand::value(params[0]); 2],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::TrapUnreachable).unwrap();
    let mut program = b.finish().unwrap();
    program.value_types[value.0 as usize] = SsaType::F32;
    let target = TargetSpec::wasm_aot(TargetArch::X86_64, TargetOs::Linux, false, false);
    for level in [
        codegen_core::OptimizationLevel::O0,
        codegen_core::OptimizationLevel::O2,
    ] {
        let error = codegen_core::machine::compile_ssa_to_object(
            target,
            level,
            Default::default(),
            program.clone(),
        )
        .unwrap_err();
        assert!(error.message().contains("integer result type mismatch"));
        assert!(error.to_string().contains("(block 0 instruction 0)"));
    }
}
