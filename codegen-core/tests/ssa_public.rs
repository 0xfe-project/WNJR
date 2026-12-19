use codegen_core::middle::ssa_ir::{
    validate_program, SsaBinding, SsaBuilder, SsaEdge, SsaTerminator, SsaType,
};
use codegen_core::middle::ssa_ir::{SsaInst, SsaOperand};
use codegen_core::sir::primitive_op::PrimitiveOpKind;

#[test]
fn public_builder_creates_and_validates_cfg_with_loop_and_merge() {
    let mut b = SsaBuilder::new();
    let (entry, entry_params) = b.create_block(&[SsaType::I32]);
    let (loop_head, loop_params) = b.create_block(&[SsaType::I32]);
    let (exit, exit_params) = b.create_block(&[SsaType::I32]);
    let (body, body_params) = b.create_block(&[SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
        loop_head,
        &entry_params,
        &loop_params,
    )))
    .unwrap();
    b.switch_to(loop_head).unwrap();
    let sum = b.value(SsaType::I32);
    let add_idx = b.add_primitive(PrimitiveOpKind::I32Add).unwrap();
    b.append_inst(SsaInst::primitive(
        add_idx,
        sum,
        [
            SsaOperand::value(loop_params[0]),
            SsaOperand::value(entry_params[0]),
        ],
        0,
    ))
    .unwrap();
    b.set_terminator(SsaTerminator::Branch {
        cond: sum,
        then_edge: SsaEdge {
            target: body,
            bindings: vec![SsaBinding {
                param: body_params[0],
                value: loop_params[0],
            }],
        },
        else_edge: SsaBuilder::edge(exit, &loop_params, &exit_params),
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
}

#[test]
fn verifier_rejects_edge_arity_with_block_edge_context() {
    let mut b = SsaBuilder::new();
    let (entry, _) = b.create_block(&[]);
    let (_target, params) = b.create_block(&[SsaType::I32]);
    b.switch_to(entry).unwrap();
    b.set_terminator(SsaTerminator::Goto(SsaBuilder::edge(
        codegen_core::middle::ssa_ir::SsaTarget(1),
        &[],
        &params,
    )))
    .unwrap();
    let error = b.finish().unwrap_err();
    assert!(error.to_string().contains("block"));
    assert!(error.to_string().contains("edge"));
}
