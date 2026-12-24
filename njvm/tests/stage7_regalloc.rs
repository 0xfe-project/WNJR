//! Stage 7 acceptance tests: Unified regalloc2 (O0 lightweight, O1 Fastalloc, O2/O3 Ion),
//! stress spill/reload, parallel moves, call clobbers, V128 parameter overflow, stack alignment,
//! dual-frontend allocation records, and sum-loop disassembly + instruction/stack-access counts.

use codegen_core::arch::compile_native_machine_module_to_object;
use codegen_core::machine::{
    lower_module_with_table_dispatch_modes, lower_native_ssa_module, optimize_function_with_regalloc,
    optimize_module, FunctionRegallocRecord, LowerFunctionInput, LowerModuleInput,
    RegallocRunConfig, SpillArea,
};
use codegen_core::middle::{prepare_function, ModuleFacts, PrepareInput};
use codegen_core::object::{CompiledObject, RelocKind, RelocTarget};
use codegen_core::runtime_abi::SelfAbsoluteFunctionRange;
use codegen_core::sir::common::SemanticTarget;
use codegen_core::sir::primitive_op::PrimitiveOpKind as P;
use codegen_core::sir::semantic_ir::{SemanticOp, SemanticOpKind, SemanticProgram};
use codegen_core::target::TargetSpec;
use codegen_core::value_type::ValueType;
use codegen_core::{OptimizationLevel, RegisterAllocator};
use njvm_ir::{
    AbiType, BinaryOp, CallCSig, ConstVal, Export, ExportKind, Expr, ExternFunc, Function, Module,
    Op, SimdBinaryOp, SimdLaneShape, TargetLayout, Type,
};
use std::process::Command;

const X64: TargetSpec = TargetSpec::linux_x86_64_native();
const ARM64: TargetSpec = TargetSpec::linux_arm64_native();

fn i64_const(v: i64) -> Expr {
    Expr::Const {
        ty: Type::I64,
        val: ConstVal::I64(v),
    }
}

fn f64_const(v: f64) -> Expr {
    Expr::Const {
        ty: Type::F64,
        val: ConstVal::F64(v.to_bits()),
    }
}

fn add_i64(a: Expr, b: Expr) -> Expr {
    Expr::binary(BinaryOp::Add, a, b, Type::I64)
}

fn mul_i64(a: Expr, b: Expr) -> Expr {
    Expr::binary(BinaryOp::Mul, a, b, Type::I64)
}

fn build_stress_native_module(target: TargetSpec) -> Module {
    let layout = if target == X64 {
        TargetLayout::linux_x86_64()
    } else {
        TargetLayout::linux_arm64()
    };
    let mut m = Module::with_target_layout(layout);

    let sig_idx = m.call_c_sigs.len() as u32;
    m.call_c_sigs.push(CallCSig {
        params: vec![AbiType::I64],
        ret: AbiType::I64,
        fixed_args: None,
    });
    m.extern_funcs.push(ExternFunc {
        name: "clobber_and_check_align".into(),
        sig: sig_idx,
    });

    // 1. stress_spill_reload_int(a0, a1, a2, a3) -> i64
    //    7 simultaneously live i64 values (4 params + 3 temporaries) all summed at the end:
    //    fits within x86-64's 9-GP budget without pre-spilling, and forces genuine regalloc2
    //    spill/reload edits when capped to 3 GP registers.
    m.exports.push(Export {
        name: "stress_spill_reload_int".into(),
        index: 0,
        kind: ExportKind::Function,
    });
    m.functions.push(Function {
        params: vec![Type::I64; 4],
        locals: vec![Type::I64; 3], // locals 4..7
        results: vec![Type::I64],
        body: vec![
            Op::LocalSet { idx: 4, val: add_i64(Expr::LocalGet(0), Expr::LocalGet(1)) },
            Op::LocalSet { idx: 5, val: add_i64(Expr::LocalGet(1), Expr::LocalGet(2)) },
            Op::LocalSet { idx: 6, val: add_i64(Expr::LocalGet(2), Expr::LocalGet(3)) },
            Op::Return {
                vals: vec![
                    (1..7u32).fold(Expr::LocalGet(0), |acc, i| add_i64(acc, Expr::LocalGet(i))),
                ],
            },
        ],
    });

    // 2. stress_parallel_move_swap(n, a, b, c, d) -> i64
    //    Loop performing cyclic permutation (a, b, c, d) <- (b, c, d, a).
    m.exports.push(Export {
        name: "stress_parallel_move_swap".into(),
        index: 1,
        kind: ExportKind::Function,
    });
    m.functions.push(Function {
        params: vec![Type::I64; 5], // 0:n, 1:a, 2:b, 3:c, 4:d
        locals: vec![Type::I64; 2], // 5:i, 6:tmp
        results: vec![Type::I64],
        body: vec![
            Op::LocalSet { idx: 5, val: i64_const(0) },
            Op::Jmp { target: 2 },
            Op::Label { id: 1, params: vec![] },
            Op::LocalSet { idx: 6, val: Expr::LocalGet(1) },
            Op::LocalSet { idx: 1, val: Expr::LocalGet(2) },
            Op::LocalSet { idx: 2, val: Expr::LocalGet(3) },
            Op::LocalSet { idx: 3, val: Expr::LocalGet(4) },
            Op::LocalSet { idx: 4, val: Expr::LocalGet(6) },
            Op::LocalSet { idx: 5, val: add_i64(Expr::LocalGet(5), i64_const(1)) },
            Op::Label { id: 2, params: vec![] },
            Op::JmpIf {
                cond: Expr::binary(BinaryOp::Lt, Expr::LocalGet(5), Expr::LocalGet(0), Type::I64),
                target: 1,
            },
            Op::Return {
                vals: vec![add_i64(
                    add_i64(Expr::LocalGet(1), mul_i64(Expr::LocalGet(2), i64_const(10))),
                    add_i64(
                        mul_i64(Expr::LocalGet(3), i64_const(100)),
                        mul_i64(Expr::LocalGet(4), i64_const(1000)),
                    ),
                )],
            },
        ],
    });

    // 3. stress_call_clobber_int_fp_v128(a: i64, f: f64, v: v128) -> i64
    //    Keeps i64, f64, and v128 live across a C call that trashes all volatile GP & XMM regs.
    m.exports.push(Export {
        name: "stress_call_clobber_int_fp_v128".into(),
        index: 2,
        kind: ExportKind::Function,
    });
    m.functions.push(Function {
        params: vec![Type::I64, Type::F64, Type::V128], // 0:a, 1:f, 2:v
        locals: vec![Type::I64, Type::F64],             // 3:call_ret, 4:f2
        results: vec![Type::I64],
        body: vec![
            Op::LocalSet {
                idx: 4,
                val: Expr::binary(BinaryOp::Mul, Expr::LocalGet(1), f64_const(2.0), Type::F64),
            },
            Op::CallC {
                func_idx: 0,
                sig_override: None,
                args: vec![Expr::LocalGet(0)],
                sret_dst: None,
                ret_local: Some(3),
            },
            Op::Return {
                vals: vec![add_i64(
                    add_i64(Expr::LocalGet(3), Expr::LocalGet(0)),
                    add_i64(
                        Expr::Convert {
                            from: Type::F64,
                            to: Type::I64,
                            val: Expr::LocalGet(4).boxed(),
                        },
                        add_i64(
                            Expr::Convert {
                                from: Type::I32,
                                to: Type::I64,
                                val: Expr::SimdExtractLane {
                                    shape: SimdLaneShape::I32x4,
                                    signed: true,
                                    lane: 0,
                                    vec: Expr::LocalGet(2).boxed(),
                                }
                                .boxed(),
                            },
                            Expr::Convert {
                                from: Type::I32,
                                to: Type::I64,
                                val: Expr::SimdExtractLane {
                                    shape: SimdLaneShape::I32x4,
                                    signed: true,
                                    lane: 3,
                                    vec: Expr::LocalGet(2).boxed(),
                                }
                                .boxed(),
                            },
                        ),
                    ),
                )],
            },
        ],
    });

    // 4. stress_v128_param_overflow(v0..v9: 10 x V128) -> V128
    //    Forces V128 parameter overflow onto the stack (XMM0..7 + 2 stack args on x86-64;
    //    V0..7 + 2 stack args on AArch64).
    m.exports.push(Export {
        name: "stress_v128_param_overflow".into(),
        index: 3,
        kind: ExportKind::Function,
    });
    let v128_sum = (1..10u32).fold(Expr::LocalGet(0), |acc, i| Expr::SimdBinary {
        op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
        lhs: acc.boxed(),
        rhs: Expr::LocalGet(i).boxed(),
    });
    m.functions.push(Function {
        params: vec![Type::V128; 10],
        locals: vec![],
        results: vec![Type::V128],
        body: vec![Op::Return { vals: vec![v128_sum] }],
    });

    // 5. sum_loop(n: i64) -> i64
    //    Canonical sum loop 0..n for O0/O1/O2/O3 disassembly & stack-access comparison.
    m.exports.push(Export {
        name: "sum_loop".into(),
        index: 4,
        kind: ExportKind::Function,
    });
    m.functions.push(Function {
        params: vec![Type::I64],       // 0: n
        locals: vec![Type::I64; 2],    // 1: i, 2: acc
        results: vec![Type::I64],
        body: vec![
            Op::LocalSet { idx: 1, val: i64_const(0) },
            Op::LocalSet { idx: 2, val: i64_const(0) },
            Op::Jmp { target: 2 },
            Op::Label { id: 1, params: vec![] },
            Op::LocalSet { idx: 2, val: add_i64(Expr::LocalGet(2), Expr::LocalGet(1)) },
            Op::LocalSet { idx: 1, val: add_i64(Expr::LocalGet(1), i64_const(1)) },
            Op::Label { id: 2, params: vec![] },
            Op::JmpIf {
                cond: Expr::binary(BinaryOp::Lt, Expr::LocalGet(1), Expr::LocalGet(0), Type::I64),
                target: 1,
            },
            Op::Return { vals: vec![Expr::LocalGet(2)] },
        ],
    });

    m
}

fn build_wasm_sum_loop_sir() -> SemanticProgram {
    // Equivalent Wasm function: (func (param i64) (result i64) ... sum 0..n)
    SemanticProgram {
        params: 1,
        results: 1,
        local_count: 3,
        max_stack_height: 2,
        local_types: vec![ValueType::I64, ValueType::I64, ValueType::I64].into(),
        result_types: vec![ValueType::I64].into(),
        op_result_types: std::collections::BTreeMap::new(),
        try_scopes: Default::default(),
        ops: vec![
            SemanticOp { kind: SemanticOpKind::Block { params: 0, results: 0 } },
            SemanticOp { kind: SemanticOpKind::Loop { params: 0, results: 0 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 0 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I64LtS) },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I32Eqz) },
            SemanticOp { kind: SemanticOpKind::BrIf { target: SemanticTarget::new(16), stack_drop: 0, arity: 0 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I64Add) },
            SemanticOp { kind: SemanticOpKind::LocalSet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I64Const { value: 1 }) },
            SemanticOp { kind: SemanticOpKind::Primitive(P::I64Add) },
            SemanticOp { kind: SemanticOpKind::LocalSet { idx: 1 } },
            SemanticOp { kind: SemanticOpKind::Br { target: SemanticTarget::new(1), stack_drop: 0, arity: 0 } },
            SemanticOp { kind: SemanticOpKind::End },
            SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
            SemanticOp { kind: SemanticOpKind::ReturnOne },
        ].into(),
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn link_and_run_x64(obj: &CompiledObject, c_source: &str, tag: &str) {
    let mut asm = String::from(".text\n");
    for external in &obj.extern_symbols {
        asm += &format!(".globl {}\n", external.name);
    }
    for s in &obj.symbols {
        asm += &format!(".globl {0}\n.set {0}, .text+{1}\n", s.name, s.offset);
    }
    let mut i = 0usize;
    for r in &obj.relocations {
        for byte in &obj.sections[0].bytes[i..r.offset as usize] {
            asm += &format!(".byte {byte}\n");
        }
        let name = match r.target {
            RelocTarget::SectionOffset { .. } => panic!("unexpected section reloc"),
            RelocTarget::ExternSymbol(id) => &obj.extern_symbols[id.0 as usize].name,
            RelocTarget::LocalSymbol(id) => &obj.symbols[id.0 as usize].name,
        };
        let kind = match r.kind {
            RelocKind::X64CallRel32 => "R_X86_64_PLT32",
            RelocKind::X64GotPcRel32 => "R_X86_64_GOTPCREL",
            other => panic!("unexpected x64 reloc: {other:?}"),
        };
        asm += &format!(".reloc ., {kind}, {name}{}\n.long 0\n", r.addend);
        i = r.offset as usize + 4;
    }
    for byte in &obj.sections[0].bytes[i..] {
        asm += &format!(".byte {byte}\n");
    }
    asm += ".section .note.GNU-stack,\"\",@progbits\n";
    let dir = std::env::temp_dir().join(format!("njvm-stage7-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("text.s"), asm).unwrap();
    let exe = dir.join("check");
    let built = Command::new("cc")
        .arg(dir.join("text.s"))
        .args([c_source, "-o"])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(built.success(), "cc link failed for {tag}");
    let status = Command::new(&exe).status().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.success(), "execution failed for {tag}: {status}");
}

#[cfg(target_os = "linux")]
fn link_and_run_arm64_qemu(obj: &CompiledObject, c_source: &str, tag: &str) {
    let mut asm = String::from(".text\n.balign 4\n");
    for s in &obj.symbols {
        asm += &format!(".globl {0}\n.type {0}, %function\n.set {0}, .+{1}\n", s.name, s.offset);
    }
    let bytes = &obj.sections[0].bytes;
    let mut relocs = obj.relocations.clone();
    relocs.sort_by_key(|r| r.offset);
    let mut i = 0usize;
    for r in &relocs {
        let off = r.offset as usize;
        for byte in &bytes[i..off] {
            asm += &format!(".byte {byte}\n");
        }
        let name = match r.target {
            RelocTarget::SectionOffset { .. } => panic!("unexpected section reloc"),
            RelocTarget::ExternSymbol(id) => &obj.extern_symbols[id.0 as usize].name,
            RelocTarget::LocalSymbol(id) => &obj.symbols[id.0 as usize].name,
        };
        let kind = match r.kind {
            RelocKind::Arm64Call26 => "R_AARCH64_CALL26",
            RelocKind::Arm64AdrpPage21 => "R_AARCH64_ADR_PREL_PG_HI21",
            RelocKind::Arm64AddPageOff12 => "R_AARCH64_ADD_ABS_LO12_NC",
            RelocKind::Arm64GotAdrpPage21 => "R_AARCH64_ADR_GOT_PAGE",
            RelocKind::Arm64GotLdPageOff12 => "R_AARCH64_LD64_GOT_LO12_NC",
            other => panic!("unexpected arm64 reloc: {other:?}"),
        };
        let word = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if r.addend != 0 {
            asm += &format!(".reloc ., {kind}, {name}+{}\n.4byte 0x{word:08x}\n", r.addend);
        } else {
            asm += &format!(".reloc ., {kind}, {name}\n.4byte 0x{word:08x}\n");
        }
        i = off + 4;
    }
    for byte in &bytes[i..] {
        asm += &format!(".byte {byte}\n");
    }
    let dir = std::env::temp_dir().join(format!("njvm-stage7-arm64-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("text.s"), asm).unwrap();
    let exe = dir.join("check_arm64");
    let built = Command::new("zig")
        .args(["cc", "-target", "aarch64-linux-musl", "-static"])
        .arg(dir.join("text.s"))
        .args([c_source, "-o"])
        .arg(&exe)
        .output()
        .expect("zig cc must be available for AArch64 cross-linking");
    assert!(
        built.status.success(),
        "zig cc aarch64 link failed for {tag}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&built.stdout),
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new("qemu-aarch64")
        .arg(&exe)
        .output()
        .expect("qemu-aarch64 must be available for AArch64 execution");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "qemu-aarch64 execution failed for {tag}: status={} stdout={} stderr={}",
        run.status,
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn stage7_native_stress_all_opt_levels_x64_and_arm64() {
    use OptimizationLevel::{O0, O1, O2, O3};

    for target in [X64, ARM64] {
        let module = build_stress_native_module(target);
        for level in [O0, O1, O2, O3] {
            let lowered = njvm::lower_to_machine(target, &module, level).unwrap();

            // Verify real allocator selection per optimization level.
            let expected_alloc = match level {
                O0 => RegisterAllocator::Legacy,
                O1 => RegisterAllocator::Fastalloc,
                O2 | O3 => RegisterAllocator::Ion,
            };
            for (mf, meta) in lowered.module.functions.iter().zip(lowered.functions.iter()) {
                assert_eq!(mf.regalloc_record.allocator, Some(expected_alloc));
                if level == O0 {
                    assert!(!mf.regalloc_record.used_regalloc2, "O0 must stay lightweight");
                } else {
                    assert!(
                        mf.regalloc_record.used_regalloc2,
                        "{target:?} {level:?} fn {} must use real regalloc2",
                        meta.name
                    );
                    assert!(mf.regalloc_record.num_vregs > 0);
                }
            }

            // Verify call-clobber function has call_sites > 0 and uses int + float + vector classes.
            if level != O0 {
                let clobber_rec = &lowered.module.functions[2].regalloc_record;
                assert!(clobber_rec.used_regalloc2);
                assert!(clobber_rec.num_call_sites >= 1);
                assert!(clobber_rec.num_int_vregs > 0);
                assert!(clobber_rec.num_float_vregs > 0);
                assert!(clobber_rec.num_vector_vregs > 0);
            }

            let obj = compile_native_machine_module_to_object(&lowered).unwrap();
            assert_eq!(obj.symbols.len(), 5);
            for s in &obj.symbols {
                assert!(s.size > 0, "empty symbol {} at {target:?} {level:?}", s.name);
            }

            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if target == X64 {
                link_and_run_x64(&obj, "tests/stage7_regalloc_stress.c", &format!("x64-{level:?}"));
            }
            #[cfg(target_os = "linux")]
            if target == ARM64 {
                link_and_run_arm64_qemu(&obj, "tests/stage7_regalloc_stress.c", &format!("arm64-{level:?}"));
            }
        }
    }
}

#[test]
fn stage7_forced_spill_reload_with_tight_reg_budget_executes_on_x64_and_arm64() {
    use OptimizationLevel::{O1, O2};

    for target in [X64, ARM64] {
        let module = build_stress_native_module(target);
        for level in [O1, O2] {
            let ssa = njvm::lower_to_ssa(target, &module, level).unwrap();
            let mut lowered = lower_native_ssa_module(&ssa, level).unwrap();

            // Re-run regalloc2 on stress_spill_reload_int (idx 0) and
            // stress_call_clobber_int_fp_v128 (idx 2) with an intentionally tight register cap
            // to FORCE real spills, reloads, and call-clobber preservation, then execute on both
            // x86-64 (native) and AArch64 (qemu-aarch64).
            let cfg = lowered.module.config;
            for (idx, gp_cap, fp_cap) in [(0usize, 4u8, 4u8), (2usize, 3u8, 4u8)] {
                let spill_base = (lowered.functions[idx].total_frame_bytes + 15) & !15;
                let outcome = optimize_function_with_regalloc(
                    &mut lowered.module.functions[idx],
                    cfg,
                    RegallocRunConfig {
                        max_gp_regs: Some(gp_cap),
                        max_fp_regs: Some(fp_cap),
                        spill_area: SpillArea::NativeFrame {
                            base_offset: spill_base,
                        },
                        is_native: true,
                        input_config: None,
                    },
                );
                assert!(outcome.record.used_regalloc2);
                assert!(
                    outcome.record.num_spillslots > 0
                        && outcome.record.num_spills > 0
                        && outcome.record.num_reloads > 0,
                    "{target:?} {level:?} fn {} with tight cap ({gp_cap} GP, {fp_cap} FP) must force real spills/reloads: {:?}",
                    lowered.functions[idx].name,
                    outcome.record
                );
                println!(
                    "STAGE7_FORCED_SPILL target={target:?} level={level:?} fn={} rec={:?}",
                    lowered.functions[idx].name,
                    outcome.record
                );
                lowered.functions[idx].total_frame_bytes =
                    spill_base.saturating_add(outcome.spill_frame_bytes);
                if !outcome.entry_param_spills.is_empty() {
                    for (dst, src) in lowered.functions[idx]
                        .param_spill_offsets
                        .iter_mut()
                        .zip(outcome.entry_param_spills.iter())
                    {
                        if dst.is_none() && src.is_some() {
                            *dst = *src;
                        }
                    }
                }
                lowered.functions[idx].regalloc_handled_call_clobbers = outcome.record.whole_function;
            }

            let obj = compile_native_machine_module_to_object(&lowered).unwrap();
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if target == X64 {
                link_and_run_x64(&obj, "tests/stage7_regalloc_stress.c", &format!("tight-x64-{level:?}"));
            }
            #[cfg(target_os = "linux")]
            if target == ARM64 {
                link_and_run_arm64_qemu(&obj, "tests/stage7_regalloc_stress.c", &format!("tight-arm64-{level:?}"));
            }
        }
    }
}

#[test]
fn stage7_dual_frontend_allocation_records_and_sum_loop_report() {
    use OptimizationLevel::{O0, O1, O2, O3};

    let native_mod = build_stress_native_module(X64);
    let wasm_sir = build_wasm_sum_loop_sir();

    for level in [O0, O1, O2, O3] {
        // 1. Native frontend sum_loop
        let native_lowered = njvm::lower_to_machine(X64, &native_mod, level).unwrap();
        let native_rec: &FunctionRegallocRecord = &native_lowered.module.functions[4].regalloc_record;
        let native_obj = compile_native_machine_module_to_object(&native_lowered).unwrap();
        let native_sum_sym = &native_obj.symbols[4];

        // 2. Wasm frontend sum_loop through the exact same codegen-core backend
        let mut backend = X64.backend_config();
        backend.optimization_level = level;
        let prepared = prepare_function(
            PrepareInput {
                config: backend,
                function_index: Some(0),
            },
            ModuleFacts { is_local_func: &[] },
            wasm_sir.clone(),
        )
        .unwrap();
        let mut wasm_lowered = lower_module_with_table_dispatch_modes(
            LowerModuleInput {
                backend,
                functions: vec![LowerFunctionInput {
                    id: codegen_core::machine::machine_ir::MachineFuncId(0),
                    frame: prepared.frame,
                    result_count: 1,
                    ssa: prepared.ssa,
                }],
                use_guard_pages: false,
                use_stack_guard_pages: false,
            },
            &[],
            SelfAbsoluteFunctionRange::default(),
        )
        .unwrap();
        optimize_module(&mut wasm_lowered.module);
        let wasm_rec = &wasm_lowered.module.functions[0].regalloc_record;
        let wasm_obj = codegen_core::arch::compile_module_to_object(
            X64,
            &wasm_lowered.module,
            &wasm_lowered.abi,
        )
        .unwrap();

        let expected_alloc = match level {
            O0 => RegisterAllocator::Legacy,
            O1 => RegisterAllocator::Fastalloc,
            O2 | O3 => RegisterAllocator::Ion,
        };
        assert_eq!(native_rec.allocator, Some(expected_alloc));
        assert_eq!(wasm_rec.allocator, Some(expected_alloc));
        if level == O0 {
            assert!(!native_rec.used_regalloc2);
            assert!(!wasm_rec.used_regalloc2);
        } else {
            assert!(native_rec.used_regalloc2, "Native {level:?} must use regalloc2");
            assert!(wasm_rec.used_regalloc2, "Wasm {level:?} must use regalloc2");
        }
        assert!(native_sum_sym.size > 0);
        assert!(!wasm_obj.sections[0].bytes.is_empty());

        println!(
            "STAGE7_RECORD level={level:?} frontend=native fn=sum_loop bytes={} rec={native_rec:?}",
            native_sum_sym.size
        );
        println!(
            "STAGE7_RECORD level={level:?} frontend=wasm   fn=sum_loop bytes={} rec={wasm_rec:?}",
            wasm_obj.symbols[0].size
        );
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn stage7_sum_loop_disassembly_and_instruction_stack_counts() {
    use OptimizationLevel::{O0, O1, O2, O3};

    let native_mod = build_stress_native_module(X64);
    let wasm_sir = build_wasm_sum_loop_sir();
    let dir = std::env::temp_dir().join(format!("njvm-stage7-disasm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let disasm_and_count = |bytes: &[u8], tag: &str| -> (usize, usize, String) {
        let bin = dir.join(format!("{tag}.bin"));
        std::fs::write(&bin, bytes).unwrap();
        let out = Command::new("objdump")
            .args(["-D", "-b", "binary", "-m", "i386:x86-64", "-M", "intel"])
            .arg(&bin)
            .output()
            .expect("objdump must be available");
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let mut insns = 0usize;
        let mut stack_mem = 0usize;
        let mut body_lines = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim_start();
            if trimmed.contains(":\t") {
                insns += 1;
                if line.contains("[rsp") || line.contains("[rbp") || line.contains("push") || line.contains("pop") {
                    stack_mem += 1;
                }
                body_lines.push(line.to_string());
            }
        }
        (insns, stack_mem, body_lines.join("\n"))
    };

    for level in [O0, O1, O2, O3] {
        // Native sum_loop
        let native_lowered = njvm::lower_to_machine(X64, &native_mod, level).unwrap();
        let native_obj = compile_native_machine_module_to_object(&native_lowered).unwrap();
        let sym = &native_obj.symbols[4];
        let slice = &native_obj.sections[0].bytes[sym.offset as usize..(sym.offset + sym.size) as usize];
        let (n_insns, n_stack, n_asm) = disasm_and_count(slice, &format!("native_sum_{level:?}"));

        // Wasm sum_loop
        let mut backend = X64.backend_config();
        backend.optimization_level = level;
        let prepared = prepare_function(
            PrepareInput {
                config: backend,
                function_index: Some(0),
            },
            ModuleFacts { is_local_func: &[] },
            wasm_sir.clone(),
        )
        .unwrap();
        let mut wasm_lowered = lower_module_with_table_dispatch_modes(
            LowerModuleInput {
                backend,
                functions: vec![LowerFunctionInput {
                    id: codegen_core::machine::machine_ir::MachineFuncId(0),
                    frame: prepared.frame,
                    result_count: 1,
                    ssa: prepared.ssa,
                }],
                use_guard_pages: false,
                use_stack_guard_pages: false,
            },
            &[],
            SelfAbsoluteFunctionRange::default(),
        )
        .unwrap();
        optimize_module(&mut wasm_lowered.module);
        let wasm_obj = codegen_core::arch::compile_module_to_object(
            X64,
            &wasm_lowered.module,
            &wasm_lowered.abi,
        )
        .unwrap();
        let wsym = &wasm_obj.symbols[0];
        let wslice = &wasm_obj.sections[0].bytes[wsym.offset as usize..(wsym.offset + wsym.size) as usize];
        let (w_insns, w_stack, w_asm) = disasm_and_count(wslice, &format!("wasm_sum_{level:?}"));

        assert!(n_insns > 0 && w_insns > 0);
        println!("SUM_LOOP_STATS level={level:?} frontend=native bytes={} insns={n_insns} stack_ops={n_stack}", sym.size);
        println!("SUM_LOOP_STATS level={level:?} frontend=wasm   bytes={} insns={w_insns} stack_ops={w_stack}", wsym.size);
        if level == O2 {
            println!("=== NATIVE sum_loop O2 (Ion) ===\n{n_asm}");
            println!("=== WASM   sum_loop O2 (Ion) ===\n{w_asm}");
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}
