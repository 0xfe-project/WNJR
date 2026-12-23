//! Frontend-neutral SSA construction pool.

use super::ir::SsaCallOp;
use super::ir::SsaOp;
use crate::collections;
use crate::error::WasmError;
use crate::sir::primitive_op::PrimitiveOpKind;
use core::hash::{Hash, Hasher};

/// Scratch accumulator for the program-level pools during rewrite.
///
/// The rewriter only constructs `Program` at the very end, but the
/// per-op lowering needs to intern primitive ops and push call ops as it
/// goes. This builder holds those pools and is flushed into the final
/// `Program`. The `const_pool` is not maintained here because no rewrite
/// pass emits `SsaOperand::Const` — that happens later in `optimize`.
#[derive(Debug)]
pub struct SsaBuilder {
    program: super::ir::Program,
    current_block: Option<usize>,
    unterminated: collections::Vec<bool>,
    next_value: u32,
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

impl Default for SsaBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SsaBuilder {
    /// Create an empty frontend-neutral SSA program builder.
    pub fn new() -> Self {
        Self {
            program: super::ir::Program::default(),
            current_block: None,
            unterminated: collections::Vec::new(),
            next_value: 0,
            primitive_pool: collections::Vec::new(),
            primitive_index: collections::Vec::new(),
            call_ops: collections::Vec::new(),
        }
    }

    /// Append a raw constant value and return its operand.
    pub fn constant(&mut self, bits: u64) -> super::ir::SsaOperand {
        let idx = self.program.const_pool.len() as u32;
        self.program.const_pool.push(bits);
        super::ir::SsaOperand::const_idx(idx)
    }

    /// Set the function result types before constructing blocks.
    pub fn set_result_types(&mut self, types: collections::Vec<super::core::Type>) {
        self.program.result_types = types;
    }

    /// Allocate a fresh typed SSA value id.
    pub fn value(&mut self, ty: super::core::Type) -> super::ir::SsaValue {
        let value = super::ir::SsaValue(self.next_value);
        self.next_value = self
            .next_value
            .checked_add(1)
            .expect("SSA value id overflow");
        self.program.value_types.push(ty);
        value
    }

    /// Create a basic block with typed block parameters and make it current.
    pub fn create_block(
        &mut self,
        params: &[super::core::Type],
    ) -> (
        super::target::SsaTarget,
        collections::Vec<super::ir::SsaValue>,
    ) {
        let id = super::target::SsaTarget(self.program.blocks.len() as u32);
        let values = params
            .iter()
            .copied()
            .map(|ty| self.value(ty))
            .collect::<collections::Vec<_>>();
        self.program.blocks.push(super::ir::SsaBlock {
            id,
            params: values.clone(),
            ops: collections::Vec::new(),
            extra_args: collections::Vec::new(),
            terminator: super::ir::SsaTerminator::TrapUnreachable,
        });
        if self.current_block.is_none() {
            self.program.entry = id;
        }
        self.unterminated.push(true);
        self.current_block = Some(id.as_usize());
        (id, values)
    }

    /// Select a block for subsequent instruction insertion.
    pub fn switch_to(
        &mut self,
        block: super::target::SsaTarget,
    ) -> Result<(), crate::error::WasmError> {
        if block.as_usize() >= self.program.blocks.len() {
            return Err(crate::error::WasmError::invalid(
                "SSA builder block target out of range",
            ));
        }
        self.current_block = Some(block.as_usize());
        Ok(())
    }

    /// Append an instruction to the current block.
    pub fn append_inst(&mut self, inst: super::ir::SsaInst) -> Result<(), crate::error::WasmError> {
        let block = self
            .current_block
            .ok_or_else(|| crate::error::WasmError::invalid("SSA builder has no current block"))?;
        self.program.blocks[block].ops.push(inst);
        Ok(())
    }

    /// Append extra operands for a primitive with more than two inputs and return the start index.
    pub fn push_extra_args(
        &mut self,
        extra: &[super::ir::SsaOperand],
    ) -> Result<u16, crate::error::WasmError> {
        let block = self
            .current_block
            .ok_or_else(|| crate::error::WasmError::invalid("SSA builder has no current block"))?;
        let start = self.program.blocks[block].extra_args.len();
        let start_u16 = u16::try_from(start)
            .map_err(|_| crate::error::WasmError::internal("SSA block extra_args overflow"))?;
        self.program.blocks[block]
            .extra_args
            .extend_from_slice(extra);
        Ok(start_u16)
    }

    /// Add or reuse a primitive operation in the public SSA pool.
    pub fn add_primitive(&mut self, kind: PrimitiveOpKind) -> Result<u32, WasmError> {
        self.intern_primitive(&kind)
    }

    /// Add a call operation and return its instruction-pool index.
    pub fn add_call(&mut self, call: super::ir::SsaCallOp) -> Result<u32, crate::error::WasmError> {
        self.push_call_op(call)
    }

    /// Set the current block's terminator.
    pub fn set_terminator(
        &mut self,
        terminator: super::ir::SsaTerminator,
    ) -> Result<(), crate::error::WasmError> {
        let block = self
            .current_block
            .ok_or_else(|| crate::error::WasmError::invalid("SSA builder has no current block"))?;
        self.program.blocks[block].terminator = terminator;
        self.unterminated[block] = false;
        Ok(())
    }

    /// Build an edge by mapping successor parameters to predecessor values.
    pub fn edge(
        target: super::target::SsaTarget,
        values: &[super::ir::SsaValue],
        params: &[super::ir::SsaValue],
    ) -> super::ir::SsaEdge {
        super::ir::SsaEdge {
            target,
            bindings: values
                .iter()
                .zip(params)
                .map(|(&value, &param)| super::ir::SsaBinding { param, value })
                .collect(),
        }
    }

    /// Validate and finish the program.
    pub fn finish(mut self) -> Result<super::ir::Program, crate::error::WasmError> {
        if let Some(index) = self.unterminated.iter().position(|&missing| missing) {
            return Err(
                WasmError::invalid("SSA builder block is missing its terminator").at(
                    index,
                    "terminator",
                    None,
                ),
            );
        }
        for block in &self.program.blocks {
            if let super::ir::SsaTerminator::Return { results } = block.terminator {
                if results.map_or(0, |span| usize::from(span.count))
                    != self.program.result_types.len()
                {
                    return Err(WasmError::invalid("SSA block return result count mismatch"));
                }
            }
        }
        self.program.primitive_pool = self.primitive_pool;
        self.program.call_ops = self.call_ops;
        super::validate::validate_program(&self.program)?;
        Ok(self.program)
    }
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

    pub fn push_call_op(&mut self, call: SsaCallOp) -> Result<u32, WasmError> {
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
