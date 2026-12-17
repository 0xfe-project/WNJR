use aot_core::emit_elf;
use codegen_core::{arch::compile_module_to_object, machine::machine_ir::*, *};
use std::{fs, process::Command};

// Build a constant pool through the real backend, then add a freestanding
// Linux entry point that loads the exit status indirectly through .data.
fn fixture(target: TargetSpec) -> CompiledObject {
    let module = MachineModule {
        config: target.backend_config(),
        functions: vec![],
        consts: vec![MachineConstData {
            id: MachineConstId(0),
            align: 8,
            bytes: vec![0, 42, 0, 0, 0, 0, 0, 0],
        }],
    };
    let abi = MachineModuleAbi {
        memory0_is64: target.memory0_is64(),
        memory0_shared: target.memory0_is_shared(),
        functions: vec![],
    };
    let mut obj = compile_module_to_object(target, &module, &abi).unwrap();
    let ro = obj
        .sections
        .iter()
        .find(|s| s.kind == SectionKind::Rodata)
        .unwrap()
        .id;
    let text = obj
        .sections
        .iter_mut()
        .find(|s| s.kind == SectionKind::Text)
        .unwrap();
    let data = SectionId(77);
    let ptr = SymbolId(32);
    let mut reference = |offset, kind, addend| {
        obj.relocations.push(Relocation {
            section: text.id,
            offset,
            kind,
            target: RelocTarget::LocalSymbol(ptr),
            addend,
        })
    };
    if target.arch == TargetArch::X86_64 {
        reference(3, RelocKind::X64PcRel32, -4);
        // mov rax,[rip+ptr]; movzx edi,byte [rax]; exit(edi)
        text.bytes = vec![
            0x48, 0x8b, 0x05, 0, 0, 0, 0, 0x0f, 0xb6, 0x38, 0xb8, 60, 0, 0, 0, 0x0f, 0x05,
        ];
    } else {
        reference(0, RelocKind::Arm64AdrpPage21, 0);
        reference(4, RelocKind::Arm64LdStPageOff12 { shift: 3 }, 0);
        // adrp x1,ptr; ldr x1,[x1,:lo12:ptr]; ldrb w0,[x1]; exit(x0)
        text.bytes = [
            0x90000001u32,
            0xf9400021,
            0x39400020,
            0xd2800ba8,
            0xd4000001,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    }
    obj.symbols.insert(
        0,
        SymbolDef {
            id: SymbolId(19),
            name: "_start".into(),
            section: text.id,
            offset: 0,
            size: text.bytes.len() as u64,
            linkage: SymbolLinkage::Global,
            kind: SymbolKind::Function,
        },
    );
    obj.sections.push(SectionData {
        id: data,
        kind: SectionKind::Data,
        name: ".data".into(),
        align: 8,
        bytes: vec![0; 8],
        bss_size: 0,
    });
    obj.symbols.push(SymbolDef {
        id: ptr,
        name: "ptr".into(),
        section: data,
        offset: 0,
        size: 8,
        linkage: SymbolLinkage::Local,
        kind: SymbolKind::Data,
    });
    obj.relocations.push(Relocation {
        section: data,
        offset: 0,
        kind: RelocKind::Abs64,
        target: RelocTarget::SectionOffset {
            section: ro,
            offset: 2,
        },
        addend: -1,
    });
    obj
}

#[test]
fn both_targets() {
    for (spec, machine) in [
        (TargetSpec::linux_x86_64_native(), 62),
        (TargetSpec::linux_arm64_native(), 183),
    ] {
        let mut obj = fixture(spec);
        let bytes = emit_elf(&obj).unwrap();
        assert_eq!(&bytes[..7], b"\x7fELF\x02\x01\x01");
        assert_eq!(&bytes[16..20], &[1, 0, machine, 0]);
        obj.sections.push(SectionData {
            id: SectionId(89),
            kind: SectionKind::Bss,
            name: ".bss".into(),
            align: 16,
            bytes: vec![],
            bss_size: 1 << 30,
        });
        assert!(emit_elf(&obj).unwrap().len() < 4096);
        obj.relocations[0].offset = u64::MAX;
        assert!(emit_elf(&obj).is_err());
    }
}

#[test]
fn rejects_invalid_inputs() {
    let mut obj = fixture(TargetSpec::linux_x86_64_native());
    obj.target.os = TargetOs::Darwin;
    assert!(emit_elf(&obj).is_err());
    obj.target.os = TargetOs::Linux;
    obj.relocations[0].kind = RelocKind::Arm64AddPageOff12;
    assert!(emit_elf(&obj).is_err());
    obj.relocations.clear();
    obj.sections[0].align = 3;
    assert!(emit_elf(&obj).is_err());
}

#[test]
#[ignore = "requires Linux ld, ld.lld and qemu for the non-host ISA"]
fn link_and_run() {
    let dir = std::env::temp_dir().join(format!("aot-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for (spec, arch) in [
        (TargetSpec::linux_x86_64_native(), "x86_64"),
        (TargetSpec::linux_arm64_native(), "aarch64"),
    ] {
        let obj = dir.join("test.o");
        let exe = dir.join("test");
        fs::write(&obj, emit_elf(&fixture(spec)).unwrap()).unwrap();
        for ld in ["ld.lld", "ld"] {
            let native = arch == std::env::consts::ARCH;
            if !native && ld == "ld" {
                continue;
            }
            assert!(Command::new(ld)
                .arg(&obj)
                .arg("-o")
                .arg(&exe)
                .status()
                .unwrap()
                .success());
            let mut cmd = if native {
                Command::new(&exe)
            } else {
                let mut q = Command::new(format!("qemu-{arch}"));
                q.arg(&exe);
                q
            };
            let code = cmd.status().unwrap().code();
            eprintln!("{arch} {ld}: {code:?}");
            assert_eq!(code, Some(42));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
