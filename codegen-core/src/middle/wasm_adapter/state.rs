//! Wasm-only stack, frame, and cache state attached to shared SSA.

use super::frame::{CellInfo, EntryCacheRequirement};
use crate::collections;
use crate::middle::cell::CellId;
use crate::middle::frame::FrameSlot;

/// Wasm lowering metadata kept outside frontend-neutral code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WasmStackState {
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

impl std::ops::Deref for WasmSsaProgram {
    type Target = crate::middle::ssa_ir::ir::SsaProgram;
    fn deref(&self) -> &Self::Target {
        &self.program
    }
}

impl std::ops::DerefMut for WasmSsaProgram {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.program
    }
}
