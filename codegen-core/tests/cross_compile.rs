//! Cross-compilation integration tests for `codegen_core`.
//!
//! Verifies that `codegen_core` generates machine code (.text / .rodata) and
//! abstract relocations for X86_64, Linux AArch64, Apple Darwin AArch64 (with
//! x18 strictly reserved and zero guard-page trap sites), and Linux RISC-V 64
//! at runtime on any host architecture without `#[cfg(target_arch)]`.

use codegen_core::arch::compile_module_to_object;
use codegen_core::machine::machine_ir::{
    MachineBlock, MachineBlockId, MachineCallArgs, MachineCallResults, MachineCallRuntime,
    MachineCallTarget, MachineConstData, MachineConstId, MachineEdge, MachineFuncId,
    MachineFunction, MachineFunctionAbi, MachineInst, MachineInstKind, MachineIntBinaryOp,
    MachineIntWidth, MachineModule, MachineModuleAbi, MachineProgram, MachineReg,
    MachineReturnAbi, MachineTerminator, MachineTrapKind, MachineValue,
    MACHINE_FIXED_REG_COUNT,
};
use codegen_core::object::{
    ExternSymbolKind, RelocKind, RelocTarget, RuntimeHelperKind, SectionKind, SymbolKind,
};
use codegen_core::target::{SymbolPrefix, TargetArch, TargetOs, TargetSpec};

fn sample_two_func_module(spec: TargetSpec) -> (MachineModule, MachineModuleAbi) {
    let config = spec.backend_config();
    let r0 = MachineReg(MACHINE_FIXED_REG_COUNT);

    let func0 = MachineFunction {
        id: MachineFuncId(0),
        program: MachineProgram {
            entry: MachineBlockId(0),
            fp_reg_init_widths: vec![None; usize::from(config.fp_dynamic_budget)],
            blocks: vec![MachineBlock {
                id: MachineBlockId(0),
                params: vec![],
                ops: vec![MachineInst {
                    kind: MachineInstKind::IntBinary {
                        width: MachineIntWidth::I32,
                        op: MachineIntBinaryOp::Add,
                        dst: r0,
                        lhs: MachineValue::Imm64(19),
                        rhs: MachineValue::Imm64(23),
                    },
                }],
                terminator: MachineTerminator::Return,
            }],
        },
        preserved_clobbers: vec![],
        regalloc_record: Default::default(),
    };

    let func1 = MachineFunction {
        id: MachineFuncId(1),
        program: MachineProgram {
            entry: MachineBlockId(0),
            fp_reg_init_widths: vec![None; usize::from(config.fp_dynamic_budget)],
            blocks: vec![
                MachineBlock {
                    id: MachineBlockId(0),
                    params: vec![],
                    ops: vec![MachineInst {
                        kind: MachineInstKind::CallRuntime(MachineCallRuntime {
                            metadata: MachineConstId(0),
                        }),
                    }],
                    terminator: MachineTerminator::Call {
                        target: MachineCallTarget::Direct(MachineFuncId(0)),
                        frame_delta: 32,
                        args: MachineCallArgs::default(),
                        results: MachineCallResults::None,
                        success: MachineEdge {
                            target: MachineBlockId(1),
                            args: vec![],
                        },
                        thrown: None,
                    },
                },
                MachineBlock {
                    id: MachineBlockId(1),
                    params: vec![],
                    ops: vec![],
                    terminator: MachineTerminator::Trap {
                        kind: MachineTrapKind::Unreachable,
                    },
                },
            ],
        },
        preserved_clobbers: vec![],
        regalloc_record: Default::default(),
    };

    let abi = MachineModuleAbi {
        memory0_is64: spec.memory0_is64(),
        memory0_shared: spec.memory0_is_shared(),
        functions: vec![
            MachineFunctionAbi {
                id: MachineFuncId(0),
                param_locs: vec![],
                frame_prefix_slots: 0,
                total_frame_slots: 2,
                helper_scratch: None,
                return_results: None,
                return_abi: MachineReturnAbi::None,
                init_locals: vec![],
            },
            MachineFunctionAbi {
                id: MachineFuncId(1),
                param_locs: vec![],
                frame_prefix_slots: 0,
                total_frame_slots: 4,
                helper_scratch: None,
                return_results: None,
                return_abi: MachineReturnAbi::None,
                init_locals: vec![],
            },
        ],
    };

    let module = MachineModule {
        config,
        functions: vec![func0, func1],
        consts: vec![MachineConstData {
            id: MachineConstId(0),
            align: 8,
            bytes: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
        }],
    };

    (module, abi)
}

#[test]
fn cross_compile_x86_64_emits_sections_and_abstract_relocations() {
    let spec = TargetSpec::wasm_aot(TargetArch::X86_64, TargetOs::Linux, false, false);
    let (module, abi) = sample_two_func_module(spec);
    let obj = compile_module_to_object(spec, &module, &abi).expect("x86_64 compile");

    assert_eq!(obj.target.arch, TargetArch::X86_64);
    assert!(obj.trap_sites.is_empty(), "AOT must not emit guard-page trap sites");

    let text = obj.sections.iter().find(|s| s.kind == SectionKind::Text).expect(".text");
    let rodata = obj.sections.iter().find(|s| s.kind == SectionKind::Rodata).expect(".rodata");
    assert!(!text.bytes.is_empty());
    assert_eq!(rodata.bytes.len(), 16);

    assert_eq!(obj.symbols.iter().filter(|s| s.kind == SymbolKind::Function).count(), 2);
    assert_eq!(obj.symbols.iter().filter(|s| s.kind == SymbolKind::ConstPool).count(), 1);

    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::X64CallRel32 && matches!(r.target, RelocTarget::LocalSymbol(_))));
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Abs64 && matches!(r.target, RelocTarget::ExternSymbol(_))));
    assert!(obj.extern_symbols.iter().any(|e| e.kind == ExternSymbolKind::RuntimeHelper(RuntimeHelperKind::RaiseTrap)));
    assert!(obj.extern_symbols.iter().any(|e| e.kind == ExternSymbolKind::RuntimeHelper(RuntimeHelperKind::RuntimeCallEntry)));
}

#[test]
fn cross_compile_linux_arm64_emits_arm64_relocations() {
    let spec = TargetSpec::wasm_aot(TargetArch::AArch64, TargetOs::Linux, false, false);
    let (module, abi) = sample_two_func_module(spec);
    let obj = compile_module_to_object(spec, &module, &abi).expect("linux arm64 compile");

    assert_eq!(obj.target.arch, TargetArch::AArch64);
    assert!(!obj.target.reserve_x18);
    assert_eq!(obj.target.symbol_prefix, SymbolPrefix::None);
    assert!(obj.trap_sites.is_empty());

    let text = obj.sections.iter().find(|s| s.kind == SectionKind::Text).expect(".text");
    assert!(!text.bytes.is_empty());
    assert_eq!(text.bytes.len() % 4, 0, "AArch64 text must be 4-byte instruction aligned");

    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Arm64Call26 && matches!(r.target, RelocTarget::LocalSymbol(_))));
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Arm64AdrpPage21));
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Arm64AddPageOff12));
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Arm64GotAdrpPage21));
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Arm64GotLdPageOff12));
}

#[test]
fn cross_compile_darwin_arm64_preserves_apple_invariants_and_never_uses_x18() {
    let spec = TargetSpec::wasm_aot(TargetArch::AArch64, TargetOs::Darwin, false, false);
    assert!(spec.reserve_x18);
    assert!(spec.variadic_on_stack);
    assert_eq!(spec.symbol_prefix, SymbolPrefix::Underscore);
    assert!(!spec.allow_raw_syscall);
    assert!(!spec.use_guard_pages);

    let (module, abi) = sample_two_func_module(spec);
    let obj = compile_module_to_object(spec, &module, &abi).expect("darwin arm64 compile");

    let text = obj.sections.iter().find(|s| s.kind == SectionKind::Text).expect(".text");
    assert!(!text.bytes.is_empty());
    assert_eq!(text.bytes.len() % 4, 0);

    for chunk in text.bytes.chunks_exact(4) {
        let inst = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if (inst & 0x9F00_0000) == 0x9000_0000 {
            assert_ne!(inst & 0x1F, 18, "ADRP must not write x18 on Darwin ARM64");
        }
        if (inst & 0xFFFF_FC1F) == 0xD63F_0000 {
            assert_ne!((inst >> 5) & 0x1F, 18, "BLR must not read x18 on Darwin ARM64");
        }
    }
}

#[test]
fn cross_compile_riscv64_emits_text_and_relocations() {
    let spec = TargetSpec::linux_riscv64_wasm_aot(false, false);
    let (module, abi) = sample_two_func_module(spec);
    let obj = compile_module_to_object(spec, &module, &abi).expect("riscv64 compile");

    assert_eq!(obj.target.arch, TargetArch::Riscv64);
    let text = obj.sections.iter().find(|s| s.kind == SectionKind::Text).expect(".text");
    assert!(!text.bytes.is_empty());
    assert_eq!(text.bytes.len() % 4, 0, "RV64 text must be 4-byte aligned");
    assert!(obj.relocations.iter().any(|r| r.kind == RelocKind::Abs64));
}

#[test]
fn all_three_arches_produce_distinct_machine_code_on_same_host() {
    let t_x64 = TargetSpec::wasm_aot(TargetArch::X86_64, TargetOs::Linux, false, false);
    let t_arm = TargetSpec::wasm_aot(TargetArch::AArch64, TargetOs::Linux, false, false);
    let t_rv64 = TargetSpec::linux_riscv64_wasm_aot(false, false);

    let (m_x64, a_x64) = sample_two_func_module(t_x64);
    let (m_arm, a_arm) = sample_two_func_module(t_arm);
    let (m_rv64, a_rv64) = sample_two_func_module(t_rv64);

    let o_x64 = compile_module_to_object(t_x64, &m_x64, &a_x64).unwrap();
    let o_arm = compile_module_to_object(t_arm, &m_arm, &a_arm).unwrap();
    let o_rv64 = compile_module_to_object(t_rv64, &m_rv64, &a_rv64).unwrap();

    assert_ne!(o_x64.sections[0].bytes, o_arm.sections[0].bytes);
    assert_ne!(o_x64.sections[0].bytes, o_rv64.sections[0].bytes);
    assert_ne!(o_arm.sections[0].bytes, o_rv64.sections[0].bytes);
}
