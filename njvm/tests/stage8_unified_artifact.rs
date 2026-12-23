#![cfg(all(
    feature = "jit",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};

use aot_core::emit_artifact_elf;
use codegen_core::{
    ArtifactFrontend, ExternSymbol, OptimizationLevel, RelocKind, RelocTarget, Relocation,
    SectionData, SectionId, SectionKind, StaticDataInput, SymbolId, TargetSpec,
};
use jit_core::{
    dlsym::HostProcess, live_loaded_artifact_count, ChainedResolver, FnResolver, LoadedArtifact,
};
use njvm_ir::{
    AbiType, BinaryOp, CallCSig, ConstVal, Export, ExportKind, Expr, ExternFunc, ExternGlobal,
    Function, Module, Op, TargetLayout, Type,
};

fn host_target_and_layout() -> (TargetSpec, TargetLayout) {
    #[cfg(target_arch = "x86_64")]
    {
        (
            TargetSpec::linux_x86_64_native(),
            TargetLayout::linux_x86_64(),
        )
    }
    #[cfg(target_arch = "aarch64")]
    {
        (TargetSpec::linux_arm64_native(), TargetLayout::linux_arm64())
    }
}

static JIT_SIDE_EFFECT_LOG: AtomicI64 = AtomicI64::new(0);

extern "C" fn host_record_side_effect(delta: i64) -> i64 {
    JIT_SIDE_EFFECT_LOG.fetch_add(delta, Ordering::SeqCst) + delta
}

fn build_side_effect_module(layout: TargetLayout) -> Module {
    let mut m = Module::new();
    m.target_layout = layout;
    m.call_c_sigs.push(CallCSig {
        params: [AbiType::I64].into_iter().collect(),
        ret: AbiType::I64,
        fixed_args: None,
    });
    m.extern_funcs.push(ExternFunc {
        name: "host_record_side_effect".into(),
        sig: 0,
    });
    m.extern_globals.push(ExternGlobal {
        name: "__static_counter".into(),
        ty: Type::I64,
        size: 8,
        align: 8,
        mutable: true,
    });

    let mut helper = Function::new(vec![Type::I64], vec![Type::I64], vec![]);
    helper.body.push(Op::Return {
        vals: vec![Expr::Binary {
            op: BinaryOp::Add,
            ty: Type::I64,
            lhs: Box::new(Expr::Binary {
                op: BinaryOp::Mul,
                ty: Type::I64,
                lhs: Box::new(Expr::LocalGet(0)),
                rhs: Box::new(Expr::Const {
                    ty: Type::I64,
                    val: ConstVal::I64(3),
                }),
            }),
            rhs: Box::new(Expr::Const {
                ty: Type::I64,
                val: ConstVal::I64(7),
            }),
        }],
    });
    m.functions.push(helper);

    let mut entry = Function::new(
        vec![Type::I64],
        vec![Type::I64],
        vec![Type::I64, Type::I64, Type::I64],
    );
    entry.body.push(Op::LocalSet {
        idx: 1,
        val: Expr::Call {
            func_idx: 0,
            args: vec![Expr::LocalGet(0)],
        },
    });
    entry.body.push(Op::LocalSet {
        idx: 2,
        val: Expr::Binary {
            op: BinaryOp::Add,
            ty: Type::I64,
            lhs: Box::new(Expr::Load {
                ty: njvm_ir::MemType::I64,
                ptr: Box::new(Expr::ExternGlobalAddr(0)),
                offset: 0,
                align: 8,
            }),
            rhs: Box::new(Expr::LocalGet(1)),
        },
    });
    entry.body.push(Op::Store {
        ty: njvm_ir::MemType::I64,
        ptr: Expr::ExternGlobalAddr(0),
        val: Expr::LocalGet(2),
        offset: 0,
        align: 8,
    });
    entry.body.push(Op::CallC {
        func_idx: 0,
        sig_override: None,
        args: [Expr::LocalGet(2)].into_iter().collect(),
        sret_dst: None,
        ret_local: Some(3),
    });
    entry.body.push(Op::Return {
        vals: vec![Expr::LocalGet(3)],
    });
    m.functions.push(entry);

    m.exports.push(Export {
        name: "entry_fn".into(),
        kind: ExportKind::Function,
        index: 1,
    });
    m
}

#[test]
fn same_artifact_jit_load_and_aot_link_match_return_side_effects_and_extern_calls() {
    let (target, layout) = host_target_and_layout();
    let module = build_side_effect_module(layout);
    let init_counter = 100i64.to_le_bytes().to_vec();

    for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
        let artifact = njvm::compile_artifact(
            target,
            &module,
            level,
            Some(StaticDataInput {
                section_name: ".data".into(),
                align: 8,
                bytes: init_counter.clone(),
                bind_extern_symbol: Some("__static_counter".into()),
            }),
        )
        .expect("compile_artifact");

        assert_eq!(artifact.metadata.frontend, ArtifactFrontend::NjvmNative);
        assert_eq!(artifact.metadata.optimization_level, level);
        assert_eq!(artifact.metadata.functions.len(), 2);
        assert!(artifact
            .sections()
            .iter()
            .any(|s| s.kind == SectionKind::Text && !s.bytes.is_empty()));
        assert!(artifact
            .sections()
            .iter()
            .any(|s| s.kind == SectionKind::Data && s.bytes == init_counter));
        assert!(artifact.find_symbol("entry_fn").is_some());
        assert!(artifact
            .extern_symbols()
            .iter()
            .any(|s| s.name == "host_record_side_effect"));
        assert!(!artifact.relocations().is_empty());

        JIT_SIDE_EFFECT_LOG.store(0, Ordering::SeqCst);
        let host = HostProcess::open().expect("dlopen(NULL)");
        let custom = FnResolver(|sym: &ExternSymbol| match sym.name.as_str() {
            "host_record_side_effect" => Some(host_record_side_effect as *const () as usize),
            _ => None,
        });
        let resolver = ChainedResolver {
            primary: &custom,
            fallback: &host,
        };
        let loaded = LoadedArtifact::load(&artifact, &resolver).expect("JIT load");
        assert!(loaded.is_published());
        let entry: unsafe extern "C" fn(i64) -> i64 =
            unsafe { loaded.fn_ptr("entry_fn").expect("entry_fn ptr") };
        let r1 = unsafe { entry(10) };
        let r2 = unsafe { entry(5) };
        let jit_log = JIT_SIDE_EFFECT_LOG.load(Ordering::SeqCst);
        assert_eq!((r1, r2, jit_log), (137, 296, 296));
        drop(loaded);

        let elf = emit_artifact_elf(&artifact).expect("emit_artifact_elf");
        let dir = std::env::temp_dir().join(format!(
            "njvm-stage8-same-{}-{:?}",
            std::process::id(),
            level
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let obj_path = dir.join("mod.o");
        let driver_path = dir.join("driver.c");
        let bin_path = dir.join("runner");
        fs::write(&obj_path, &elf).unwrap();
        fs::write(
            &driver_path,
            r#"
#include <stdio.h>
#include <stdint.h>
static int64_t side_effect_log = 0;
int64_t host_record_side_effect(int64_t delta) {
    side_effect_log += delta;
    return side_effect_log;
}
extern int64_t entry_fn(int64_t x);
int main(void) {
    int64_t r1 = entry_fn(10);
    int64_t r2 = entry_fn(5);
    printf("%lld %lld %lld\n", (long long)r1, (long long)r2, (long long)side_effect_log);
    return 0;
}
"#,
        )
        .unwrap();
        let link = Command::new("cc")
            .arg(&obj_path)
            .arg(&driver_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .unwrap();
        assert!(
            link.status.success(),
            "cc link failed: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        let run = Command::new(&bin_path).output().unwrap();
        assert!(run.status.success(), "aot runner failed: {run:?}");
        let aot_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        assert_eq!(aot_out, format!("{r1} {r2} {jit_log}"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn jit_loader_covers_symbol_failure_relocation_error_permissions_and_release() {
    let (target, layout) = host_target_and_layout();
    let module = build_side_effect_module(layout);
    let mut artifact = njvm::compile_artifact(
        target,
        &module,
        OptimizationLevel::O0,
        Some(StaticDataInput {
            section_name: ".data".into(),
            align: 8,
            bytes: 42i64.to_le_bytes().to_vec(),
            bind_extern_symbol: Some("__static_counter".into()),
        }),
    )
    .expect("compile_artifact");

    let ro_id = SectionId(99);
    artifact.object.sections.push(SectionData {
        id: ro_id,
        kind: SectionKind::Rodata,
        name: ".rodata".into(),
        align: 16,
        bytes: b"stage8-rodata-check".to_vec(),
        bss_size: 0,
    });

    let before = live_loaded_artifact_count();
    let empty_resolver = FnResolver(|_: &ExternSymbol| None);
    let err = LoadedArtifact::load(&artifact, &empty_resolver)
        .err()
        .expect("missing symbol must fail");
    assert!(
        err.contains("unresolved host symbol: host_record_side_effect"),
        "unexpected error: {err}"
    );
    assert_eq!(live_loaded_artifact_count(), before);

    let mut bad_reloc_artifact = artifact.clone();
    bad_reloc_artifact.object.relocations.push(Relocation {
        section: SectionId(0),
        offset: 0x1000_0000,
        kind: RelocKind::Abs64,
        target: RelocTarget::LocalSymbol(SymbolId(0)),
        addend: 0,
    });
    let ok_resolver = FnResolver(|sym: &ExternSymbol| match sym.name.as_str() {
        "host_record_side_effect" => Some(host_record_side_effect as *const () as usize),
        _ => None,
    });
    let reloc_err = LoadedArtifact::load(&bad_reloc_artifact, &ok_resolver)
        .err()
        .expect("out-of-bounds relocation must fail");
    assert!(
        reloc_err.contains("relocation failed"),
        "unexpected reloc error: {reloc_err}"
    );
    assert_eq!(live_loaded_artifact_count(), before);

    let loaded = LoadedArtifact::load(&artifact, &ok_resolver).expect("valid load");
    assert_eq!(live_loaded_artifact_count(), before + 1);
    let (text_start, _) = loaded.text_range();
    let (ro_start, _) = loaded.rodata_range().expect("rodata mapped");
    let (rw_start, _) = loaded.rwdata_range().expect("rwdata mapped");

    let maps = fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps");
    let find_perms = |addr: usize| -> Option<String> {
        for line in maps.lines() {
            let mut parts = line.split_whitespace();
            let range = parts.next()?;
            let perms = parts.next()?;
            let (lo, hi) = range.split_once('-')?;
            let lo = usize::from_str_radix(lo, 16).ok()?;
            let hi = usize::from_str_radix(hi, 16).ok()?;
            if addr >= lo && addr < hi {
                return Some(perms.to_string());
            }
        }
        None
    };
    assert_eq!(find_perms(text_start).as_deref(), Some("r-xp"));
    assert_eq!(find_perms(ro_start).as_deref(), Some("r--p"));
    assert_eq!(find_perms(rw_start).as_deref(), Some("rw-p"));

    drop(loaded);
    assert_eq!(live_loaded_artifact_count(), before);
    let maps_after = fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps after drop");
    let still_mapped = |addr: usize| -> bool {
        maps_after.lines().any(|line| {
            let Some(range) = line.split_whitespace().next() else {
                return false;
            };
            let Some((lo, hi)) = range.split_once('-') else {
                return false;
            };
            let Ok(lo) = usize::from_str_radix(lo, 16) else {
                return false;
            };
            let Ok(hi) = usize::from_str_radix(hi, 16) else {
                return false;
            };
            addr >= lo && addr < hi
        })
    };
    assert!(!still_mapped(text_start));
    assert!(!still_mapped(ro_start));
    assert!(!still_mapped(rw_start));
}

#[test]
fn wcc_four_benchmarks_run_on_both_njvm_jit_and_aot_with_matching_checksums() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let cc = root.join("njvm-cc");
    assert!(Command::new("make")
        .current_dir(&cc)
        .arg("wcc")
        .status()
        .unwrap()
        .success());
    assert!(Command::new("cargo")
        .current_dir(&root)
        .args(["build", "-p", "wcc-aot", "-q"])
        .status()
        .unwrap()
        .success());
    fs::copy(root.join("target/debug/wcc-aot"), cc.join("wcc-aot")).unwrap();

    let dir = std::env::temp_dir().join(format!("njvm-stage8-benches-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let expected = [
        ("pi", "checksum 452413269"),
        ("nqueens", "checksum 365596"),
        ("matmul", "checksum 10276522263000"),
        ("mergesort", "checksum 4579674966457524707"),
    ];

    for (name, expect_checksum) in expected {
        let src = cc.join("bench").join(format!("{name}.c"));
        let mp_path = dir.join(format!("{name}.mp"));
        let aot_path = dir.join(format!("{name}.aot"));

        let build_mp = Command::new(cc.join("wcc"))
            .arg("--target=native")
            .arg(&src)
            .arg("-o")
            .arg(&mp_path)
            .output()
            .unwrap();
        assert!(
            build_mp.status.success(),
            "wcc .mp failed for {name}: {}",
            String::from_utf8_lossy(&build_mp.stderr)
        );

        let jit_run = Command::new(env!("CARGO_BIN_EXE_njvm-jit"))
            .env("NJVM_OPT_LEVEL", "2")
            .arg(&mp_path)
            .output()
            .unwrap();
        assert!(
            jit_run.status.success(),
            "njvm-jit failed for {name}: {jit_run:?}"
        );
        let jit_out = String::from_utf8_lossy(&jit_run.stdout).trim().to_string();

        let build_aot = Command::new(cc.join("wcc"))
            .env("NJVM_OPT_LEVEL", "2")
            .arg("--target=native")
            .arg(&src)
            .arg("-o")
            .arg(&aot_path)
            .output()
            .unwrap();
        assert!(
            build_aot.status.success(),
            "wcc aot failed for {name}: {}",
            String::from_utf8_lossy(&build_aot.stderr)
        );

        let aot_run = Command::new(&aot_path).output().unwrap();
        assert!(
            aot_run.status.success(),
            "aot bin failed for {name}: {aot_run:?}"
        );
        let aot_out = String::from_utf8_lossy(&aot_run.stdout).trim().to_string();

        assert_eq!(jit_out, expect_checksum, "JIT checksum mismatch for {name}");
        assert_eq!(aot_out, expect_checksum, "AOT checksum mismatch for {name}");
        assert_eq!(jit_out, aot_out, "JIT vs AOT mismatch for {name}");
    }

    let _ = fs::remove_dir_all(&dir);
}
