//! Stage 8 acceptance test: Wasm JIT execution AND unified `CompiledArtifact`
//! object emission (`wnjr_core::Instance::compile_to_artifact` -> `aot_core::emit_artifact_elf`
//! and `jit_core::LoadedArtifact`).

use aot_core::emit_artifact_elf;
use codegen_core::{ArtifactFrontend, OptimizationLevel, SectionKind, TargetSpec};
use wnjr_core::{Config, Engine, Instance, Value};

#[test]
fn wasm_jit_and_unified_compiled_artifact_object_path() {
    let wasm = wat::parse_str(
        r#"(module
            (func $helper (param i32) (result i32)
                local.get 0
                i32.const 3
                i32.mul
                i32.const 7
                i32.add)
            (func (export "compute") (param i32) (result i32)
                local.get 0
                call $helper
                local.get 0
                i32.add)
        )"#,
    )
    .expect("valid wat");

    let engine = Engine::new(Config::new()).expect("engine");
    let mut inst = Instance::new(&engine, &wasm, &[]).expect("instantiate");

    let res = inst.invoke("compute", &[Value::I32(10)]).expect("invoke");
    assert_eq!(res, vec![Value::I32(47)]);

    for target in [
        TargetSpec::linux_x86_64_native(),
        TargetSpec::linux_arm64_native(),
    ] {
        for level in [OptimizationLevel::O0, OptimizationLevel::O2] {
            let artifact = inst
                .compile_to_artifact(target, level)
                .expect("compile_to_artifact");
            assert_eq!(artifact.metadata.frontend, ArtifactFrontend::Wasm);
            assert_eq!(artifact.metadata.optimization_level, level);
            assert_eq!(artifact.metadata.functions.len(), 2);
            assert!(artifact
                .sections()
                .iter()
                .any(|s| s.kind == SectionKind::Text && !s.bytes.is_empty()));
            assert!(artifact.symbols().len() >= 2);
            assert!(
                !artifact.relocations().is_empty(),
                "direct call $helper must produce a relocation in CompiledArtifact"
            );

            let elf = emit_artifact_elf(&artifact).expect("emit_artifact_elf");
            assert_eq!(&elf[..4], b"\x7fELF");
            let e_machine = u16::from_le_bytes([elf[18], elf[19]]);
            let expected_machine = match target.arch {
                codegen_core::TargetArch::X86_64 => 62,
                codegen_core::TargetArch::AArch64 => 183,
                _ => unreachable!(),
            };
            assert_eq!(e_machine, expected_machine);
        }
    }

    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        use jit_core::{live_loaded_artifact_count, FnResolver, LoadedArtifact};
        let host_target = if cfg!(target_arch = "x86_64") {
            TargetSpec::linux_x86_64_native()
        } else {
            TargetSpec::linux_arm64_native()
        };
        let artifact = inst
            .compile_to_artifact(host_target, OptimizationLevel::O2)
            .expect("host wasm artifact");
        let before = live_loaded_artifact_count();
        let dummy_helper = 0x1000usize;
        let resolver = FnResolver(|_sym: &codegen_core::ExternSymbol| Some(dummy_helper));
        let loaded = LoadedArtifact::load(&artifact, &resolver).expect("load wasm artifact");
        assert!(loaded.is_published());
        assert!(loaded.symbol_addr("func_0").is_some());
        assert!(loaded.symbol_addr("func_1").is_some());
        assert_eq!(live_loaded_artifact_count(), before + 1);
        drop(loaded);
        assert_eq!(live_loaded_artifact_count(), before);
    }
}
