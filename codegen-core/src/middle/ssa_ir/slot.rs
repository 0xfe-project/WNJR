/// Index in a frontend-selected logical slot space.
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
pub struct SlotIndex(pub u16);

impl SlotIndex {
    #[inline]
    pub const fn advance(self, slots: u16) -> Self {
        Self(self.0 + slots)
    }
}

/// Contiguous range in a logical slot space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotRange {
    pub start: SlotIndex,
    pub count: u16,
}

impl SlotRange {
    #[inline]
    pub const fn new(start: SlotIndex, count: u16) -> Self {
        Self { start, count }
    }

    #[inline]
    pub const fn end(self) -> SlotIndex {
        self.start.advance(self.count)
    }
}
