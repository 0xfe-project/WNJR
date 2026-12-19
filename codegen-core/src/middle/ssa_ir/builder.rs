//! Frontend-neutral SSA construction pool.

use core::hash::{Hash, Hasher};
use crate::collections;
use crate::error::WasmError;
use crate::sir::primitive_op::PrimitiveOpKind;
use super::ir::SsaOp;
use super::ir::SsaCallOp;

/// Scratch accumulator for the program-level pools during rewrite.
///
/// The rewriter only constructs `SsaProgram` at the very end, but the
/// per-op lowering needs to intern primitive ops and push call ops as it
/// goes. This builder holds those pools and is flushed into the final
/// `SsaProgram`. The `const_pool` is not maintained here because no rewrite
/// pass emits `SsaOperand::Const` — that happens later in `optimize`.
#[derive(Debug, Default)]
pub(crate) struct SsaBuilder {
    pub(crate) primitive_pool: collections::Vec<PrimitiveOpKind>,
    /// Open-addressed lookup side table. The pool itself remains in insertion
    /// order because `SsaOp` encodes its indices directly.
    primitive_index: collections::Vec<u32>,
    pub(crate) call_ops: collections::Vec<SsaCallOp>,
}

const EMPTY_PRIMITIVE_INDEX: u32 = u32::MAX;

struct PrimitiveHasher(u64);

impl PrimitiveHasher {
    #[inline]
    fn new() -> Self {
        Self(0x517c_c1b7_2722_0a95)
    }

    #[inline]
    fn mix(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x9e37_79b1_85eb_ca87);
    }
}

impl Hasher for PrimitiveHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.mix(byte as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.mix(value as u64);
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.mix(value as u64);
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.mix(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.mix(value as u64);
    }
}

#[inline]
fn primitive_hash(kind: &PrimitiveOpKind) -> u64 {
    let mut hasher = PrimitiveHasher::new();
    kind.hash(&mut hasher);
    hasher.finish()
}

impl SsaBuilder {
    pub(crate) fn intern_primitive(&mut self, kind: &PrimitiveOpKind) -> Result<u32, WasmError> {
        let hash = primitive_hash(kind);
        if let Some(pool_idx) = self.find_primitive(kind, hash) {
            return Ok(pool_idx);
        }
        if self.primitive_pool.len() >= SsaOp::MAX_PRIMITIVE_POOL {
            return Err(WasmError::internal(
                "SSA-IR primitive op pool overflow: function has more distinct primitive ops than a u16 opcode can address",
            ));
        }

        self.reserve_primitive_index(self.primitive_pool.len() + 1);
        let pool_idx = self.primitive_pool.len() as u32;
        self.primitive_pool.push(kind.clone());
        insert_primitive_index(&mut self.primitive_index, pool_idx, hash);
        Ok(pool_idx)
    }

    #[inline]
    fn find_primitive(&self, kind: &PrimitiveOpKind, hash: u64) -> Option<u32> {
        if self.primitive_index.is_empty() {
            return None;
        }
        let mask = self.primitive_index.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            let pool_idx = self.primitive_index[slot];
            if pool_idx == EMPTY_PRIMITIVE_INDEX {
                return None;
            }
            if self.primitive_pool[pool_idx as usize] == *kind {
                return Some(pool_idx);
            }
            slot = (slot + 1) & mask;
        }
    }

    fn reserve_primitive_index(&mut self, next_pool_len: usize) {
        if next_pool_len * 2 <= self.primitive_index.len() {
            return;
        }
        let new_len = self.primitive_index.len().max(4) * 2;
        let mut new_index = collections::vec![EMPTY_PRIMITIVE_INDEX; new_len];
        for (pool_idx, kind) in self.primitive_pool.iter().enumerate() {
            insert_primitive_index(&mut new_index, pool_idx as u32, primitive_hash(kind));
        }
        self.primitive_index = new_index;
    }

    pub(crate) fn push_call_op(&mut self, call: SsaCallOp) -> Result<u32, WasmError> {
        if self.call_ops.len() > u16::MAX as usize {
            return Err(WasmError::internal(
                "SSA-IR call_ops overflow: function has more calls than fit in SsaInst.meta (u16)",
            ));
        }
        let idx = self.call_ops.len() as u32;
        self.call_ops.push(call);
        Ok(idx)
    }
}

#[inline]
fn insert_primitive_index(index: &mut [u32], pool_idx: u32, hash: u64) {
    let mask = index.len() - 1;
    let mut slot = hash as usize & mask;
    while index[slot] != EMPTY_PRIMITIVE_INDEX {
        slot = (slot + 1) & mask;
    }
    index[slot] = pool_idx;
}

