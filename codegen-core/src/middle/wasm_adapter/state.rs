//! Wasm-only stack, frame, and cache state attached to shared SSA.

use super::frame::{CellInfo, EntryCacheRequirement};
use super::stack_op::{decode_stack, StackOp};
use crate::collections;
use crate::middle::cell::CellId;
use crate::middle::frame::FrameSlot;
use crate::middle::ssa_ir::core::Type;
use crate::{
    error::WasmError,
    middle::ssa_ir::{SsaInst, SsaProgram, SsaValue},
};
use tracked_alloc::collections::BTreeMap;

/// Wasm lowering metadata kept outside frontend-neutral code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WasmStackState {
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
pub struct WasmSsaProgram {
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
        if self.stack.block_entry_cached_cells.len()
            == self.stack.block_entry_cache_requirements.len()
        {
            for (slots, lanes) in self
                .stack
                .block_entry_cached_cells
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

        crate::middle::ssa_ir::validate::validate_with_adapter(&self.program, adapter_input)?;
        if !self.value_types.is_empty() {
            validate_cached_cell_slot_types(&self.program)?;
        }
        Ok(())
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

fn adapter_input(inst: SsaInst) -> Result<Option<SsaValue>, WasmError> {
    match decode_stack(inst) {
        Some(
            StackOp::Spill { src, .. }
            | StackOp::CellSetSlot { src, .. }
            | StackOp::CellSetCache { src, .. },
        ) => Ok(Some(src)),
        Some(
            StackOp::Fill { .. }
            | StackOp::CellGetSlot { .. }
            | StackOp::CellGetCache { .. }
            | StackOp::CellEnsureCache { .. }
            | StackOp::CellReserveCache { .. }
            | StackOp::CellDropCache { .. },
        ) => Ok(None),
        None => Err(WasmError::invalid(
            "SSA block instruction has invalid adapter operands",
        )),
    }
}
fn validate_cached_cell_slot_types(program: &SsaProgram) -> Result<(), WasmError> {
    let mut cached_slot_types = BTreeMap::<FrameSlot, Type>::new();
    for block in &program.blocks {
        for inst in &block.ops {
            match inst.op {
                crate::middle::wasm_adapter::stack_op::CELL_GET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let dst = inst.result;
                    if let Some(ty) = program.value_types.get(dst.0 as usize).copied() {
                        cached_slot_types.entry(slot).or_insert(ty);
                    }
                }
                crate::middle::wasm_adapter::stack_op::CELL_SET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let src = inst.args[0]
                        .as_value()
                        .expect("CellSetCache src must be a value");
                    if let Some(ty) = program.value_types.get(src.0 as usize).copied() {
                        cached_slot_types.entry(slot).or_insert(ty);
                    }
                }
                _ => {}
            }
        }
    }

    for (block_idx, block) in program.blocks.iter().enumerate() {
        for (op_idx, inst) in block.ops.iter().enumerate() {
            match inst.op {
                crate::middle::wasm_adapter::stack_op::CELL_GET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let dst = inst.result;
                    validate_cached_slot_value_type(
                        program,
                        &cached_slot_types,
                        slot,
                        dst,
                        block_idx,
                        op_idx,
                        "CellGetCache dst",
                    )?;
                }
                crate::middle::wasm_adapter::stack_op::CELL_SET_CACHE => {
                    let slot = FrameSlot(inst.meta);
                    let src = inst.args[0]
                        .as_value()
                        .expect("CellSetCache src must be a value");
                    validate_cached_slot_value_type(
                        program,
                        &cached_slot_types,
                        slot,
                        src,
                        block_idx,
                        op_idx,
                        "CellSetCache src",
                    )?;
                }
                _ => {}
            }
        }
    }

    Ok(())
}

fn validate_cached_slot_value_type(
    program: &SsaProgram,
    cached_slot_types: &BTreeMap<FrameSlot, Type>,
    slot: FrameSlot,
    value: SsaValue,
    _block_idx: usize,
    _op_idx: usize,
    role: &str,
) -> Result<(), WasmError> {
    let Some(cached_ty) = cached_slot_types.get(&slot).copied() else {
        return Ok(());
    };
    let Some(value_ty) = program.value_types.get(value.0 as usize).copied() else {
        return Err(WasmError::internal(
            "SSA-IR cached local value is out of range for value_types table",
        ));
    };
    if !cached_slot_value_type_matches(role, value_ty, cached_ty) {
        return Err(WasmError::internal(
            "cached local slot uses incompatible value type",
        ));
    }
    Ok(())
}

fn cached_slot_value_type_matches(role: &str, value_ty: Type, cached_ty: Type) -> bool {
    if matches!((value_ty, cached_ty), (Type::Ref(_), Type::Ref(_))) {
        return true;
    }
    match role {
        "CellSetCache src" => value_ty.is_compatible_with(&cached_ty),
        "CellGetCache dst" => cached_ty.is_compatible_with(&value_ty),
        _ => value_ty == cached_ty,
    }
}
