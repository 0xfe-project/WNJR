use codegen_core::{
    collections::vec,
    native::{classify, compile_block, Place::*},
    *,
};
use njvm_ir::{AbiType::*, *};
const SYS: TargetSpec = TargetSpec::linux_x86_64_native();
const ARM: TargetSpec = TargetSpec::linux_arm64_native();
fn module(t: TargetSpec) -> Module {
    Module::with_target_layout(if t == SYS {
        TargetLayout::linux_x86_64()
    } else {
        TargetLayout::linux_arm64()
    })
}
fn layout(fields: &[AbiType]) -> AbiStructLayout {
    AbiStructLayout {
        size: fields.len() as u32 * 8,
        align: 8,
        fields: fields
            .iter()
            .enumerate()
            .map(|(i, &ty)| AbiField {
                ty,
                offset: i as u32 * 8,
            })
            .collect(),
    }
}
fn sig(params: &[AbiType], ret: AbiType) -> CallCSig {
    CallCSig {
        params: params.iter().copied().collect(),
        ret,
        fixed_args: None,
    }
}
#[test]
fn registers_stack_and_rollback() {
    let ls = [layout(&[I64, I64]), layout(&[F64, F64, F64, F64])];
    let pair = Struct(AbiStructId(0));
    let hfa = Struct(AbiStructId(1));
    let s = sig(&[I64, I64, I64, I64, I64, pair, Ptr], pair);
    let p = classify(SYS.abi, &ls, &s).unwrap();
    assert_eq!(p.args[5].pieces[0].place, Stack(0));
    assert_eq!(p.args[6].pieces[0].place, Gp(5));
    assert_eq!(p.result[1].place, Gp(1));
    let p = classify(ARM.abi, &ls, &sig(&[hfa, hfa, hfa, F32], hfa)).unwrap();
    assert_eq!(p.result[3].place, Fp(3));
    assert_eq!(p.args[1].pieces[3].place, Fp(7));
    assert_eq!(p.args[2].pieces[0].place, Stack(0));
    assert_eq!(p.args[3].pieces[0].place, Stack(32));
    let mut s = sig(&[F32; 10], Void);
    s.fixed_args = Some(1);
    for t in [SYS, ARM] {
        let p = classify(t.abi, &[], &s).unwrap();
        assert_eq!(p.args[8].pieces[0].bytes, 8);
        assert_eq!(p.frame, 16);
        assert_eq!(p.xmm, (t == SYS).then_some(8))
    }
}
fn fixture(t: TargetSpec) -> CompiledObject {
    let mut m = module(t);
    let small = Struct(AbiStructId(0));
    let large = Struct(AbiStructId(1));
    m.abi_structs = vec![layout(&[F64, I64]), layout(&[I64, I64, I64])];
    m.extern_globals.push(ExternGlobal {
        name: "data".into(),
        ty: Type::Ptr,
        mutable: true,
        size: 8,
        align: 8,
    });
    m.call_c_sigs = vec![
        sig(&[Ptr, I16, F64], I64),
        sig(&[small], small),
        sig(&[large, I64], large),
        sig(&[I32], F64),
        sig(&[I32, F32, F64], F64),
    ];
    m.call_c_sigs[3].fixed_args = Some(1);
    m.call_c_sigs[4].fixed_args = Some(1);
    for (i, name) in ["scalar", "small", "large", "variadic"].iter().enumerate() {
        m.extern_funcs.push(ExternFunc {
            name: (*name).into(),
            sig: i as u32,
        })
    }
    for ty in [small, large] {
        let p = classify(t.abi, &m.abi_structs, &sig(&[ty], ty)).unwrap();
        if ty == small {
            assert_eq!(p.result[0].place, if t == SYS { Fp(0) } else { Gp(0) });
            assert_eq!(p.result[1].place, if t == SYS { Gp(0) } else { Gp(1) })
        } else {
            assert_eq!(p.result[0].place, Sret);
            assert_eq!(p.args[0].copy.is_some(), t == ARM)
        }
    }
    use Expr::*;
    let ops = [
        Op::Store {
            ty: MemType::Ptr,
            ptr: ExternGlobalAddr(0),
            offset: 0,
            align: 8,
            val: LocalGet(0),
        },
        Op::CallC {
            func_idx: 0,
            sig_override: None,
            args: vec![
                Load {
                    ty: MemType::Ptr,
                    ptr: Box::new(ExternGlobalAddr(0)),
                    offset: 0,
                    align: 8,
                },
                LocalGet(1),
                LocalGet(2),
            ],
            sret_dst: None,
            ret_local: Some(3),
        },
        Op::CallC {
            func_idx: 1,
            sig_override: None,
            args: vec![LocalGet(4)],
            sret_dst: Some(LocalGet(5)),
            ret_local: None,
        },
        Op::CallC {
            func_idx: 2,
            sig_override: None,
            args: vec![LocalGet(6), LocalGet(3)],
            sret_dst: Some(LocalGet(7)),
            ret_local: None,
        },
        Op::LocalSet {
            idx: 8,
            val: CallC {
                func_idx: 3,
                sig_override: Some(4),
                args: vec![
                    LocalGet(3),
                    Const {
                        ty: Type::F32,
                        val: ConstVal::F32(1.5f32.to_bits()),
                    },
                    LocalGet(2),
                ],
            },
        },
        Op::CallCIndirect {
            sig_idx: 0,
            callee: LocalGet(9),
            args: vec![LocalGet(0), LocalGet(1), LocalGet(8)],
            sret_dst: None,
            ret_local: Some(10),
        },
    ];
    compile_block(t, &m, "test", &ops).unwrap()
}
#[test]
fn linux_call_and_global_codegen() {
    for t in [SYS, ARM] {
        let o = fixture(t);
        let b = &o.sections[0].bytes;
        assert!(o.trap_sites.is_empty());
        assert_eq!(o.extern_symbols.len(), 5);
        assert_eq!(o.extern_symbols[0].kind, ExternSymbolKind::Data);
        let mut calls = 0;
        let mut got = 0;
        for r in &o.relocations {
            let i = r.offset as usize;
            assert_eq!(r.addend, if t == SYS { -4 } else { 0 });
            match (t.arch, r.kind) {
                (TargetArch::X86_64, RelocKind::X64CallRel32) => {
                    if calls == 3 {
                        assert_eq!(&b[i - 3..i], &[0xb0, 2, 0xe8])
                    }
                    calls += 1;
                    assert_eq!(b[i - 1], 0xe8)
                }
                (TargetArch::X86_64, RelocKind::X64GotPcRel32) => {
                    got += 1;
                    assert_eq!(&b[i - 3..i], &[0x4c, 0x8b, 0x1d])
                }
                (TargetArch::AArch64, RelocKind::Arm64Call26) => {
                    calls += 1;
                    assert_eq!(&b[i..i + 4], &0x94000000u32.to_le_bytes())
                }
                (TargetArch::AArch64, RelocKind::Arm64GotAdrpPage21) => {
                    got += 1;
                    assert_eq!(&b[i..i + 4], &0x9000000bu32.to_le_bytes())
                }
                (TargetArch::AArch64, RelocKind::Arm64GotLdPageOff12) => {
                    assert_eq!(&b[i..i + 4], &0xf940016bu32.to_le_bytes())
                }
                _ => panic!("unexpected relocation"),
            }
        }
        assert_eq!((calls, got), (4, 2));
    }
}
#[test]
fn reject_wrong_mode_and_layout() {
    for t in [SYS, ARM] {
        let m = module(t);
        let mut sandbox = t;
        sandbox.exec_mode = ExecMode::WasmSandbox {
            memory0_is64: true,
            memory0_is_shared: false,
        };
        for wrong in [
            sandbox,
            TargetSpec::darwin_arm64_aot(),
            if t == SYS { ARM } else { SYS },
        ] {
            assert!(compile_block(wrong, &m, "bad", &[]).is_err())
        }
    }
}

/// Run with cargo test -p codegen-core --test native -- --ignored
#[test]
#[ignore = "requires python3 with unicorn, clang, ld.lld and nm"]
fn execute_against_clang_callees() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    for t in [SYS, ARM] {
        let o = fixture(t);
        let mut child = Command::new("python3")
            .arg("tests/native/execute.py")
            .arg(if t == SYS { "x86_64" } else { "aarch64" })
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        for r in &o.relocations {
            let RelocTarget::ExternSymbol(id) = r.target else {
                panic!()
            };
            writeln!(
                input,
                "{} {:?} {}",
                r.offset, r.kind, o.extern_symbols[id.0 as usize].name
            )
            .unwrap()
        }
        writeln!(input).unwrap();
        input.write_all(&o.sections[0].bytes).unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}
