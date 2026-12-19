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

/// Explicit `fp[...]` frame-relative slot selected during preparation.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct FrameSlot(pub u16);

impl FrameSlot {
    #[inline]
    pub const fn advance(self, slots: u16) -> Self {
        Self(self.0 + slots)
    }
}

/// Explicit contiguous `fp[...]` frame-relative range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSpan {
    pub start: FrameSlot,
    pub count: u16,
}

impl FrameSpan {
    #[inline]
    pub const fn new(start: FrameSlot, count: u16) -> Self {
        Self { start, count }
    }

    #[inline]
    pub const fn end(self) -> FrameSlot {
        self.start.advance(self.count)
    }
}
