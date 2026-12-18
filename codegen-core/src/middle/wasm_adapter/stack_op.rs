//! Wasm stack and cache operation encoding.

use super::frame::{CellId, FrameSlot};
use crate::middle::ssa_ir::ir::{SsaInst, SsaOp, SsaOperand, SsaValue};

/// The nine opcodes reserved for Wasm stack/cache operations.
pub(crate) const FILL: SsaOp = SsaOp::adapter(0);
pub(crate) const SPILL: SsaOp = SsaOp::adapter(1);
pub(crate) const CELL_GET_SLOT: SsaOp = SsaOp::adapter(2);
pub(crate) const CELL_GET_CACHE: SsaOp = SsaOp::adapter(3);
pub(crate) const CELL_SET_SLOT: SsaOp = SsaOp::adapter(4);
pub(crate) const CELL_SET_CACHE: SsaOp = SsaOp::adapter(5);
pub(crate) const CELL_ENSURE_CACHE: SsaOp = SsaOp::adapter(6);
pub(crate) const CELL_RESERVE_CACHE: SsaOp = SsaOp::adapter(7);
pub(crate) const CELL_DROP_CACHE: SsaOp = SsaOp::adapter(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StackOp {
    Fill { slot: FrameSlot, dst: SsaValue },
    Spill { slot: FrameSlot, src: SsaValue },
    CellGetSlot { cell: CellId, dst: SsaValue },
    CellGetCache { cell: CellId, dst: SsaValue },
    CellSetSlot { cell: CellId, src: SsaValue },
    CellSetCache { cell: CellId, src: SsaValue },
    CellEnsureCache { cell: CellId },
    CellReserveCache { cell: CellId },
    CellDropCache { cell: CellId },
}

pub(crate) fn decode_stack(inst: SsaInst) -> Option<StackOp> {
    let cell = |n| CellId(n);
    match inst.op {
        FILL => Some(StackOp::Fill {
            slot: FrameSlot(inst.meta),
            dst: inst.result,
        }),
        SPILL => Some(StackOp::Spill {
            slot: FrameSlot(inst.meta),
            src: inst.args[0].as_value()?,
        }),
        CELL_GET_SLOT => Some(StackOp::CellGetSlot {
            cell: cell(inst.meta),
            dst: inst.result,
        }),
        CELL_GET_CACHE => Some(StackOp::CellGetCache {
            cell: cell(inst.meta),
            dst: inst.result,
        }),
        CELL_SET_SLOT => Some(StackOp::CellSetSlot {
            cell: cell(inst.meta),
            src: inst.args[0].as_value()?,
        }),
        CELL_SET_CACHE => Some(StackOp::CellSetCache {
            cell: cell(inst.meta),
            src: inst.args[0].as_value()?,
        }),
        CELL_ENSURE_CACHE => Some(StackOp::CellEnsureCache {
            cell: cell(inst.meta),
        }),
        CELL_RESERVE_CACHE => Some(StackOp::CellReserveCache {
            cell: cell(inst.meta),
        }),
        CELL_DROP_CACHE => Some(StackOp::CellDropCache {
            cell: cell(inst.meta),
        }),
        _ => None,
    }
}

pub(crate) fn encode(op: StackOp) -> SsaInst {
    let (code, meta, result, arg) = match op {
        StackOp::Fill { slot, dst } => (FILL, slot.0, dst, SsaOperand::NONE),
        StackOp::Spill { slot, src } => (SPILL, slot.0, SsaValue::NONE, SsaOperand::value(src)),
        StackOp::CellGetSlot { cell, dst } => (CELL_GET_SLOT, cell.0, dst, SsaOperand::NONE),
        StackOp::CellGetCache { cell, dst } => (CELL_GET_CACHE, cell.0, dst, SsaOperand::NONE),
        StackOp::CellSetSlot { cell, src } => (
            CELL_SET_SLOT,
            cell.0,
            SsaValue::NONE,
            SsaOperand::value(src),
        ),
        StackOp::CellSetCache { cell, src } => (
            CELL_SET_CACHE,
            cell.0,
            SsaValue::NONE,
            SsaOperand::value(src),
        ),
        StackOp::CellEnsureCache { cell } => {
            (CELL_ENSURE_CACHE, cell.0, SsaValue::NONE, SsaOperand::NONE)
        }
        StackOp::CellReserveCache { cell } => {
            (CELL_RESERVE_CACHE, cell.0, SsaValue::NONE, SsaOperand::NONE)
        }
        StackOp::CellDropCache { cell } => {
            (CELL_DROP_CACHE, cell.0, SsaValue::NONE, SsaOperand::NONE)
        }
    };
    SsaInst {
        op: SsaOp::adapter(code.raw()),
        meta,
        result,
        args: [arg, SsaOperand::NONE],
    }
}

pub(crate) fn fill(slot: FrameSlot, dst: SsaValue) -> SsaInst {
    encode(StackOp::Fill { slot, dst })
}
pub(crate) fn spill(slot: FrameSlot, src: SsaValue) -> SsaInst {
    encode(StackOp::Spill { slot, src })
}
pub(crate) fn cell_get_slot(cell: CellId, dst: SsaValue) -> SsaInst {
    encode(StackOp::CellGetSlot { cell, dst })
}
pub(crate) fn cell_get_cache(cell: CellId, dst: SsaValue) -> SsaInst {
    encode(StackOp::CellGetCache { cell, dst })
}
pub(crate) fn cell_set_slot(cell: CellId, src: SsaValue) -> SsaInst {
    encode(StackOp::CellSetSlot { cell, src })
}
pub(crate) fn cell_set_cache(cell: CellId, src: SsaValue) -> SsaInst {
    encode(StackOp::CellSetCache { cell, src })
}
pub(crate) fn cell_ensure_cache(cell: CellId) -> SsaInst {
    encode(StackOp::CellEnsureCache { cell })
}
pub(crate) fn cell_reserve_cache(cell: CellId) -> SsaInst {
    encode(StackOp::CellReserveCache { cell })
}
pub(crate) fn cell_drop_cache(cell: CellId) -> SsaInst {
    encode(StackOp::CellDropCache { cell })
}
