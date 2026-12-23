//! Stage 9 automated architecture guards:
//! 1. Shared core crates (`codegen-core`, `jit-core`, `aot-core`) must never reverse-depend
//!    on frontend crates (`wnjr-core`, `wnjr-cli`, `wnjr-wasi`, `njvm`, `wcc-aot`, `njvm-cli`).
//! 2. Deleted duplicate backend trees (`wnjr-core/src/vm/jit/{middle,machine,arch}/*` except thin
//!    host bridge / re-export shims) and the standalone legacy native emitter
//!    (`codegen-core/src/native/{emit,cfg,arithmetic,registers}.rs`) must stay deleted.
//! 3. Production compilation paths (`njvm`, `wcc-aot`, `wnjr-core`) must route through the
//!    unified `codegen-core` pipeline with no bypass or legacy fallback.

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn read_to_string(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

#[test]
fn shared_core_crates_do_not_reverse_depend_on_frontends() {
    let root = workspace_root();
    let shared_cores = ["codegen-core", "jit-core", "aot-core"];
    let forbidden_frontends = [
        "wnjr-core",
        "wnjr-cli",
        "wnjr-wasi",
        "wnjr-tests",
        "njvm\"",
        "njvm =",
        "njvm-cli",
        "njvm-link",
        "njvm-e2e",
        "wcc-aot",
    ];

    for core_crate in shared_cores {
        let manifest = read_to_string(&root.join(core_crate).join("Cargo.toml"));
        for forbidden in forbidden_frontends {
            assert!(
                !manifest.contains(forbidden),
                "shared core crate `{core_crate}` must not reverse-depend on frontend token `{forbidden}`"
            );
        }
    }
}

#[test]
fn duplicate_backends_and_legacy_native_emitter_are_deleted() {
    let root = workspace_root();

    // Standalone legacy native emitter files must not exist.
    for deleted in [
        "codegen-core/src/native/emit.rs",
        "codegen-core/src/native/cfg.rs",
        "codegen-core/src/native/arithmetic.rs",
        "codegen-core/src/native/registers.rs",
    ] {
        assert!(
            !root.join(deleted).exists(),
            "legacy native emitter file must be deleted: {deleted}"
        );
    }

    // wnjr-core duplicate middle/ and machine/ directories must contain only thin mod.rs shims.
    for dir in ["wnjr-core/src/vm/jit/middle", "wnjr-core/src/vm/jit/machine"] {
        let entries: Vec<String> = fs::read_dir(root.join(dir))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries,
            vec!["mod.rs"],
            "duplicate backend directory `{dir}` must only contain thin re-export mod.rs, found {entries:?}"
        );
    }

    // wnjr-core duplicate arch/ ISA backends must not exist; only thin host bridge files remain.
    let mut arch_entries: Vec<String> = fs::read_dir(root.join("wnjr-core/src/vm/jit/arch"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    arch_entries.sort();
    assert_eq!(
        arch_entries,
        vec!["eval.rs", "mod.rs", "shared_64.rs"],
        "wnjr-core/src/vm/jit/arch must contain only thin host JIT bridge files, found {arch_entries:?}"
    );
}

#[test]
fn production_paths_have_no_legacy_fallback_or_bypass() {
    let root = workspace_root();

    // codegen-core/src/native/mod.rs must not expose legacy compile_block / compile_module*
    let native_mod = read_to_string(&root.join("codegen-core/src/native/mod.rs"));
    for forbidden in [
        "pub fn compile_block",
        "pub fn compile_module",
        "compile_module_with_optimization",
        "mod emit;",
        "mod cfg;",
        "mod arithmetic;",
        "mod registers;",
    ] {
        assert!(
            !native_mod.contains(forbidden),
            "codegen-core/src/native/mod.rs still contains legacy symbol `{forbidden}`"
        );
    }

    // njvm/src/lib.rs must route compilation through codegen_core::compile_artifact.
    let njvm_lib = read_to_string(&root.join("njvm/src/lib.rs"));
    assert!(
        njvm_lib.contains("codegen_core::compile_artifact"),
        "njvm/src/lib.rs must use unified codegen_core::compile_artifact"
    );
    assert!(
        !njvm_lib.contains("native::compile_module"),
        "njvm/src/lib.rs must not reference legacy native::compile_module"
    );

    // wcc-aot/src/main.rs must route through njvm::compile_artifact + aot_core::emit_artifact_elf.
    let wcc_aot = read_to_string(&root.join("wcc-aot/src/main.rs"));
    assert!(wcc_aot.contains("njvm::compile_artifact"));
    assert!(wcc_aot.contains("aot_core::emit_artifact_elf"));

    // wnjr-core/src/vm/jit/arch/mod.rs must delegate function compilation to codegen_core::arch.
    let wnjr_arch = read_to_string(&root.join("wnjr-core/src/vm/jit/arch/mod.rs"));
    assert!(wnjr_arch.contains("codegen_core::arch::compile_function"));
    assert!(wnjr_arch.contains("codegen_core::arch::emit_nop_padding_for"));

    // wnjr-core/src/vm/jit/middle/mod.rs and machine/mod.rs must re-export from codegen_core.
    let wnjr_middle = read_to_string(&root.join("wnjr-core/src/vm/jit/middle/mod.rs"));
    assert!(wnjr_middle.contains("codegen_core::middle"));
    let wnjr_machine = read_to_string(&root.join("wnjr-core/src/vm/jit/machine/mod.rs"));
    assert!(wnjr_machine.contains("codegen_core::machine"));
}
