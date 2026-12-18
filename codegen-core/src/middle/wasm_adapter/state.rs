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
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WasmSsaProgram {
    pub program: crate::middle::ssa_ir::ir::SsaProgram,
    pub stack: WasmStackState,
}

impl WasmStackState {
    pub(crate) fn from_program(program: &crate::middle::ssa_ir::ir::SsaProgram) -> Self {
        Self {
            cell_types: program.cell_types.clone(),
            cell_info: program.cell_info.clone(),
            block_entry_cached_cells: program.block_entry_cached_cells.clone(),
            block_entry_cache_requirements: program.block_entry_cache_requirements.clone(),
            preferred_preserved: program.preferred_preserved.clone(),
            cell_homes: program.cell_homes.clone(),
            value_sink_cell: program.value_sink_cell.clone(),
        }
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
