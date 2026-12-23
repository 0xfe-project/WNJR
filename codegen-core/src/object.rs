//! Compiled object output: raw sections, symbols, and abstract relocations (T0 §3.3-3.4).

use tracked_alloc::string::String;
use crate::collections;
use crate::target::TargetSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SectionId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SymbolId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ExternSymbolId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SectionKind {
    /// Executable code section: ELF .text / Mach-O __TEXT,__text
    Text,
    /// Read-only constant section: ELF .rodata / Mach-O __TEXT,__const
    Rodata,
    /// Writable initialized data section: ELF .data / Mach-O __DATA,__data
    Data,
    /// Zero-initialized data section: ELF .bss / Mach-O __DATA,__bss
    Bss,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SectionData {
    pub id: SectionId,
    pub kind: SectionKind,
    /// Logical section name (e.g. ".text", ".rodata", ".data", ".bss").
    pub name: String,
    /// Power-of-two byte alignment (>= 1; Text >= 16, V128 Rodata >= 16).
    pub align: u32,
    /// Raw section bytes (empty when kind == SectionKind::Bss).
    pub bytes: collections::Vec<u8>,
    /// Size in bytes when kind == SectionKind::Bss.
    pub bss_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SymbolLinkage {
    Local,
    Global,
    Weak,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SymbolKind {
    Function,
    Data,
    ConstPool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SymbolDef {
    pub id: SymbolId,
    /// Logical unprefixed symbol name (e.g. "main", "foo").
    pub name: String,
    pub section: SectionId,
    pub offset: u64,
    pub size: u64,
    pub linkage: SymbolLinkage,
    pub kind: SymbolKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RuntimeHelperKind {
    RaiseTrap,
    BoundsTrap,
    RuntimeCallEntry,
    PreservedEntry,
    MemoryFillEntry,
    MemoryCopyEntry,
    Memset,
    Memmove,
}

impl RuntimeHelperKind {
    pub const fn symbol_name(self) -> &'static str {
        match self {
            Self::RaiseTrap => "__codegen_raise_trap",
            Self::BoundsTrap => "__codegen_bounds_trap",
            Self::RuntimeCallEntry => "__codegen_runtime_call_entry",
            Self::PreservedEntry => "__codegen_preserved_entry",
            Self::MemoryFillEntry => "__codegen_memory_fill_entry",
            Self::MemoryCopyEntry => "__codegen_memory_copy_entry",
            Self::Memset => "memset",
            Self::Memmove => "memmove",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ExternSymbolKind {
    Function,
    Data,
    RuntimeHelper(RuntimeHelperKind),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExternSymbol {
    pub id: ExternSymbolId,
    /// Logical unprefixed external symbol name (e.g. "printf", "memset", "__aot_trap").
    pub name: String,
    pub kind: ExternSymbolKind,
}

/// Populated only in Wasm JIT guard-page mode; empty for AOT / Native64 / Apple targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrapSite {
    pub section: SectionId,
    pub faulting_offset: u64,
    pub handler_offset: u64,
    pub trap_code: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RelocTarget {
    LocalSymbol(SymbolId),
    ExternSymbol(ExternSymbolId),
    SectionOffset { section: SectionId, offset: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RelocKind {
    /// 64-bit absolute address write (.data / jump tables / function pointer tables).
    Abs64,
    /// x86_64 32-bit PC-relative direct call/jump (addend usually -4).
    X64CallRel32,
    /// x86_64 32-bit RIP-relative local data/const-pool addressing (addend usually -4).
    X64PcRel32,
    /// x86_64 32-bit RIP-relative GOT slot load for ExternGlobal / PIC extern symbols.
    X64GotPcRel32,
    /// ARM64 26-bit PC-relative branch call/jump (BL / B, range +-128 MiB).
    Arm64Call26,
    /// ARM64 ADRP: 21-bit PC-relative page address (local symbol/section).
    Arm64AdrpPage21,
    /// ARM64 ADD: 12-bit page offset (local symbol/section).
    Arm64AddPageOff12,
    /// ARM64 scaled LDR/STR: 12-bit page offset; shift in {0, 1, 2, 3, 4}.
    Arm64LdStPageOff12 { shift: u8 },
    /// ARM64 ADRP: 21-bit PC-relative GOT page address (extern symbol / ExternGlobal).
    Arm64GotAdrpPage21,
    /// ARM64 LDR Xd, [Xn, #off]: 12-bit scaled GOT page offset (8-byte extern symbol address).
    Arm64GotLdPageOff12,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Relocation {
    pub section: SectionId,
    /// Byte offset inside the target section to patch.
    pub offset: u64,
    pub kind: RelocKind,
    pub target: RelocTarget,
    /// Explicit signed addend.
    pub addend: i64,
}

/// Frontend origin recorded in `ArtifactMetadata`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ArtifactFrontend {
    NjvmNative,
    Wasm,
}

/// Per-function metadata attached to a `CompiledArtifact`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FunctionMetadata {
    pub func_index: u32,
    pub symbol: SymbolId,
    pub name: String,
    pub text_offset: u64,
    pub text_size: u64,
    pub frame_bytes: u32,
    pub exported: bool,
}

/// Compiler metadata attached to every `CompiledArtifact`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactMetadata {
    pub frontend: ArtifactFrontend,
    pub optimization_level: crate::optimization::OptimizationLevel,
    pub functions: collections::Vec<FunctionMetadata>,
}

/// Unified compiled artifact produced by `codegen-core` and consumed by
/// `jit-core` (memory, symbol resolution, relocations, permissions, lifecycle)
/// and `aot-core` (ELF object serialization and native linking).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompiledArtifact {
    pub object: CompiledObject,
    pub metadata: ArtifactMetadata,
}

impl CompiledArtifact {
    pub fn target(&self) -> TargetSpec {
        self.object.target
    }

    pub fn sections(&self) -> &[SectionData] {
        &self.object.sections
    }

    pub fn symbols(&self) -> &[SymbolDef] {
        &self.object.symbols
    }

    pub fn extern_symbols(&self) -> &[ExternSymbol] {
        &self.object.extern_symbols
    }

    pub fn relocations(&self) -> &[Relocation] {
        &self.object.relocations
    }

    pub fn trap_sites(&self) -> &[TrapSite] {
        &self.object.trap_sites
    }

    pub fn find_symbol(&self, name: &str) -> Option<&SymbolDef> {
        self.object.symbols.iter().find(|s| s.name.as_str() == name)
    }

    /// Attach a static initialized data section (e.g. WCC `__wcc_data`) and
    /// rewrite any external symbol relocations naming `bind_extern_name` to
    /// point at that section's offset 0.
    pub fn attach_data_section(
        &mut self,
        name: &str,
        align: u32,
        bytes: collections::Vec<u8>,
        bind_extern_name: Option<&str>,
    ) -> SectionId {
        let next_id = self
            .object
            .sections
            .iter()
            .map(|s| s.id.0)
            .max()
            .map_or(0, |m| m + 1);
        let section = SectionId(next_id);
        self.object.sections.push(SectionData {
            id: section,
            kind: SectionKind::Data,
            name: String::from(name),
            align: align.max(1).next_power_of_two(),
            bytes,
            bss_size: 0,
        });
        if let Some(ext_name) = bind_extern_name {
            if let Some(i) = self
                .object
                .extern_symbols
                .iter()
                .position(|s| s.name.as_str() == ext_name)
            {
                let id = self.object.extern_symbols.remove(i).id;
                for r in &mut self.object.relocations {
                    if r.target == RelocTarget::ExternSymbol(id) {
                        r.target = RelocTarget::SectionOffset { section, offset: 0 };
                    }
                }
            }
        }
        section
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CompiledObject {
    pub target: TargetSpec,
    pub sections: collections::Vec<SectionData>,
    pub symbols: collections::Vec<SymbolDef>,
    pub extern_symbols: collections::Vec<ExternSymbol>,
    pub relocations: collections::Vec<Relocation>,
    pub trap_sites: collections::Vec<TrapSite>,
}
