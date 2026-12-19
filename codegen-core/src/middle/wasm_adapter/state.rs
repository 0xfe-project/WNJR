//! Wasm-only stack, frame, and cache state attached to shared SSA.

use super::frame::{CellInfo, EntryCacheRequirement};
use crate::collections;
use crate::middle::cell::CellId;
use crate::middle::frame::FrameSlot;
use crate::middle::ssa_ir::core::Type;

/// Wasm lowering metadata kept outside frontend-neutral code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WasmStackState {
    pub cell_types: collections::Vec<Type>,
    pub cell_info: collections::Vec<CellInfo>,
    pub block_entry_cached_cells: collections::Vec<collections::Vec<CellId>>,
    pub block_entry_cache_requirements: collections::Vec<collections::Vec<EntryCacheRequirement>>,
    pub preferred_preserved: collections::Vec<bool>,
    pub cell_homes: collections::Vec<FrameSlot>,
    pub value_sink_cell: collections::Vec<Option<CellId>>,
}

/// Wasm adapter view pairing shared SSA with Wasm stack metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WasmSsaProgram {
    pub program: crate::middle::ssa_ir::ir::SsaProgram,
    pub stack: WasmStackState,
}

impl WasmStackState {
    #[inline]
    pub(crate) fn value_sink(&self, value: crate::middle::ssa_ir::SsaValue) -> Option<CellId> {
        self.value_sink_cell
            .get(value.0 as usize)
            .copied()
            .flatten()
    }

}

impl WasmSsaProgram {
    pub(crate) fn validate(&self) -> Result<(), crate::error::WasmError> {
        use crate::error::WasmError;
    if self.stack.cell_types.len() != self.stack.cell_info.len() {
        return Err(WasmError::internal(
            "SSA-IR local slot facts contain types but info entries",
        ));
    }

    if !self.stack.block_entry_cached_cells.is_empty()
        && self.blocks.len() != self.stack.block_entry_cached_cells.len()
    {
        return Err(WasmError::internal(
            "SSA-IR has blocks but block-entry cache rows",
        ));
    }

    if !self.stack.block_entry_cache_requirements.is_empty()
        && self.blocks.len() != self.stack.block_entry_cache_requirements.len()
    {
        return Err(WasmError::internal(
            "SSA-IR block-entry cache-requirement row vector desynced from blocks",
        ));
    }

    // The lane row is parallel 1:1 with the cached-slot row per block; the machine
    // reader indexes them together, so a length divergence is a hard error.
    if self.stack.block_entry_cached_cells.len() == self.stack.block_entry_cache_requirements.len() {
        for (slots, lanes) in self.stack.block_entry_cached_cells
            .iter()
            .zip(self.stack.block_entry_cache_requirements.iter())
        {
            if slots.len() != lanes.len() {
                return Err(WasmError::internal(
                    "SSA-IR block-entry cache-requirement row length diverged from its cached-slot row",
                ));
            }
        }
    }

        crate::middle::ssa_ir::validate_program(&self.program)
    }
}

impl core::ops::Deref for WasmSsaProgram {
    type Target = crate::middle::ssa_ir::ir::SsaProgram;
    fn deref(&self) -> &Self::Target {
        &self.program
    }
}

impl core::ops::DerefMut for WasmSsaProgram {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.program
    }
}
