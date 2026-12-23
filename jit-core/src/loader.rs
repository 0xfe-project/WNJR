//! Unified `jit-core` loader for `codegen_core::CompiledArtifact`.
//!
//! Owns memory allocation, symbol resolution, section layout, relocation
//! application, W^X / RO permission publication, and deterministic cleanup on
//! drop (including unmapping executable/rodata/data regions and unregistering
//! trap ranges).

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use core::ptr;
use core::sync::atomic::{AtomicUsize, Ordering};

use codegen_core::{
    ArtifactMetadata, CompiledArtifact, CompiledObject, ExternSymbol, ExternSymbolId, RelocKind,
    RelocTarget, SectionId, SectionKind, SymbolDef,
};

use crate::{code_buf::CodeBuffer, os, reloc::ObjectLinker, JitError};

static LIVE_LOADED_ARTIFACTS: AtomicUsize = AtomicUsize::new(0);

/// Number of currently live `LoadedArtifact` instances (useful for lifecycle /
/// release verification).
pub fn live_loaded_artifact_count() -> usize {
    LIVE_LOADED_ARTIFACTS.load(Ordering::Acquire)
}

/// Symbol resolver used when loading a `CompiledArtifact` into executable memory.
pub trait SymbolResolver {
    fn resolve(&self, symbol: &ExternSymbol) -> Option<usize>;
}

#[cfg(unix)]
impl SymbolResolver for crate::dlsym::HostProcess {
    fn resolve(&self, symbol: &ExternSymbol) -> Option<usize> {
        crate::dlsym::HostProcess::resolve(self, &symbol.name)
    }
}

/// Closure-backed symbol resolver for custom host/runtime symbol tables.
pub struct FnResolver<F>(pub F);

impl<F> SymbolResolver for FnResolver<F>
where
    F: Fn(&ExternSymbol) -> Option<usize>,
{
    fn resolve(&self, symbol: &ExternSymbol) -> Option<usize> {
        (self.0)(symbol)
    }
}

/// Chained resolver: tries `primary` first, then `fallback`.
pub struct ChainedResolver<'a, A: SymbolResolver, B: SymbolResolver> {
    pub primary: &'a A,
    pub fallback: &'a B,
}

impl<'a, A: SymbolResolver, B: SymbolResolver> SymbolResolver for ChainedResolver<'a, A, B> {
    fn resolve(&self, symbol: &ExternSymbol) -> Option<usize> {
        self.primary
            .resolve(symbol)
            .or_else(|| self.fallback.resolve(symbol))
    }
}

/// Owned non-executable mapped data region (RO for `.rodata`, RW for `.data`/`.bss`).
struct MappedRegion {
    base: *mut u8,
    capacity: usize,
    readonly: bool,
}

unsafe impl Send for MappedRegion {}
unsafe impl Sync for MappedRegion {}

impl MappedRegion {
    fn alloc_page_aligned(size: usize) -> Result<Self, JitError> {
        let cap = size.max(1).next_multiple_of(4096);
        let base = os::alloc_data(cap).map_err(JitError::new)?;
        Ok(Self {
            base,
            capacity: cap,
            readonly: false,
        })
    }

    fn as_ptr(&self) -> *const u8 {
        self.base.cast::<u8>()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.base
    }

    fn make_readonly(&mut self) -> Result<(), JitError> {
        unsafe { os::protect_readonly(self.base, self.capacity) }.map_err(JitError::new)?;
        self.readonly = true;
        Ok(())
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        os::free_data(self.base, self.capacity);
        self.base = ptr::null_mut();
        self.capacity = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadedSectionInfo {
    pub id: SectionId,
    pub kind: SectionKind,
    pub address: usize,
    pub size: usize,
}

/// A published, executable `CompiledArtifact` owned by `jit-core`.
///
/// Dropping `LoadedArtifact` unmaps its executable text buffer, read-only
/// constant region, and writable data/bss region, and unregisters any trap
/// ranges attached to its `CodeBuffer`.
pub struct LoadedArtifact {
    text: CodeBuffer,
    rodata: Option<MappedRegion>,
    rwdata: Option<MappedRegion>,
    sections: BTreeMap<u32, LoadedSectionInfo>,
    symbols_by_name: BTreeMap<String, usize>,
    symbols_by_id: BTreeMap<u32, usize>,
    metadata: ArtifactMetadata,
    published: bool,
}

unsafe impl Send for LoadedArtifact {}
unsafe impl Sync for LoadedArtifact {}

impl Drop for LoadedArtifact {
    fn drop(&mut self) {
        LIVE_LOADED_ARTIFACTS.fetch_sub(1, Ordering::Release);
    }
}

impl LoadedArtifact {
    /// Load, relocate, apply memory permissions (RX for text, RO for rodata,
    /// RW for data/bss), and publish a `CompiledArtifact`.
    pub fn load(
        artifact: &CompiledArtifact,
        resolver: &dyn SymbolResolver,
    ) -> Result<Self, String> {
        Self::load_object(&artifact.object, artifact.metadata.clone(), resolver)
    }

    /// Load a raw `CompiledObject` together with `ArtifactMetadata`.
    pub fn load_object(
        obj: &CompiledObject,
        metadata: ArtifactMetadata,
        resolver: &dyn SymbolResolver,
    ) -> Result<Self, String> {
        // 1. Resolve all external symbols up front so missing symbols fail cleanly
        //    before publishing any executable code.
        let mut extern_addrs: BTreeMap<u32, usize> = BTreeMap::new();
        for ext in &obj.extern_symbols {
            let addr = resolver
                .resolve(ext)
                .ok_or_else(|| format!("unresolved host symbol: {}", ext.name))?;
            if extern_addrs.insert(ext.id.0, addr).is_some() {
                return Err(format!("duplicate extern symbol id: {}", ext.id.0));
            }
        }

        // 2. Partition sections into Text, Rodata, and Data/Bss and compute layouts.
        let mut text_sections = Vec::new();
        let mut ro_sections = Vec::new();
        let mut rw_sections = Vec::new();
        for s in &obj.sections {
            if !s.align.is_power_of_two() {
                return Err(format!("invalid section alignment {} for {}", s.align, s.name));
            }
            match s.kind {
                SectionKind::Text => text_sections.push(s),
                SectionKind::Rodata => ro_sections.push(s),
                SectionKind::Data => rw_sections.push(s),
                SectionKind::Bss => {
                    if !s.bytes.is_empty() {
                        return Err(format!("initialized BSS section: {}", s.name));
                    }
                    rw_sections.push(s);
                }
            }
        }
        if text_sections.is_empty() {
            return Err("compiled artifact has no Text section".into());
        }

        // Compute Text layout (+ space for GOT slots and far-call veneers).
        let mut text_layout: Vec<(SectionId, usize, &[u8])> = Vec::new();
        let mut text_cursor = 0usize;
        for s in &text_sections {
            let align = (s.align as usize).max(16);
            text_cursor = text_cursor.next_multiple_of(align);
            text_layout.push((s.id, text_cursor, s.bytes.as_slice()));
            text_cursor = text_cursor
                .checked_add(s.bytes.len())
                .ok_or("text section size overflow")?;
        }
        // Reserve room for GOT slots / veneers (up to 24 bytes per relocation).
        let text_cap = obj
            .relocations
            .len()
            .checked_mul(24)
            .and_then(|n| n.checked_add(text_cursor.max(1)))
            .ok_or("text buffer capacity overflow")?
            .next_multiple_of(4096);

        let mut text = CodeBuffer::with_capacity(text_cap).map_err(|e| format!("{e}"))?;
        text.begin_write();
        for &(_, start, bytes) in &text_layout {
            let pad = start - text.len();
            if pad > 0 {
                let zeros = alloc::vec![0u8; pad];
                text.emit_bytes(&zeros);
            }
            text.emit_bytes(bytes);
        }
        if text.exhausted() {
            return Err("text CodeBuffer exhausted during section copy".into());
        }

        // Compute Rodata layout.
        let mut ro_layout: Vec<(SectionId, usize, &[u8])> = Vec::new();
        let mut ro_cursor = 0usize;
        for s in &ro_sections {
            let align = (s.align as usize).max(1);
            ro_cursor = ro_cursor.next_multiple_of(align);
            ro_layout.push((s.id, ro_cursor, s.bytes.as_slice()));
            ro_cursor = ro_cursor
                .checked_add(s.bytes.len())
                .ok_or("rodata size overflow")?;
        }
        let mut rodata = if ro_cursor > 0 {
            let mut region = MappedRegion::alloc_page_aligned(ro_cursor)
                .map_err(|e| format!("{e:?}"))?;
            for &(_, start, bytes) in &ro_layout {
                unsafe {
                    ptr::copy_nonoverlapping(bytes.as_ptr(), region.as_mut_ptr().add(start), bytes.len());
                }
            }
            Some(region)
        } else {
            None
        };

        // Compute RW (Data + Bss) layout.
        let mut rw_layout: Vec<(SectionId, SectionKind, usize, usize, &[u8])> = Vec::new();
        let mut rw_cursor = 0usize;
        for s in &rw_sections {
            let align = (s.align as usize).max(1);
            rw_cursor = rw_cursor.next_multiple_of(align);
            let len = if s.kind == SectionKind::Bss {
                usize::try_from(s.bss_size).map_err(|_| "bss size overflow")?
            } else {
                s.bytes.len()
            };
            rw_layout.push((s.id, s.kind, rw_cursor, len, s.bytes.as_slice()));
            rw_cursor = rw_cursor.checked_add(len).ok_or("data/bss size overflow")?;
        }
        let mut rwdata = if rw_cursor > 0 {
            let mut region = MappedRegion::alloc_page_aligned(rw_cursor)
                .map_err(|e| format!("{e:?}"))?;
            for &(_, kind, start, len, bytes) in &rw_layout {
                if kind == SectionKind::Data && !bytes.is_empty() {
                    unsafe {
                        ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            region.as_mut_ptr().add(start),
                            bytes.len(),
                        );
                    }
                } else if len > 0 {
                    unsafe {
                        ptr::write_bytes(region.as_mut_ptr().add(start), 0, len);
                    }
                }
            }
            Some(region)
        } else {
            None
        };

        // 3. Build section address map and symbol address tables.
        let mut sections: BTreeMap<u32, LoadedSectionInfo> = BTreeMap::new();
        let text_base = text.as_ptr() as usize;
        for &(id, start, bytes) in &text_layout {
            if sections
                .insert(
                    id.0,
                    LoadedSectionInfo {
                        id,
                        kind: SectionKind::Text,
                        address: text_base + start,
                        size: bytes.len(),
                    },
                )
                .is_some()
            {
                return Err(format!("duplicate section id: {}", id.0));
            }
        }
        if let Some(ref ro) = rodata {
            let ro_base = ro.as_ptr() as usize;
            for &(id, start, bytes) in &ro_layout {
                if sections
                    .insert(
                        id.0,
                        LoadedSectionInfo {
                            id,
                            kind: SectionKind::Rodata,
                            address: ro_base + start,
                            size: bytes.len(),
                        },
                    )
                    .is_some()
                {
                    return Err(format!("duplicate section id: {}", id.0));
                }
            }
        }
        if let Some(ref rw) = rwdata {
            let rw_base = rw.as_ptr() as usize;
            for &(id, kind, start, len, _) in &rw_layout {
                if sections
                    .insert(
                        id.0,
                        LoadedSectionInfo {
                            id,
                            kind,
                            address: rw_base + start,
                            size: len,
                        },
                    )
                    .is_some()
                {
                    return Err(format!("duplicate section id: {}", id.0));
                }
            }
        }

        let mut symbols_by_id: BTreeMap<u32, usize> = BTreeMap::new();
        let mut symbols_by_name: BTreeMap<String, usize> = BTreeMap::new();
        for sym in &obj.symbols {
            let sec = sections
                .get(&sym.section.0)
                .ok_or_else(|| format!("symbol {} references unknown section {}", sym.name, sym.section.0))?;
            let off = usize::try_from(sym.offset).map_err(|_| "symbol offset overflow")?;
            let addr = sec
                .address
                .checked_add(off)
                .ok_or("symbol address overflow")?;
            if symbols_by_id.insert(sym.id.0, addr).is_some() {
                return Err(format!("duplicate symbol id: {}", sym.id.0));
            }
            if !sym.name.is_empty() {
                symbols_by_name.insert(sym.name.clone(), addr);
            }
        }

        // 4. Apply relocations across Text, Rodata, and Data sections.
        let mut linker = ObjectLinker::new(&mut text);
        for reloc in &obj.relocations {
            let target_addr = match reloc.target {
                RelocTarget::ExternSymbol(ExternSymbolId(id)) => *extern_addrs
                    .get(&id)
                    .ok_or_else(|| format!("unknown extern symbol id {id} in relocation"))?,
                RelocTarget::LocalSymbol(id) => *symbols_by_id
                    .get(&id.0)
                    .ok_or_else(|| format!("unknown local symbol id {} in relocation", id.0))?,
                RelocTarget::SectionOffset { section, offset } => {
                    let sec = sections
                        .get(&section.0)
                        .ok_or_else(|| format!("unknown section {} in relocation target", section.0))?;
                    let off = usize::try_from(offset).map_err(|_| "relocation target offset overflow")?;
                    sec.address
                        .checked_add(off)
                        .ok_or("relocation target address overflow")?
                }
            };

            let sec = sections
                .get(&reloc.section.0)
                .ok_or_else(|| format!("unknown section {} in relocation site", reloc.section.0))?;

            match sec.kind {
                SectionKind::Text => {
                    let section_start = sec.address - text_base;
                    linker
                        .apply(section_start, reloc, target_addr)
                        .map_err(|e| format!("relocation failed: {e:?}"))?;
                }
                SectionKind::Rodata => {
                    if reloc.kind != RelocKind::Abs64 {
                        return Err(format!("unsupported rodata relocation kind: {:?}", reloc.kind));
                    }
                    let ro = rodata.as_mut().ok_or("missing rodata mapping")?;
                    let ro_base = ro.as_ptr() as usize;
                    let off = usize::try_from(reloc.offset).map_err(|_| "rodata reloc offset overflow")?;
                    if off.checked_add(8).is_none_or(|end| end > sec.size) {
                        return Err("rodata relocation out of bounds".into());
                    }
                    let val = u64::try_from(target_addr as i128 + reloc.addend as i128)
                        .map_err(|_| "rodata relocation value overflow")?;
                    let dst = (sec.address - ro_base) + off;
                    unsafe {
                        (ro.as_mut_ptr().add(dst) as *mut u64).write_unaligned(val);
                    }
                }
                SectionKind::Data => {
                    if reloc.kind != RelocKind::Abs64 {
                        return Err(format!("unsupported data relocation kind: {:?}", reloc.kind));
                    }
                    let rw = rwdata.as_mut().ok_or("missing data mapping")?;
                    let rw_base = rw.as_ptr() as usize;
                    let off = usize::try_from(reloc.offset).map_err(|_| "data reloc offset overflow")?;
                    if off.checked_add(8).is_none_or(|end| end > sec.size) {
                        return Err("data relocation out of bounds".into());
                    }
                    let val = u64::try_from(target_addr as i128 + reloc.addend as i128)
                        .map_err(|_| "data relocation value overflow")?;
                    let dst = (sec.address - rw_base) + off;
                    unsafe {
                        (rw.as_mut_ptr().add(dst) as *mut u64).write_unaligned(val);
                    }
                }
                SectionKind::Bss => {
                    return Err("relocation inside BSS section is invalid".into());
                }
            }
        }

        // 5. Finalize permissions & publish:
        //    - Text -> RX (+ icache flush)
        //    - Rodata -> RO
        //    - Data/Bss -> stays RW
        if let Some(ref mut ro) = rodata {
            ro.make_readonly().map_err(|e| format!("{e:?}"))?;
        }
        let written_len = text.len();
        text.finish_write(0, written_len);

        LIVE_LOADED_ARTIFACTS.fetch_add(1, Ordering::Release);
        Ok(Self {
            text,
            rodata,
            rwdata,
            sections,
            symbols_by_name,
            symbols_by_id,
            metadata,
            published: true,
        })
    }

    pub fn is_published(&self) -> bool {
        self.published
    }

    pub fn metadata(&self) -> &ArtifactMetadata {
        &self.metadata
    }

    pub fn text_range(&self) -> (usize, usize) {
        let base = self.text.as_ptr() as usize;
        (base, base + self.text.capacity())
    }

    pub fn rodata_range(&self) -> Option<(usize, usize)> {
        self.rodata.as_ref().map(|r| {
            let base = r.as_ptr() as usize;
            (base, base + r.capacity)
        })
    }

    pub fn rwdata_range(&self) -> Option<(usize, usize)> {
        self.rwdata.as_ref().map(|r| {
            let base = r.as_ptr() as usize;
            (base, base + r.capacity)
        })
    }

    pub fn section(&self, id: SectionId) -> Option<LoadedSectionInfo> {
        self.sections.get(&id.0).copied()
    }

    pub fn symbol_addr(&self, name: &str) -> Option<usize> {
        self.symbols_by_name.get(name).copied()
    }

    pub fn symbol_addr_by_id(&self, id: codegen_core::SymbolId) -> Option<usize> {
        self.symbols_by_id.get(&id.0).copied()
    }

    pub unsafe fn fn_ptr<F: Copy>(&self, name: &str) -> Option<F> {
        let addr = self.symbol_addr(name)?;
        let ptr = addr as *const u8;
        Some(unsafe { core::mem::transmute_copy(&ptr) })
    }

    pub unsafe fn fn_ptr_by_def<F: Copy>(&self, def: &SymbolDef) -> Option<F> {
        let addr = self.symbol_addr_by_id(def.id)?;
        let ptr = addr as *const u8;
        Some(unsafe { core::mem::transmute_copy(&ptr) })
    }
}
