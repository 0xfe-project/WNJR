//! NJVM-IR: typed, structured intermediate representation, and the passes that
//! turn one into wasm bytes.
//!
//! This is the whole of the module format the front end writes and the host
//! consumes, and none of the execution engine: `emit` reads a Module and
//! returns the wasm it stands for, which is what a machine that only has to
//! convert a .mp needs in its binary. Nothing here touches the JIT, so this
//! crate builds for wasm32-wasip1 and the engine's crate does not have to.
//!
//! Op groups (see `op::Op`): A flat CFG, B expressions, C structured control,
//! D calls, E exceptions, F coroutines, G memory/locals, H other.
//!
//! Constraints enforced by the N3 verifier (`verify::verify_module`):
//! - operand stack is empty at every `Label`; cross-edge values go through locals;
//! - only reducible CFGs are accepted.

extern crate alloc;

/// The containers the passes allocate through, which are the standard ones: the
/// statistics this crate shares with the engine are about the process heap, not
/// about wrappers.
pub(crate) mod collections {
    pub(crate) use tracked_alloc::{vec, Vec};
}

pub mod call_c;
pub mod encode;
pub mod erase;
pub mod stackify;

#[cfg(test)]
mod setjmp_tests;
#[cfg(test)]
mod v2_tests;

pub use njvm_ir::{builder, computed_goto, expr, module, op, setjmp, types, verify};
pub use njvm_ir::*;
pub use stackify::{max_depth, stackify, Node, StackifyError};

/// The pipeline a module from a front end goes through, in order: computed goto
/// lowering, the verifier, setjmp lowering, the verifier again, then encode --
/// which erases types, stackifies and writes the bytes.
///
/// The verifier runs after each lowering and never before the first: a front end
/// module may legitimately carry `LabelAddr`/`GotoIndirect`, which it rejects by
/// design, and those are exactly what `computed_goto` removes.
/// Verify that `module` targets Wasm32 (rejecting 64-bit native pointer modules
/// and `Op::Syscall`, in addition to running the full NJVM v2 IR verifier).
pub fn verify_wasm32_module(module: &Module) -> Result<(), VerifyError> {
    if !module.target_layout.is_wasm32() || module.target_layout.ptr_bytes != 4 {
        return Err(VerifyError {
            func: 0,
            at: Vec::new(),
            kind: VerifyErrorKind::Wasm32TargetRequired,
        });
    }
    verify_module(module)
}

/// The pipeline a module from a front end goes through, in order: Wasm32 target
/// check, computed goto lowering, the verifier, setjmp lowering, CallC lowering,
/// the verifier again, then encode -- which erases types, stackifies and writes
/// the bytes.
pub fn emit(module: &Module) -> Result<Vec<u8>, String> {
    if !module.target_layout.is_wasm32() || module.target_layout.ptr_bytes != 4 {
        return Err(format!(
            "verifier (target): {:?}",
            VerifyErrorKind::Wasm32TargetRequired
        ));
    }
    let mut m = computed_goto::lower_module(module)
        .map_err(|e| format!("computed goto lowering: {e:?}"))?;
    verify_wasm32_module(&m).map_err(|e| format!("verifier (input): {e}"))?;
    m = setjmp::lower_module(&m).map_err(|e| format!("setjmp lowering: {e:?}"))?;
    if call_c::needs_lowering(&m) {
        m = call_c::lower_module(&m).map_err(|e| format!("call_c lowering: {e}"))?;
    }
    verify_wasm32_module(&m).map_err(|e| format!("verifier (after lowering): {e}"))?;
    encode::encode(&m).map_err(|e| format!("encode: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::vec;

    /// Build `fn add(a: i32, b: i32) -> i32 { return a + b; }` as NJVM-IR:
    /// one entry Label, then Return(Binary{Add, LocalGet(0), LocalGet(1)}).
    #[test]
    fn build_add_function() {
        let mut fb = FunctionBuilder::new(
            vec![Type::I32, Type::I32], // params a, b
            vec![Type::I32],            // result
            vec![],                     // no extra locals
        );

        let entry = fb.next_label();
        fb.label(entry, vec![]);

        let sum = Expr::binary(
            BinaryOp::Add,
            Expr::LocalGet(0),
            Expr::LocalGet(1),
            Type::I32,
        );
        fb.push_op(Op::Return { vals: vec![sum] });

        let func = fb.build();

        // Signature is correct.
        assert_eq!(func.params, vec![Type::I32, Type::I32]);
        assert_eq!(func.results, vec![Type::I32]);
        assert!(func.locals.is_empty());

        // Body: Label then Return.
        assert_eq!(func.body.len(), 2);
        assert_eq!(
            func.body[0],
            Op::Label {
                id: 0,
                params: vec![]
            }
        );

        match &func.body[1] {
            Op::Return { vals } => {
                assert_eq!(vals.len(), 1);
                assert_eq!(
                    vals[0],
                    Expr::Binary {
                        op: BinaryOp::Add,
                        lhs: alloc::boxed::Box::new(Expr::LocalGet(0)),
                        rhs: alloc::boxed::Box::new(Expr::LocalGet(1)),
                        ty: Type::I32,
                    }
                );
            }
            other => panic!("expected Return, got {:?}", other),
        }

        // Every op and type must be Debug-printable.
        let printed = alloc::format!("{:?}", func);
        assert!(printed.contains("Add"));
        assert!(printed.contains("Return"));
    }

    /// Build a simple counting loop with two labels and Jmp/JmpIf:
    ///
    ///   local i = 0
    /// head:                       (label 0)
    ///   if i >= 10 jmp exit        (JmpIf on the comparison, to label 1)
    ///   i = i + 1
    ///   jmp head                   (back-edge to label 0)
    /// exit:                        (label 1)
    ///   return
    #[test]
    fn build_loop_with_two_labels() {
        // one i32 local: the counter i (index 0, no params).
        let mut fb = FunctionBuilder::new(vec![], vec![], vec![Type::I32]);

        // i = 0
        fb.push_op(Op::LocalSet {
            idx: 0,
            val: Expr::Const {
                ty: Type::I32,
                val: ConstVal::I32(0),
            },
        });

        let head = fb.next_label();
        let exit = fb.next_label();

        // head:
        fb.label(head, vec![]);

        // if i >= 10 jmp exit
        let cond = Expr::binary(
            BinaryOp::Ge,
            Expr::LocalGet(0),
            Expr::Const {
                ty: Type::I32,
                val: ConstVal::I32(10),
            },
            Type::I32,
        );
        fb.jmp_if(cond, exit);

        // i = i + 1
        fb.push_op(Op::LocalSet {
            idx: 0,
            val: Expr::binary(
                BinaryOp::Add,
                Expr::LocalGet(0),
                Expr::Const {
                    ty: Type::I32,
                    val: ConstVal::I32(1),
                },
                Type::I32,
            ),
        });

        // jmp head (back-edge)
        fb.jmp(head);

        // exit:
        fb.label(exit, vec![]);
        fb.push_op(Op::Return { vals: vec![] });

        let func = fb.build();

        // Two distinct labels were allocated.
        assert_eq!(head, 0);
        assert_eq!(exit, 1);

        // Body shape: LocalSet, Label(head), JmpIf, LocalSet, Jmp(head), Label(exit), Return.
        assert_eq!(func.body.len(), 7);
        assert_eq!(
            func.body[1],
            Op::Label {
                id: head,
                params: vec![]
            }
        );
        assert_eq!(
            func.body[5],
            Op::Label {
                id: exit,
                params: vec![]
            }
        );

        // The JmpIf targets exit.
        match &func.body[2] {
            Op::JmpIf { target, .. } => assert_eq!(*target, exit),
            other => panic!("expected JmpIf, got {:?}", other),
        }
        // The back-edge Jmp targets head.
        assert_eq!(func.body[4], Op::Jmp { target: head });

        // Debug-printable.
        let printed = alloc::format!("{:?}", func);
        assert!(printed.contains("JmpIf"));
        assert!(printed.contains("Jmp"));
    }

    /// Build a module and add the add function to it.
    #[test]
    fn build_module() {
        let mut mb = ModuleBuilder::new();
        let fb = FunctionBuilder::new(vec![Type::I32], vec![Type::I32], vec![]);
        mb.add_function(fb.build());
        let module = mb.build();
        assert_eq!(module.functions.len(), 1);
        // In N2, type table is nonempty when functions are added or imported.
        // N1 tests just check the functions are there.
        assert!(module.globals.is_empty());
    }
}
