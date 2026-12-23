//! Apply codegen relocations to owned text or a streaming executable mapping.
use crate::{code_buf::CodeBuffer, JitError};
use codegen_core::arch::common::types::{DirectCallPatchSite, LocalPtrPatch};

pub trait PatchText {
    fn write32(&mut self, offset: usize, value: u32);
    fn write64(&mut self, offset: usize, value: u64);
}
impl PatchText for CodeBuffer {
    fn write32(&mut self, offset: usize, value: u32) {
        self.patch_u32(offset, value);
    }
    fn write64(&mut self, offset: usize, value: u64) {
        self.patch_u64(offset, value);
    }
}
impl PatchText for codegen_core::arch::common::text_emitter::TextEmitter {
    fn write32(&mut self, offset: usize, value: u32) {
        self.patch_u32(offset, value);
    }
    fn write64(&mut self, offset: usize, value: u64) {
        self.patch_u64(offset, value);
    }
}

fn add(base: usize, offset: usize) -> Result<usize, JitError> {
    base.checked_add(offset)
        .ok_or(JitError::new("relocation address overflow"))
}

/// The function begins at byte `start` in text, and executes at `address`.
pub fn patch_local(
    text: &mut impl PatchText,
    start: usize,
    address: usize,
    patch: LocalPtrPatch,
) -> Result<(), JitError> {
    text.write64(
        add(start, patch.literal_offset)?,
        add(address, patch.target_offset)? as u64,
    );
    Ok(())
}

pub fn patch_direct_call(
    text: &mut impl PatchText,
    start: usize,
    address: usize,
    site: DirectCallPatchSite,
    callee: usize,
) -> Result<(), JitError> {
    use DirectCallPatchSite::*;
    match site {
        AddressLiteral { offset } => text.write64(add(start, offset)?, callee as u64),
        X64Rel32 { rel32_offset } => {
            let next = add(add(address, rel32_offset)?, 4)?;
            let delta = i32::try_from(callee as i128 - next as i128)
                .map_err(|_| JitError::new("x86_64 direct-call target is out of rel32 range"))?;
            text.write32(add(start, rel32_offset)?, delta as u32);
        }
        Arm64Bl {
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
        }
        | Arm64B {
            inst_offset,
            fallback_veneer_offset,
            fallback_literal_offset,
        } => {
            let inst = add(address, inst_offset)?;
            let words = arm64_branch_delta_words(inst, callee).or_else(|_| {
                arm64_branch_delta_words(inst, add(address, fallback_veneer_offset)?)
            })?;
            let opcode = if matches!(site, Arm64Bl { .. }) {
                0x9400_0000
            } else {
                0x1400_0000
            };
            text.write64(add(start, fallback_literal_offset)?, callee as u64);
            text.write32(
                add(start, inst_offset)?,
                opcode | (words as u32 & 0x03ff_ffff),
            );
        }
    }
    Ok(())
}

fn arm64_branch_delta_words(from_addr: usize, to_addr: usize) -> Result<i32, JitError> {
    let delta_bytes = to_addr as i128 - from_addr as i128;
    if delta_bytes & 0b11 != 0 {
        return Err(JitError::new("arm64 direct branch target is unaligned"));
    }
    let delta_words = delta_bytes / 4;
    const IMM26_WORD_MIN: i128 = -(1 << 25);
    const IMM26_WORD_MAX: i128 = (1 << 25) - 1;
    if !(IMM26_WORD_MIN..=IMM26_WORD_MAX).contains(&delta_words) {
        return Err(JitError::new("arm64 direct-call veneer is out of range"));
    }
    Ok(delta_words as i32)
}

/// Apply object relocations after all sections have been copied into a writable
/// mapping. GOT slots and out-of-range call veneers share its trailing space.
/// Use one linker for the entire mapping, including paired ADRP/LDR records.
pub struct ObjectLinker<'a> {
    text: &'a mut CodeBuffer,
    section_end: usize,
    got: tracked_alloc::collections::BTreeMap<usize, usize>,
}

impl<'a> ObjectLinker<'a> {
    pub fn new(text: &'a mut CodeBuffer) -> Self {
        Self {
            section_end: text.len(),
            text,
            got: Default::default(),
        }
    }

    fn append(&mut self, bytes: &[u8]) -> Result<usize, JitError> {
        let padding = self.text.len().wrapping_neg() & 7;
        let offset = add(self.text.len(), padding)?;
        if self.text.exhausted() || add(offset, bytes.len())? > self.text.capacity() {
            return Err(JitError::new("no room for JIT relocation data"));
        }
        self.text.emit_bytes(&[0; 7][..padding]);
        self.text.emit_bytes(bytes);
        add(self.text.as_ptr() as usize, offset)
    }

    fn slot(&mut self, target: usize) -> Result<usize, JitError> {
        if let Some(address) = self.got.get(&target) {
            return Ok(*address);
        }
        let address = self.append(&(target as u64).to_le_bytes())?;
        self.got.insert(target, address);
        Ok(address)
    }

    /// section_start is the mapping offset of the relocation's section;
    /// target is the resolved symbol address before applying the addend.
    pub fn apply(
        &mut self,
        section_start: usize,
        relocation: &codegen_core::Relocation,
        target: usize,
    ) -> Result<(), JitError> {
        use codegen_core::RelocKind::*;
        let invalid = JitError::new("invalid relocation offset or target");
        let at = add(
            section_start,
            usize::try_from(relocation.offset).map_err(|_| invalid.clone())?,
        )?;
        let width = if relocation.kind == Abs64 { 8 } else { 4 };
        if add(at, width)? > self.section_end {
            return Err(invalid);
        }
        let site = add(self.text.as_ptr() as usize, at)?;
        let dest = match relocation.kind {
            X64GotPcRel32 | Arm64GotAdrpPage21 | Arm64GotLdPageOff12 => self.slot(target)?,
            _ => target,
        };
        let value = dest as i128 + relocation.addend as i128;
        let delta = value - site as i128;
        let word = match relocation.kind {
            Abs64 => {
                self.text
                    .patch_u64(at, u64::try_from(value).map_err(|_| invalid)?);
                return Ok(());
            }
            X64CallRel32 | X64PcRel32 | X64GotPcRel32 => {
                let rel = match i32::try_from(delta) {
                    Ok(v) => v,
                    Err(_) if relocation.kind == X64CallRel32 => {
                        // jmp [rip+0], followed by the absolute destination.
                        let mut stub = [0u8; 14];
                        stub[..2].copy_from_slice(&[0xff, 0x25]);
                        stub[6..].copy_from_slice(
                            &u64::try_from(value + 4)
                                .map_err(|_| invalid.clone())?
                                .to_le_bytes(),
                        );
                        i32::try_from(self.append(&stub)? as i128 - site as i128 - 4)
                            .map_err(|_| invalid)?
                    }
                    _ => return Err(invalid),
                };
                rel as u32
            }
            kind => {
                if site & 3 != 0 {
                    return Err(invalid);
                }
                let address = usize::try_from(value).map_err(|_| invalid.clone())?;
                let inst = u32::from_le_bytes(core::array::from_fn(|i| self.text.byte(at + i)));
                match kind {
                    Arm64Call26 => {
                        if address & 3 != 0 {
                            return Err(invalid);
                        }
                        let words = arm64_branch_delta_words(site, address).or_else(|_| {
                            // ldr x16, #8; br x16; .quad destination
                            let mut stub = [0u8; 16];
                            stub[..4].copy_from_slice(&0x58000050u32.to_le_bytes());
                            stub[4..8].copy_from_slice(&0xd61f0200u32.to_le_bytes());
                            stub[8..].copy_from_slice(&(address as u64).to_le_bytes());
                            arm64_branch_delta_words(site, self.append(&stub)?)
                        })?;
                        (inst & !0x03ff_ffff) | (words as u32 & 0x03ff_ffff)
                    }
                    Arm64AdrpPage21 | Arm64GotAdrpPage21 => {
                        let pages = (value >> 12) - (site as i128 >> 12);
                        if !(-(1 << 20)..(1 << 20)).contains(&pages) {
                            return Err(invalid);
                        }
                        let imm = pages as u32;
                        (inst & !0x60ff_ffe0) | ((imm & 3) << 29) | (((imm >> 2) & 0x7ffff) << 5)
                    }
                    Arm64AddPageOff12 | Arm64GotLdPageOff12 | Arm64LdStPageOff12 { .. } => {
                        let shift = match kind {
                            Arm64LdStPageOff12 { shift } => shift,
                            Arm64GotLdPageOff12 => 3,
                            _ => 0,
                        };
                        if shift > 4 || address & ((1 << shift) - 1) != 0 {
                            return Err(invalid);
                        }
                        (inst & !(0xfff << 10)) | (((address as u32 & 0xfff) >> shift) << 10)
                    }
                    _ => unreachable!(),
                }
            }
        };
        self.text.patch_u32(at, word);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codegen_core::{
        RelocKind::{self, *},
        RelocTarget, Relocation, SectionId, SymbolId,
    };
    fn record(kind: RelocKind, offset: u64, addend: i64) -> Relocation {
        Relocation {
            kind,
            offset,
            addend,
            section: SectionId(0),
            target: RelocTarget::LocalSymbol(SymbolId(0)),
        }
    }
    fn word(text: &CodeBuffer, at: usize) -> u32 {
        u32::from_le_bytes(core::array::from_fn(|i| text.byte(at + i)))
    }
    #[test]
    fn x64_relative_fields_and_far_call_veneer() {
        let mut text = CodeBuffer::with_capacity(128).unwrap();
        text.begin_write();
        text.emit_bytes(&[0; 24]);
        let base = text.as_ptr() as usize;
        let mut linker = ObjectLinker::new(&mut text);
        linker.apply(0, &record(Abs64, 0, -1), 43).unwrap();
        linker
            .apply(0, &record(X64PcRel32, 9, -4), base + 1)
            .unwrap();
        linker
            .apply(0, &record(X64GotPcRel32, 13, -4), 123)
            .unwrap();
        linker
            .apply(0, &record(X64CallRel32, 17, -4), base + (1 << 33))
            .unwrap();
        assert!(linker
            .apply(0, &record(X64PcRel32, 0, 0), base + (1 << 33))
            .is_err());
        assert!(linker.apply(0, &record(Abs64, 20, 0), 1).is_err());
        assert_eq!(word(&text, 0), 42);
        assert_eq!(word(&text, 9) as i32, -12);
        assert_eq!(word(&text, 13), 24 - 17);
        assert_eq!(word(&text, 24), 123);
        assert_eq!(word(&text, 17), 32 - 21);
        assert_eq!(word(&text, 32), 0x25ff);
        assert_eq!(
            word(&text, 38) as u64 | ((word(&text, 42) as u64) << 32),
            base as u64 + (1 << 33)
        );
    }
    #[test]
    fn arm64_scaled_offsets_got_pair_and_far_call() {
        let mut text = CodeBuffer::with_capacity(128).unwrap();
        text.begin_write();
        text.emit_bytes(&[0; 24]);
        text.patch_u32(0, 0x94000000);
        let base = text.as_ptr() as usize;
        let mut linker = ObjectLinker::new(&mut text);
        linker
            .apply(0, &record(Arm64Call26, 0, 0), base + (1 << 28))
            .unwrap();
        linker
            .apply(0, &record(Arm64AdrpPage21, 4, 1), base + 4095)
            .unwrap();
        linker
            .apply(0, &record(Arm64AddPageOff12, 8, 0), base + 17)
            .unwrap();
        linker
            .apply(
                0,
                &record(Arm64LdStPageOff12 { shift: 2 }, 12, 0),
                base + 16,
            )
            .unwrap();
        assert!(linker
            .apply(
                0,
                &record(Arm64LdStPageOff12 { shift: 2 }, 12, 0),
                base + 17
            )
            .is_err());
        linker
            .apply(0, &record(Arm64GotAdrpPage21, 16, 0), 42)
            .unwrap();
        linker
            .apply(0, &record(Arm64GotLdPageOff12, 20, 0), 42)
            .unwrap();
        assert_eq!(word(&text, 0), 0x94000006);
        assert_eq!(word(&text, 4), 1 << 29);
        assert_eq!(word(&text, 8), 17 << 10);
        assert_eq!(word(&text, 12), 4 << 10);
        assert_eq!(word(&text, 16), 0);
        assert_eq!(word(&text, 20), 5 << 10);
        assert_eq!(word(&text, 40), 42);
        assert_eq!(text.len(), 48);
    }
}
