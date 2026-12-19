//! Wasm stack/frame compatibility types.
//!
//! These types are owned by the Wasm adapter during M2 migration.

/// Identity of a cell. Distinct from `FrameSlot` (frame geometry): plan rows,
/// resident sets, and cache ops are keyed by `CellId`; frame addressing goes
/// through the cell's home slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
#[doc(hidden)]
pub struct CellId(pub u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[doc(hidden)]
pub struct CellInfo {
    pub is_param: bool,
    pub reads_before_write: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub enum EntryCacheRequirement {
    Ensure,
    Reserve,
}

pub use crate::middle::ssa_ir::{SlotIndex as FrameSlot, SlotRange as FrameSpan};
