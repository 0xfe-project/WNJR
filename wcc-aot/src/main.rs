use codegen_core::*;
use njvm_ir::*;
use std::{
    env, fs,
    io::{self, Read, Write},
    process::Command,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The optimization level named by NJVM_OPT_LEVEL, O0 when unset.
fn level_from_env() -> njvm::OptimizationLevel {
    match std::env::var("NJVM_OPT_LEVEL").unwrap_or_default().trim() {
        "1" => njvm::OptimizationLevel::O1,
        "2" => njvm::OptimizationLevel::O2,
        "3" => njvm::OptimizationLevel::O3,
        _ => njvm::OptimizationLevel::O0,
    }
}

fn prepare(m: &mut Module) -> Result<Vec<u8>> {
    // In native mode wcc records the static extent in the unused stack global.
    // A 64-bit target carries a second, immutable global holding the image base
    // (0 for a linked executable); it is never read here and is dropped below.
    let (g, extra) = match m.globals.as_slice() {
        [g] => (g, None),
        [g, base] => (g, Some(*base)),
        _ => return Err("expected wcc stack global".into()),
    };
    if extra.is_some_and(|b| b.ty.mutable) {
        return Err("unexpected mutable second global".into());
    }
    let InitExpr::Const(ConstVal::I64(size)) = g.init else {
        return Err("expected LP64 stack".into());
    };
    if !(0..=0x1000000).contains(&size) {
        return Err("invalid data size".into());
    }
    let mut data = vec![0; size as usize];
    for d in m.data.drain(..) {
        let SegmentMode::Active {
            index: 0,
            offset: InitExpr::Const(ConstVal::I32(offset)),
        } = d.mode
        else {
            return Err("unsupported native segment".into());
        };
        let start = usize::try_from(offset)?;
        data.get_mut(start..start + d.bytes.len())
            .ok_or("data out of bounds")?
            .copy_from_slice(&d.bytes);
    }
    m.stack_pointer = None;
    m.globals.clear();
    for e in &mut m.exports {
        if e.name == "main" {
            e.name = "aot_main".into();
        }
    }
    for f in &mut m.functions {
        for op in &mut f.body {
            let (name, dest, src, len, ty) = match op {
                Op::MemoryCopy { dest, src, len } => ("memmove", dest, src, len, AbiType::Ptr),
                Op::MemoryFill { dest, val, len } => ("memset", dest, val, len, AbiType::I32),
                Op::CallC {
                    func_idx,
                    args,
                    sig_override,
                    ..
                } if m.extern_funcs[*func_idx as usize].name == "__wcc_add_i32x4" => {
                    let sig = sig_override.unwrap_or(m.extern_funcs[*func_idx as usize].sig);
                    let sig = &m.call_c_sigs[sig as usize];
                    if sig.ret != AbiType::Void || sig.params != [AbiType::Ptr; 3] {
                        return Err(
                            "expected void __wcc_add_i32x4(int *, const int *, const int *)".into(),
                        );
                    }
                    let [dst, a, b] = args.as_slice() else {
                        return Err("expected three pointers".into());
                    };
                    let load = |p: &Expr| {
                        Expr::Load {
                            ty: MemType::V128,
                            ptr: p.clone().boxed(),
                            offset: 0,
                            align: 0,
                        }
                        .boxed()
                    };
                    *op = Op::Store {
                        ty: MemType::V128,
                        ptr: dst.clone(),
                        val: Expr::SimdBinary {
                            op: SimdBinaryOp::Add(SimdLaneShape::I32x4),
                            lhs: load(a),
                            rhs: load(b),
                        },
                        offset: 0,
                        align: 0,
                    };
                    continue;
                }
                _ => continue,
            };
            let sig = m.call_c_sigs.len() as u32;
            m.call_c_sigs.push(CallCSig {
                params: vec![AbiType::Ptr, ty, AbiType::U64],
                ret: AbiType::Ptr,
                fixed_args: None,
            });
            let func_idx = m.extern_funcs.len() as u32;
            m.extern_funcs.push(ExternFunc {
                name: name.into(),
                sig,
            });
            *op = Op::CallC {
                func_idx,
                sig_override: None,
                args: vec![
                    dest.clone(),
                    src.clone(),
                    Expr::Convert {
                        from: Type::I32,
                        to: Type::U64,
                        val: len.clone().boxed(),
                    },
                ],
                sret_dst: None,
                ret_local: None,
            };
        }
    }
    Ok(data)
}

fn compile(input: &[u8]) -> Result<Vec<u8>> {
    let mut m = njvm_io::read_module(input)?;
    let data = prepare(&mut m)?;
    njvm_ir::verify_module(&m).map_err(|e| format!("{e:?}"))?;
    let target = match env::consts::ARCH {
        "x86_64" => TargetSpec::linux_x86_64_native(),
        "aarch64" => TargetSpec::linux_arm64_native(),
        _ => return Err("unsupported host".into()),
    };
    let level = level_from_env();
    // Stage 6: compile real WCC Native inputs through the unified shared SSA -> MachineIR
    // -> shared architecture backend pipeline (no standalone native emitter bypass).
    let ssa = njvm::lower_to_ssa(target, &m, level).map_err(|e| format!("shared SSA: {e:?}"))?;
    if let Ok(dump_path) = env::var("NJVM_SSA_DUMP") {
        if !dump_path.is_empty() {
            let mut summary = String::new();
            for f in &ssa.functions {
                summary.push_str(&format!(
                    "fn {} (idx={}, exported={}, frame={}B, blocks={}, values={}, calls={})\n",
                    f.name,
                    f.func_index,
                    f.exported,
                    f.frame_bytes,
                    f.program.blocks.len(),
                    f.program.value_types.len(),
                    f.program.call_ops.len(),
                ));
            }
            fs::write(&dump_path, summary)?;
        }
    }
    let lowered = codegen_core::machine::lower_native_ssa_module(&ssa, level)
        .map_err(|e| format!("shared MachineIR: {e:?}"))?;
    if let Ok(dump_path) = env::var("NJVM_MIR_DUMP") {
        if !dump_path.is_empty() {
            let mut summary = String::new();
            for (mf, meta) in lowered.module.functions.iter().zip(lowered.functions.iter()) {
                let ops: usize = mf.program.blocks.iter().map(|b| b.ops.len()).sum();
                summary.push_str(&format!(
                    "fn {} (idx={}, frame={}B, mir_blocks={}, mir_ops={})\n",
                    meta.name,
                    meta.id.0,
                    meta.total_frame_bytes,
                    mf.program.blocks.len(),
                    ops,
                ));
            }
            fs::write(&dump_path, summary)?;
        }
    }
    let mut obj = codegen_core::arch::compile_native_machine_module_to_object(&lowered)
        .map_err(|e| format!("{e:?}"))?;
    // Use ordinary local labels for non-exported C functions.
    for sym in &mut obj.symbols {
        if sym.linkage == SymbolLinkage::Local {
            sym.name = format!(".Lfunc{}", sym.id.0);
        }
    }
    let section = SectionId(1);
    obj.sections.push(SectionData {
        id: section,
        kind: SectionKind::Data,
        name: ".data".into(),
        align: 16,
        bytes: data,
        bss_size: 0,
    });
    if let Some(i) = obj
        .extern_symbols
        .iter()
        .position(|s| s.name == "__wcc_data")
    {
        let id = obj.extern_symbols.remove(i).id;
        for r in &mut obj.relocations {
            if r.target == RelocTarget::ExternSymbol(id) {
                r.target = RelocTarget::SectionOffset { section, offset: 0 };
            }
        }
    }
    Ok(aot_core::emit_elf(&obj)?)
}
fn main() -> Result<()> {
    let out = env::args_os().nth(1).ok_or("missing output")?;
    let rt = env::current_exe()?.with_file_name("libaot_rt.a");
    let mut ir = Vec::new();
    io::stdin().read_to_end(&mut ir)?;
    let elf = compile(&ir)?;
    let path = env::temp_dir().join(format!("program-{}.o", std::process::id()));
    let mut file = fs::File::create_new(&path)?;
    let result = file.write_all(&elf).and_then(|_| {
        Command::new("cc")
            .arg(&path)
            .arg(rt)
            .arg("-o")
            .arg(out)
            .status()
    });
    fs::remove_file(path)?;
    if !result?.success() {
        return Err("system link failed".into());
    }
    Ok(())
}
