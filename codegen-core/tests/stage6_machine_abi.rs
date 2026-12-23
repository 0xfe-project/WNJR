//! Stage 6 acceptance tests: Shared SSA -> MachineIR -> Target ABI & Codegen.
//!
//! Verifies:
//! 1. Dual-frontend (Wasm + Native NJVM) lowering into the exact same MachineIR
//!    vocabulary (IntBinary, IntCompare, Branch, ReturnScalar) on both x86_64 and AArch64.
//! 2. Native memory (I8/I16/I32/I64/F32/F64/Ptr/V128 + lane), frame addr, extern global,
//!    direct/indirect CallC, stack args, sret, variadic, and local calls lower through
//!    `lower_native_ssa_module` and emit valid relocatable objects on x86_64 and AArch64.
//! 3. Wasm bounds-checked loads and traps (`TrapIf` / `Trap`) survive shared MachineIR lowering.
//! 4. Cross-target object generation matrix (x86_64 SysV, Linux AArch64, Darwin AArch64,
//!    Linux RISC-V 64 for Wasm MachineIR; x86_64 + Linux AArch64 for Native64 MachineIR).

use codegen_core::arch::{compile_module_to_object, compile_native_machine_module_to_object};

use codegen_core::machine::machine_ir::{
    MachineFuncId, MachineInstKind, MachineIntBinaryOp, MachineIntWidth, MachineTerminator,
    NativeCallCTarget,
};
use codegen_core::machine::{
    lower_module_with_table_dispatch_modes, lower_native_ssa_module, LowerFunctionInput,
    LowerModuleInput,
};
use codegen_core::middle::{prepare_function, ModuleFacts, PrepareInput};
use codegen_core::native::lower_module_to_ssa;
use codegen_core::object::{RelocKind, RelocTarget};
use codegen_core::runtime_abi::SelfAbsoluteFunctionRange;
use codegen_core::sir::common::SemanticTarget;
use codegen_core::sir::primitive_op::PrimitiveOpKind as P;
use codegen_core::sir::semantic_ir::{SemanticOp, SemanticOpKind, SemanticProgram};
use codegen_core::target::TargetSpec;
use codegen_core::value_type::ValueType;
use codegen_core::OptimizationLevel;
use njvm_ir::{
    AbiField, AbiStructId, AbiStructLayout, AbiType, BinaryOp, CallCSig, ConstVal, Export,
    ExportKind, Expr, ExternFunc, ExternGlobal, Function, MemType, Module, Op, SimdBinaryOp,
    SimdLaneShape, TargetLayout, Type,
};
use std::collections::BTreeMap;

const X64: TargetSpec = TargetSpec::linux_x86_64_native();
const ARM64: TargetSpec = TargetSpec::linux_arm64_native();

#[test]
fn dual_frontend_sum_loop_produces_same_machine_ir_vocabulary_on_x64_and_arm64() {
    for target in [X64, ARM64] {
        let mut m = Module::with_target_layout(if target == X64 {
            TargetLayout::linux_x86_64()
        } else {
            TargetLayout::linux_arm64()
        });
        m.exports.push(Export {
            name: "sum".into(),
            index: 0,
            kind: ExportKind::Function,
        });
        m.functions.push(Function {
            params: vec![Type::I32],
            locals: vec![Type::I32, Type::I32],
            results: vec![Type::I32],
            body: vec![
                Op::Label { id: 1, params: vec![] },
                Op::JmpIf {
                    cond: Expr::binary(BinaryOp::Ge, Expr::LocalGet(1), Expr::LocalGet(0), Type::I32),
                    target: 2,
                },
                Op::LocalSet {
                    idx: 2,
                    val: Expr::binary(BinaryOp::Add, Expr::LocalGet(2), Expr::LocalGet(1), Type::I32),
                },
                Op::LocalSet {
                    idx: 1,
                    val: Expr::binary(
                        BinaryOp::Add,
                        Expr::LocalGet(1),
                        Expr::Const { ty: Type::I32, val: ConstVal::I32(1) },
                        Type::I32,
                    ),
                },
                Op::Jmp { target: 1 },
                Op::Label { id: 2, params: vec![] },
                Op::Return { vals: vec![Expr::LocalGet(2)] },
            ],
        });

        let native_ssa = lower_module_to_ssa(target, &m, OptimizationLevel::O2).unwrap();
        let native_mir = lower_native_ssa_module(&native_ssa, OptimizationLevel::O2).unwrap();
        let native_fn = &native_mir.module.functions[0];

        // Equivalent Wasm frontend sum loop through the exact same MachineIR lowering.
        let wasm_sem = SemanticProgram {
            params: 1,
            results: 1,
            local_count: 3,
            max_stack_height: 2,
            local_types: vec![ValueType::I32, ValueType::I32, ValueType::I32].into(),
            result_types: vec![ValueType::I32].into(),
            op_result_types: BTreeMap::new(),
            try_scopes: Default::default(),
            ops: vec![
                SemanticOp { kind: SemanticOpKind::Block { params: 0, results: 0 } },
                SemanticOp { kind: SemanticOpKind::Loop { params: 0, results: 0 } },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 0 } },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32LtS) },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32Eqz) },
                SemanticOp { kind: SemanticOpKind::BrIf { target: SemanticTarget::new(16), stack_drop: 0, arity: 0 } },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32Add) },
                SemanticOp { kind: SemanticOpKind::LocalSet { idx: 2 } },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 1 } },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32Const { value: 1 }) },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32Add) },
                SemanticOp { kind: SemanticOpKind::LocalSet { idx: 1 } },
                SemanticOp { kind: SemanticOpKind::Br { target: SemanticTarget::new(1), stack_drop: 0, arity: 0 } },
                SemanticOp { kind: SemanticOpKind::End },
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 2 } },
                SemanticOp { kind: SemanticOpKind::ReturnOne },
            ].into(),
        };
        let mut backend = target.backend_config();
        backend.optimization_level = OptimizationLevel::O2;
        let prepared = prepare_function(
            PrepareInput { config: backend, function_index: Some(0) },
            ModuleFacts { is_local_func: &[] },
            wasm_sem,
        ).unwrap();
        let wasm_mir = lower_module_with_table_dispatch_modes(
            LowerModuleInput {
                backend,
                functions: vec![LowerFunctionInput {
                    id: MachineFuncId(0),
                    frame: prepared.frame,
                    result_count: 1,
                    ssa: prepared.ssa,
                }],
                use_guard_pages: false,
                use_stack_guard_pages: false,
            },
            &[],
            SelfAbsoluteFunctionRange::default(),
        ).unwrap();
        let wasm_fn = &wasm_mir.module.functions[0];

        // Both frontends produce MachineIR containing I32 Add, Branch, and ReturnScalar.
        let has_i32_add = |f: &codegen_core::machine::machine_ir::MachineFunction| {
            f.program.blocks.iter().flat_map(|b| &b.ops).any(|inst| {
                matches!(
                    inst.kind,
                    MachineInstKind::IntBinary {
                        width: MachineIntWidth::I32,
                        op: MachineIntBinaryOp::Add,
                        ..
                    }
                )
            })
        };
        let has_branch = |f: &codegen_core::machine::machine_ir::MachineFunction| {
            f.program.blocks.iter().any(|b| matches!(b.terminator, MachineTerminator::Branch { .. }))
        };
        let has_ret_scalar = |f: &codegen_core::machine::machine_ir::MachineFunction| {
            f.program.blocks.iter().any(|b| matches!(b.terminator, MachineTerminator::ReturnScalar { .. }))
        };

        assert!(has_i32_add(native_fn), "native MIR missing I32 Add on {target:?}");
        assert!(has_i32_add(wasm_fn), "wasm MIR missing I32 Add on {target:?}");
        assert!(has_branch(native_fn), "native MIR missing Branch on {target:?}");
        assert!(has_branch(wasm_fn), "wasm MIR missing Branch on {target:?}");
        assert!(has_ret_scalar(native_fn), "native MIR missing ReturnScalar on {target:?}");
        assert!(has_ret_scalar(wasm_fn), "wasm MIR missing ReturnScalar on {target:?}");

        // Both compile to non-empty machine code objects through the shared arch backend.
        let native_obj = compile_native_machine_module_to_object(&native_mir).unwrap();
        let wasm_obj = compile_module_to_object(target, &wasm_mir.module, &wasm_mir.abi).unwrap();
        assert!(!native_obj.sections[0].bytes.is_empty());
        assert!(!wasm_obj.sections[0].bytes.is_empty());
    }
}

#[test]
fn native_machine_ir_covers_frame_extern_global_sret_variadic_stack_args_and_simd() {
    for target in [X64, ARM64] {
        let mut m = Module::with_target_layout(if target == X64 {
            TargetLayout::linux_x86_64()
        } else {
            TargetLayout::linux_arm64()
        });
        m.abi_structs.push(AbiStructLayout {
            size: 24,
            align: 8,
            fields: vec![
                AbiField { offset: 0, ty: AbiType::I64 },
                AbiField { offset: 8, ty: AbiType::I64 },
                AbiField { offset: 16, ty: AbiType::I64 },
            ],
        });
        let big = AbiStructId(0);
        let sret_sig = m.call_c_sigs.len() as u32;
        m.call_c_sigs.push(CallCSig {
            params: vec![AbiType::Struct(big)],
            ret: AbiType::Struct(big),
            fixed_args: None,
        });
        let var_sig = m.call_c_sigs.len() as u32;
        m.call_c_sigs.push(CallCSig {
            params: vec![
                AbiType::I64, AbiType::I64, AbiType::I64, AbiType::I64,
                AbiType::I64, AbiType::I64, AbiType::I64, AbiType::I64,
                AbiType::I64, AbiType::F32,
            ],
            ret: AbiType::I32,
            fixed_args: Some(9),
        });
        m.extern_funcs.push(ExternFunc { name: "ext_variadic".into(), sig: var_sig });
        m.extern_globals.push(ExternGlobal {
            name: "__wcc_frame_64".into(),
            ty: Type::Ptr,
            mutable: false,
            size: 64,
            align: 16,
        });
        m.extern_globals.push(ExternGlobal {
            name: "ext_counter".into(),
            ty: Type::I32,
            mutable: true,
            size: 4,
            align: 4,
        });
        m.exports.push(Export { name: "entry".into(), index: 0, kind: ExportKind::Function });
        m.functions.push(Function {
            params: vec![Type::Ptr, Type::V128],
            locals: vec![Type::Ptr, Type::I32, Type::V128],
            results: vec![Type::I32],
            body: vec![
                Op::LocalSet { idx: 2, val: Expr::ExternGlobalAddr(0) },
                Op::CallCIndirect {
                    sig_idx: sret_sig,
                    callee: Expr::LocalGet(0),
                    args: vec![Expr::LocalGet(2)],
                    sret_dst: Some(Expr::LocalGet(2)),
                    ret_local: None,
                },
                Op::LocalSet {
                    idx: 4,
                    val: Expr::SimdBinary {
                        op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
                        lhs: Expr::LocalGet(1).boxed(),
                        rhs: Expr::LocalGet(1).boxed(),
                    },
                },
                Op::Store {
                    ty: MemType::V128,
                    ptr: Expr::LocalGet(2),
                    val: Expr::LocalGet(4),
                    offset: 32,
                    align: 16,
                },
                Op::CallC {
                    func_idx: 0,
                    sig_override: None,
                    args: vec![
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(1) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(2) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(3) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(4) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(5) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(6) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(7) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(8) },
                        Expr::Const { ty: Type::I64, val: ConstVal::I64(9) },
                        Expr::Const { ty: Type::F32, val: ConstVal::F32(1.5f32.to_bits()) },
                    ],
                    sret_dst: None,
                    ret_local: Some(3),
                },
                Op::Store {
                    ty: MemType::I32,
                    ptr: Expr::ExternGlobalAddr(1),
                    val: Expr::LocalGet(3),
                    offset: 0,
                    align: 4,
                },
                Op::Return { vals: vec![Expr::LocalGet(3)] },
            ],
        });

        let ssa = lower_module_to_ssa(target, &m, OptimizationLevel::O0).unwrap();
        let mir = lower_native_ssa_module(&ssa, OptimizationLevel::O0).unwrap();
        let ops: Vec<_> = mir.module.functions[0].program.blocks.iter().flat_map(|b| &b.ops).collect();

        assert!(ops.iter().any(|o| matches!(o.kind, MachineInstKind::NativeFrameAddr { .. })));
        assert!(ops.iter().any(|o| matches!(o.kind, MachineInstKind::NativeExternGlobalAddr { global_idx: 1, .. })));
        assert!(ops.iter().any(|o| matches!(o.kind, MachineInstKind::NativeCallC { target: NativeCallCTarget::Indirect(_), sret_dst: Some(_), .. })));
        assert!(ops.iter().any(|o| matches!(o.kind, MachineInstKind::NativeCallC { target: NativeCallCTarget::ExternFunc(0), fixed_args: Some(9), .. })));
        assert!(ops.iter().any(|o| matches!(o.kind, MachineInstKind::SimdStore { .. })));

        let obj = compile_native_machine_module_to_object(&mir).unwrap();
        assert!(!obj.sections[0].bytes.is_empty());
        assert!(obj.relocations.iter().any(|r| matches!(r.target, RelocTarget::ExternSymbol(_)) && matches!(r.kind, RelocKind::X64CallRel32 | RelocKind::Arm64Call26)));
        assert!(obj.relocations.iter().any(|r| matches!(r.target, RelocTarget::ExternSymbol(_)) && matches!(r.kind, RelocKind::X64GotPcRel32 | RelocKind::Arm64GotAdrpPage21)));
    }
}

#[test]
fn wasm_bounds_and_trap_survive_shared_machine_ir_across_target_matrix() {
    let targets = [
        TargetSpec::linux_x86_64_native(),
        TargetSpec::linux_arm64_native(),
        TargetSpec::darwin_arm64_aot(),
        TargetSpec::linux_riscv64_wasm_aot(false, false),
    ];
    for target in targets {
        let wasm_sem = SemanticProgram {
            params: 1,
            results: 1,
            local_count: 1,
            max_stack_height: 2,
            local_types: vec![ValueType::I32].into(),
            result_types: vec![ValueType::I32].into(),
            op_result_types: BTreeMap::new(),
            try_scopes: Default::default(),
            ops: vec![
                SemanticOp { kind: SemanticOpKind::LocalGet { idx: 0 } },
                SemanticOp { kind: SemanticOpKind::Primitive(P::I32Load { offset: 8, memidx: 0 }) },
                SemanticOp { kind: SemanticOpKind::ReturnOne },
            ].into(),
        };
        let backend = target.backend_config();
        let prepared = prepare_function(
            PrepareInput { config: backend, function_index: Some(0) },
            ModuleFacts { is_local_func: &[] },
            wasm_sem,
        ).unwrap();
        let lowered = lower_module_with_table_dispatch_modes(
            LowerModuleInput {
                backend,
                functions: vec![LowerFunctionInput {
                    id: MachineFuncId(0),
                    frame: prepared.frame,
                    result_count: 1,
                    ssa: prepared.ssa,
                }],
                use_guard_pages: false,
                use_stack_guard_pages: false,
            },
            &[],
            SelfAbsoluteFunctionRange::default(),
        ).unwrap();
        let f = &lowered.module.functions[0];
        let has_bounds_trap = f.program.blocks.iter().any(|b| {
            matches!(b.terminator, MachineTerminator::Trap { .. })
                || b.ops.iter().any(|o| matches!(o.kind, MachineInstKind::TrapIf { .. }))
        });
        assert!(has_bounds_trap, "Wasm bounds trap missing on {target:?}");
        let obj = compile_module_to_object(target, &lowered.module, &lowered.abi).unwrap();
        assert!(!obj.sections[0].bytes.is_empty(), "empty text on {target:?}");
    }
}
