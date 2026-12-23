//! Architecture backends (x86_64, arm64, riscv64) with runtime TargetSpec dispatch.
//!
//! All supported ISA backends are compiled unconditionally so any host can
//! cross-compile to any target and emit raw section bytes + abstract relocations.

use tracked_alloc::format;
use tracked_alloc::string::String;

use crate::backend::BackendConfig;
use crate::collections;
use crate::error::CodegenError;
use crate::machine::machine_ir::{
    MachineConstId, MachineFuncId, MachineFunction, MachineFunctionAbi, MachineModule,
    MachineModuleAbi,
};
use crate::object::{
    CompiledObject, ExternSymbol, ExternSymbolId, ExternSymbolKind, RelocKind, RelocTarget,
    Relocation, RuntimeHelperKind, SectionData, SectionId, SectionKind, SymbolDef, SymbolId,
    SymbolKind, SymbolLinkage,
};
use crate::runtime_abi::CodegenModuleView;
use crate::target::{TargetArch, TargetSpec};

pub mod arm64;
pub mod common;
pub mod riscv;
pub mod riscv64;
pub mod x86_64;

use common::backend::ArchBackend;
use common::types::{DirectCallPatchSite, FunctionArtifact, HostSymbol};

/// Return the backend register/budget config for a runtime TargetSpec.
#[inline]
pub const fn backend_config_for(target: TargetSpec) -> BackendConfig {
    target.backend_config()
}

/// Emit architecture-appropriate NOP/padding bytes into a raw section buffer.
pub fn emit_nop_padding_for(arch: TargetArch, buf: &mut collections::Vec<u8>, bytes: usize) {
    match arch {
        TargetArch::X86_64 => x86_64::backend::X86_64Backend::emit_nop_padding(buf, bytes),
        TargetArch::AArch64 => arm64::backend::Arm64Backend::emit_nop_padding(buf, bytes),
        TargetArch::Riscv64 => riscv64::backend::Riscv64Backend::emit_nop_padding(buf, bytes),
    }
}

/// Compile a single MachineFunction for the target specified by `compiled.target()`,
/// returning raw text bytes and unresolved function-local patches.
pub fn compile_function(
    compiled: &dyn CodegenModuleView,
    function: &MachineFunction,
) -> Result<FunctionArtifact, CodegenError> {
    match compiled.target().arch {
        TargetArch::X86_64 => {
            common::pipeline::compile_function::<x86_64::backend::X86_64Backend>(compiled, function)
        }
        TargetArch::AArch64 => {
            common::pipeline::compile_function::<arm64::backend::Arm64Backend>(compiled, function)
        }
        TargetArch::Riscv64 => {
            common::pipeline::compile_function::<riscv64::backend::Riscv64Backend>(
                compiled, function,
            )
        }
    }
}

#[derive(Debug)]
struct PureModuleView<'a> {
    target: TargetSpec,
    abi: &'a MachineModuleAbi,
}

impl<'a> CodegenModuleView for PureModuleView<'a> {
    fn target(&self) -> TargetSpec {
        self.target
    }

    fn runtime_for(&self, id: MachineFuncId) -> Option<&MachineFunctionAbi> {
        self.abi.functions.get(id.0 as usize)
    }

    fn const_ptr(&self, _id: MachineConstId) -> Option<*const u8> {
        None
    }
}

fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

/// Compile a full MachineModule for any runtime `TargetSpec` into a pure
/// `CompiledObject` containing `.text` / `.rodata` section bytes, symbols,
/// external helper symbols, and abstract relocations.
pub fn compile_module_to_object(
    target: TargetSpec,
    module: &MachineModule,
    abi: &MachineModuleAbi,
) -> Result<CompiledObject, CodegenError> {
    let view = PureModuleView { target, abi };

    let text_sec_id = SectionId(0);
    let rodata_sec_id = SectionId(1);

    let mut text_bytes: collections::Vec<u8> = collections::Vec::new();
    let mut rodata_bytes: collections::Vec<u8> = collections::Vec::new();
    let mut rodata_align: u32 = 16;

    let mut symbols: collections::Vec<SymbolDef> = collections::Vec::new();
    let mut extern_symbols: collections::Vec<ExternSymbol> = collections::Vec::new();
    let mut relocations: collections::Vec<Relocation> = collections::Vec::new();

    // 1. Lay out .rodata from module.consts
    let mut const_sym_ids: collections::Vec<SymbolId> = collections::Vec::with_capacity(module.consts.len());
    for c in &module.consts {
        let align = (c.align.max(1) as usize).next_power_of_two();
        if (align as u32) > rodata_align {
            rodata_align = align as u32;
        }
        let padded = align_up(rodata_bytes.len(), align);
        rodata_bytes.resize(padded, 0);
        let sym_id = SymbolId(symbols.len() as u32);
        symbols.push(SymbolDef {
            id: sym_id,
            name: format!("__const_{}", c.id.0),
            section: rodata_sec_id,
            offset: padded as u64,
            size: c.bytes.len() as u64,
            linkage: SymbolLinkage::Local,
            kind: SymbolKind::ConstPool,
        });
        rodata_bytes.extend_from_slice(&c.bytes);
        const_sym_ids.push(sym_id);
    }

    // 2. Compile every function and record per-function artifacts + text offsets
    let mut artifacts: collections::Vec<(MachineFuncId, FunctionArtifact)> =
        collections::Vec::with_capacity(module.functions.len());
    for func in &module.functions {
        let artifact = compile_function(&view, func)?;
        artifacts.push((func.id, artifact));
    }

    // Pre-assign function symbol IDs and compute aligned base offsets in .text
    let mut func_sym_map: collections::Vec<Option<SymbolId>> = collections::Vec::new();
    let mut func_offsets: collections::Vec<usize> = collections::Vec::with_capacity(artifacts.len());
    let mut cursor = 0usize;
    for (func_id, artifact) in &artifacts {
        let aligned = align_up(cursor, 16);
        let func_len = artifact.text.len();
        let sym_id = SymbolId(symbols.len() as u32);
        symbols.push(SymbolDef {
            id: sym_id,
            name: format!("func_{}", func_id.0),
            section: text_sec_id,
            offset: aligned as u64,
            size: func_len as u64,
            linkage: SymbolLinkage::Global,
            kind: SymbolKind::Function,
        });
        let idx = func_id.0 as usize;
        if func_sym_map.len() <= idx {
            func_sym_map.resize(idx + 1, None);
        }
        func_sym_map[idx] = Some(sym_id);
        func_offsets.push(aligned);
        cursor = aligned + func_len;
    }

    let mut intern_helper = |helper: RuntimeHelperKind| -> ExternSymbolId {
        if let Some(existing) = extern_symbols
            .iter()
            .find(|s| s.kind == ExternSymbolKind::RuntimeHelper(helper))
        {
            return existing.id;
        }
        let id = ExternSymbolId(extern_symbols.len() as u32);
        extern_symbols.push(ExternSymbol {
            id,
            name: String::from(helper.symbol_name()),
            kind: ExternSymbolKind::RuntimeHelper(helper),
        });
        id
    };

    // 3. Assemble .text and translate all backend patches into abstract Relocations
    for ((_, artifact), base_offset) in artifacts.into_iter().zip(func_offsets.into_iter()) {
        let pad = base_offset - text_bytes.len();
        if pad > 0 {
            emit_nop_padding_for(target.arch, &mut text_bytes, pad);
        }
        let fn_bytes = artifact.text.finish();
        text_bytes.extend_from_slice(&fn_bytes);

        for patch in artifact.local_ptr_patches {
            relocations.push(Relocation {
                section: text_sec_id,
                offset: (base_offset + patch.literal_offset) as u64,
                kind: RelocKind::Abs64,
                target: RelocTarget::SectionOffset {
                    section: text_sec_id,
                    offset: (base_offset + patch.target_offset) as u64,
                },
                addend: 0,
            });
        }

        for patch in artifact.direct_call_patches {
            let callee_sym = func_sym_map
                .get(patch.callee.0 as usize)
                .copied()
                .flatten()
                .ok_or_else(|| CodegenError::unlinkable("direct call references unknown function"))?;
            match patch.site {
                DirectCallPatchSite::X64Rel32 { rel32_offset } => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + rel32_offset) as u64,
                        kind: RelocKind::X64CallRel32,
                        target: RelocTarget::LocalSymbol(callee_sym),
                        addend: -4,
                    });
                }
                DirectCallPatchSite::Arm64Bl { inst_offset, .. }
                | DirectCallPatchSite::Arm64B { inst_offset, .. } => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + inst_offset) as u64,
                        kind: RelocKind::Arm64Call26,
                        target: RelocTarget::LocalSymbol(callee_sym),
                        addend: 0,
                    });
                }
                DirectCallPatchSite::AddressLiteral { offset } => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + offset) as u64,
                        kind: RelocKind::Abs64,
                        target: RelocTarget::LocalSymbol(callee_sym),
                        addend: 0,
                    });
                }
            }
        }

        for patch in artifact.const_pool_patches {
            let const_sym = const_sym_ids
                .get(patch.const_id.0 as usize)
                .copied()
                .ok_or_else(|| CodegenError::unlinkable("const pool patch references unknown const"))?;
            match target.arch {
                TargetArch::X86_64 | TargetArch::Riscv64 => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + patch.literal_offset) as u64,
                        kind: RelocKind::Abs64,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                }
                TargetArch::AArch64 => {
                    let off = (base_offset + patch.literal_offset) as u64;
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off,
                        kind: RelocKind::Arm64AdrpPage21,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off + 4,
                        kind: RelocKind::Arm64AddPageOff12,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                }
            }
        }

        for patch in artifact.host_symbol_patches {
            let ext_id = intern_helper(patch.symbol.into_runtime_helper());
            match target.arch {
                TargetArch::X86_64 | TargetArch::Riscv64 => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + patch.literal_offset) as u64,
                        kind: RelocKind::Abs64,
                        target: RelocTarget::ExternSymbol(ext_id),
                        addend: 0,
                    });
                }
                TargetArch::AArch64 => {
                    let off = (base_offset + patch.literal_offset) as u64;
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off,
                        kind: RelocKind::Arm64GotAdrpPage21,
                        target: RelocTarget::ExternSymbol(ext_id),
                        addend: 0,
                    });
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off + 4,
                        kind: RelocKind::Arm64GotLdPageOff12,
                        target: RelocTarget::ExternSymbol(ext_id),
                        addend: 0,
                    });
                }
            }
        }
    }

    let mut sections = collections::vec![SectionData {
        id: text_sec_id,
        kind: SectionKind::Text,
        name: String::from(".text"),
        align: 16,
        bytes: text_bytes,
        bss_size: 0,
    }];
    if !rodata_bytes.is_empty() {
        sections.push(SectionData {
            id: rodata_sec_id,
            kind: SectionKind::Rodata,
            name: String::from(".rodata"),
            align: rodata_align,
            bytes: rodata_bytes,
            bss_size: 0,
        });
    }

    Ok(CompiledObject {
        target,
        sections,
        symbols,
        extern_symbols,
        relocations,
        trap_sites: collections::Vec::new(),
    })
}

/// Compile a Native64 `LoweredNativeMachineModule` (lowered through the shared
/// SSA -> MachineIR pipeline) through the shared architecture backend into a
/// relocatable `CompiledObject`.
pub fn compile_native_machine_module_to_object(
    lowered: &crate::machine::LoweredNativeMachineModule,
) -> Result<CompiledObject, CodegenError> {
    use common::types::{NativeFunctionEmitContext, NativeRelocTarget};

    let target = lowered.target;
    let view = PureModuleView {
        target,
        abi: &lowered.abi,
    };

    let text_sec_id = SectionId(0);
    let rodata_sec_id = SectionId(1);

    let mut text_bytes: collections::Vec<u8> = collections::Vec::new();
    let mut rodata_bytes: collections::Vec<u8> = collections::Vec::new();
    let mut rodata_align: u32 = 16;

    let mut symbols: collections::Vec<SymbolDef> = collections::Vec::new();
    let mut extern_symbols: collections::Vec<ExternSymbol> = collections::Vec::new();
    let mut relocations: collections::Vec<Relocation> = collections::Vec::new();

    // 1. Compile every MachineFunction through the shared arch backend in native C-ABI mode.
    let mut artifacts: collections::Vec<(usize, FunctionArtifact)> =
        collections::Vec::with_capacity(lowered.module.functions.len());
    for (idx, func) in lowered.module.functions.iter().enumerate() {
        let meta = lowered
            .functions
            .get(idx)
            .ok_or_else(|| CodegenError::invalid("missing native function metadata"))?;
        let entry_params = func
            .program
            .blocks
            .get(func.program.entry.as_usize())
            .map(|b| b.params.as_slice())
            .unwrap_or(&[]);
        let native_ctx = NativeFunctionEmitContext {
            meta,
            abi_structs: &lowered.abi_structs,
            call_c_sigs: &lowered.call_c_sigs,
            entry_params,
        };
        let artifact = match target.arch {
            TargetArch::X86_64 => common::pipeline::compile_native_function::<
                x86_64::backend::X86_64Backend,
            >(&view, func, native_ctx)?,
            TargetArch::AArch64 => common::pipeline::compile_native_function::<
                arm64::backend::Arm64Backend,
            >(&view, func, native_ctx)?,
            TargetArch::Riscv64 => {
                return Err(CodegenError::invalid(
                    "native C-ABI emission is not implemented for riscv64 yet",
                ));
            }
        };
        artifacts.push((idx, artifact));
    }

    // 2. Keep the first N SymbolIds identical to function indices (matching linker expectations).
    let mut func_offsets: collections::Vec<usize> = collections::Vec::with_capacity(artifacts.len());
    let mut cursor = 0usize;
    for (idx, artifact) in &artifacts {
        let aligned = align_up(cursor, 16);
        let func_len = artifact.text.len();
        let meta = &lowered.functions[*idx];
        symbols.push(SymbolDef {
            id: SymbolId(*idx as u32),
            name: meta.name.clone(),
            section: text_sec_id,
            offset: aligned as u64,
            size: func_len as u64,
            linkage: if meta.exported {
                SymbolLinkage::Global
            } else {
                SymbolLinkage::Local
            },
            kind: SymbolKind::Function,
        });
        func_offsets.push(aligned);
        cursor = aligned + func_len;
    }

    // Export aliases come after primary function symbols.
    for (func_idx, alias_name) in &lowered.export_aliases {
        let mut sym = symbols
            .get(*func_idx as usize)
            .ok_or_else(|| CodegenError::invalid("invalid export alias function index"))?
            .clone();
        sym.id = SymbolId(symbols.len() as u32);
        sym.name = alias_name.clone();
        sym.linkage = SymbolLinkage::Global;
        symbols.push(sym);
    }

    // Lay out any constant pool entries from MachineModule.
    let mut const_sym_ids: collections::Vec<SymbolId> =
        collections::Vec::with_capacity(lowered.module.consts.len());
    for c in &lowered.module.consts {
        let align = (c.align.max(1) as usize).next_power_of_two();
        if (align as u32) > rodata_align {
            rodata_align = align as u32;
        }
        let padded = align_up(rodata_bytes.len(), align);
        rodata_bytes.resize(padded, 0);
        let sym_id = SymbolId(symbols.len() as u32);
        symbols.push(SymbolDef {
            id: sym_id,
            name: format!("__const_{}", c.id.0),
            section: rodata_sec_id,
            offset: padded as u64,
            size: c.bytes.len() as u64,
            linkage: SymbolLinkage::Local,
            kind: SymbolKind::ConstPool,
        });
        rodata_bytes.extend_from_slice(&c.bytes);
        const_sym_ids.push(sym_id);
    }

    let mut intern_extern = |name: &str, kind: ExternSymbolKind| -> ExternSymbolId {
        if let Some(existing) = extern_symbols
            .iter()
            .find(|s| s.name.as_str() == name && s.kind == kind)
        {
            return existing.id;
        }
        let id = ExternSymbolId(extern_symbols.len() as u32);
        extern_symbols.push(ExternSymbol {
            id,
            name: String::from(name),
            kind,
        });
        id
    };

    // 3. Assemble .text and emit abstract relocations.
    for ((_, artifact), base_offset) in artifacts.into_iter().zip(func_offsets.into_iter()) {
        let pad = base_offset - text_bytes.len();
        if pad > 0 {
            emit_nop_padding_for(target.arch, &mut text_bytes, pad);
        }
        let fn_bytes = artifact.text.finish();
        text_bytes.extend_from_slice(&fn_bytes);

        for patch in artifact.local_ptr_patches {
            relocations.push(Relocation {
                section: text_sec_id,
                offset: (base_offset + patch.literal_offset) as u64,
                kind: RelocKind::Abs64,
                target: RelocTarget::SectionOffset {
                    section: text_sec_id,
                    offset: (base_offset + patch.target_offset) as u64,
                },
                addend: 0,
            });
        }

        for patch in artifact.const_pool_patches {
            let const_sym = const_sym_ids
                .get(patch.const_id.0 as usize)
                .copied()
                .ok_or_else(|| CodegenError::unlinkable("const pool patch references unknown const"))?;
            match target.arch {
                TargetArch::X86_64 | TargetArch::Riscv64 => {
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: (base_offset + patch.literal_offset) as u64,
                        kind: RelocKind::Abs64,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                }
                TargetArch::AArch64 => {
                    let off = (base_offset + patch.literal_offset) as u64;
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off,
                        kind: RelocKind::Arm64AdrpPage21,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                    relocations.push(Relocation {
                        section: text_sec_id,
                        offset: off + 4,
                        kind: RelocKind::Arm64AddPageOff12,
                        target: RelocTarget::LocalSymbol(const_sym),
                        addend: 0,
                    });
                }
            }
        }

        for patch in artifact.native_relocs {
            let reloc_target = match patch.target {
                NativeRelocTarget::LocalFunc(fid) => RelocTarget::LocalSymbol(SymbolId(fid.0)),
                NativeRelocTarget::ExternFunc(ext_idx) => {
                    let name = lowered
                        .extern_funcs
                        .get(ext_idx as usize)
                        .ok_or_else(|| CodegenError::unlinkable("unknown extern func index"))?;
                    RelocTarget::ExternSymbol(intern_extern(name, ExternSymbolKind::Function))
                }
                NativeRelocTarget::ExternGlobal(glob_idx) => {
                    let name = lowered
                        .extern_globals
                        .get(glob_idx as usize)
                        .ok_or_else(|| CodegenError::unlinkable("unknown extern global index"))?;
                    RelocTarget::ExternSymbol(intern_extern(name, ExternSymbolKind::Data))
                }
            };
            relocations.push(Relocation {
                section: text_sec_id,
                offset: (base_offset + patch.offset) as u64,
                kind: patch.kind,
                target: reloc_target,
                addend: patch.addend,
            });
        }
    }

    let mut sections = collections::vec![SectionData {
        id: text_sec_id,
        kind: SectionKind::Text,
        name: String::from(".text"),
        align: 16,
        bytes: text_bytes,
        bss_size: 0,
    }];
    if !rodata_bytes.is_empty() {
        sections.push(SectionData {
            id: rodata_sec_id,
            kind: SectionKind::Rodata,
            name: String::from(".rodata"),
            align: rodata_align,
            bytes: rodata_bytes,
            bss_size: 0,
        });
    }

    Ok(CompiledObject {
        target,
        sections,
        symbols,
        extern_symbols,
        relocations,
        trap_sites: collections::Vec::new(),
    })
}
