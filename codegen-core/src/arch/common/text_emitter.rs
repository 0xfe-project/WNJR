//! Pure owned byte buffer code emitter (no executable memory / CodeBuffer).

use crate::collections;

#[derive(Clone, Default)]
pub struct TextEmitter {
    text: collections::Vec<u8>,
}

impl core::fmt::Debug for TextEmitter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TextEmitter")
            .field("len", &self.text.len())
            .finish()
    }
}

impl TextEmitter {
    #[inline]
    pub fn new() -> Self {
        Self {
            text: collections::Vec::new(),
        }
    }

    #[inline]
    pub fn from_owned(text: collections::Vec<u8>) -> Self {
        Self { text }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.text
    }

    #[inline]
    pub fn next_addr_for_alignment(&self) -> usize {
        self.text.len()
    }

    // ── Emit ─────────────────────────────────────────────────────────────

    #[inline]
    pub fn emit_u8(&mut self, byte: u8) -> usize {
        let offset = self.text.len();
        self.text.push(byte);
        offset
    }

    #[inline]
    pub fn emit_u32(&mut self, inst: u32) -> usize {
        let offset = self.text.len();
        self.text.extend_from_slice(&inst.to_le_bytes());
        offset
    }

    #[inline]
    pub fn emit_u64(&mut self, value: u64) -> usize {
        let offset = self.text.len();
        self.text.extend_from_slice(&value.to_le_bytes());
        offset
    }

    #[inline]
    pub fn emit_bytes(&mut self, bytes: &[u8]) -> usize {
        let offset = self.text.len();
        self.text.extend_from_slice(bytes);
        offset
    }

    // ── Patch ────────────────────────────────────────────────────────────

    #[inline]
    pub fn patch_u32(&mut self, offset: usize, inst: u32) {
        self.text[offset..offset + 4].copy_from_slice(&inst.to_le_bytes());
    }

    #[inline]
    pub fn patch_i32(&mut self, offset: usize, value: i32) {
        self.text[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[inline]
    pub fn patch_u64(&mut self, offset: usize, value: u64) {
        self.text[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    // ── Read ─────────────────────────────────────────────────────────────

    #[inline]
    pub fn byte(&self, offset: usize) -> u8 {
        self.text[offset]
    }

    #[inline]
    pub fn read_u32(&self, offset: usize) -> u32 {
        let bytes = [
            self.text[offset],
            self.text[offset + 1],
            self.text[offset + 2],
            self.text[offset + 3],
        ];
        u32::from_le_bytes(bytes)
    }

    // ── Finish ───────────────────────────────────────────────────────────

    #[inline]
    pub fn finish(self) -> collections::Vec<u8> {
        self.text
    }

    #[inline]
    pub fn into_owned(self) -> Option<collections::Vec<u8>> {
        Some(self.text)
    }
}
