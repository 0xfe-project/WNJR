use codegen_core::middle::ssa_ir::{
    validate_program, SsaBinding, SsaBuilder, SsaEdge, SsaTerminator, SsaType,
};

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
    b.set_terminator(SsaTerminator::Branch {
        cond: loop_params[0],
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
