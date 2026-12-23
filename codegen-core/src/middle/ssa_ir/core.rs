//! Frontend-neutral SSA semantic vocabulary.
//!
//! Wasm stack/cache state and native frame placement stay outside this module.
//! Lowerers map their source types to these values before constructing SSA.
use crate::collections;
use crate::value_type::RefType;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    I1,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    V128,
    Ptr {
        address_space: AddressSpace,
        bits: u16,
    },
    Ref(RefType),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AddressSpace {
    Generic,
    Native,
    WasmMemory(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AtomicOrder {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// Explicit memory/call behavior consumed by legality checks in later passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Effect {
    pub reads_memory: bool,
    pub writes_memory: bool,
    pub may_trap: bool,
    pub atomic: Option<AtomicOrder>,
    pub may_call: bool,
}

impl Effect {
    pub(crate) const PURE: Self = Self {
        reads_memory: false,
        writes_memory: false,
        may_trap: false,
        atomic: None,
        may_call: false,
    };
    pub(crate) const TRAPPING_READ: Self = Self {
        reads_memory: true,
        writes_memory: false,
        may_trap: true,
        atomic: None,
        may_call: false,
    };
    pub(crate) const CALL: Self = Self {
        reads_memory: true,
        writes_memory: true,
        may_trap: true,
        atomic: None,
        may_call: true,
    };

    pub(crate) const fn atomic(order: AtomicOrder) -> Self {
        Self {
            reads_memory: true,
            writes_memory: true,
            may_trap: true,
            atomic: Some(order),
            may_call: false,
        }
    }

    /// Two operations may be reordered only when neither observes the other.
    pub(crate) const fn can_reorder(self, other: Self) -> bool {
        !self.may_trap
            && !other.may_trap
            && self.atomic.is_none()
            && other.atomic.is_none()
            && !self.writes_memory
            && !other.writes_memory
            && !self.may_call
            && !other.may_call
    }
    pub(crate) fn for_primitive(op: &crate::sir::primitive_op::PrimitiveOpKind) -> Self {
        use crate::sir::primitive_op::PrimitiveOpKind as P;
        match op {
            P::NativeLoadI8S { .. }
            | P::NativeLoadI8U { .. }
            | P::NativeLoadI16S { .. }
            | P::NativeLoadI16U { .. }
            | P::NativeLoadI32 { .. }
            | P::NativeLoadI64 { .. }
            | P::NativeLoadF32 { .. }
            | P::NativeLoadF64 { .. }
            | P::NativeLoadPtr { .. }
            | P::NativeLoadV128 { .. }
            | P::NativeLoadLaneV128 { .. }
            | P::I32Load { .. }
            | P::I32Load8S { .. }
            | P::I32Load8U { .. }
            | P::I32Load16S { .. }
            | P::I32Load16U { .. }
            | P::I64Load { .. }
            | P::I64Load8S { .. }
            | P::I64Load8U { .. }
            | P::I64Load16S { .. }
            | P::I64Load16U { .. }
            | P::I64Load32S { .. }
            | P::I64Load32U { .. }
            | P::F32Load { .. }
            | P::F64Load { .. }
            | P::V128Load { .. }
            | P::SimdMemLoadV128 { .. }
            | P::SimdMemLoadLaneV128 { .. } => Self::TRAPPING_READ,
            P::NativeStoreI8 { .. }
            | P::NativeStoreI16 { .. }
            | P::NativeStoreI32 { .. }
            | P::NativeStoreI64 { .. }
            | P::NativeStoreF32 { .. }
            | P::NativeStoreF64 { .. }
            | P::NativeStorePtr { .. }
            | P::NativeStoreV128 { .. }
            | P::NativeStoreLaneV128 { .. }
            | P::I32Store { .. }
            | P::I32Store8 { .. }
            | P::I32Store16 { .. }
            | P::I64Store { .. }
            | P::I64Store8 { .. }
            | P::I64Store16 { .. }
            | P::I64Store32 { .. }
            | P::F32Store { .. }
            | P::F64Store { .. }
            | P::V128Store { .. }
            | P::SimdMemStoreLaneV128 { .. } => Self {
                reads_memory: false,
                writes_memory: true,
                may_trap: true,
                atomic: None,
                may_call: false,
            },
            P::AtomicFence | P::Atomic { .. } => Self::atomic(AtomicOrder::SeqCst),
            P::OrderedFence { order } => Self::atomic(*order),
            P::NativeMemcpy { .. }
            | P::MemoryFill { .. }
            | P::MemoryCopy { .. }
            | P::MemoryInit { .. }
            | P::MemoryGrow { .. } => Self {
                reads_memory: true,
                writes_memory: true,
                may_trap: true,
                atomic: None,
                may_call: false,
            },
            P::I32DivS
            | P::I32DivU
            | P::I32RemS
            | P::I32RemU
            | P::I64DivS
            | P::I64DivU
            | P::I64RemS
            | P::I64RemU
            | P::I32TruncF32S
            | P::I32TruncF32U
            | P::I32TruncF64S
            | P::I32TruncF64U
            | P::I64TruncF32S
            | P::I64TruncF32U
            | P::I64TruncF64S
            | P::I64TruncF64U => Self {
                reads_memory: false,
                writes_memory: false,
                may_trap: true,
                atomic: None,
                may_call: false,
            },
            _ => Self::PURE,
        }
    }

    pub(crate) const fn can_eliminate(self, alias: AliasClass) -> bool {
        !self.may_trap
            && !self.writes_memory
            && !self.may_call
            && self.atomic.is_none()
            && (!self.reads_memory || matches!(alias, AliasClass::NoAlias))
    }
}

impl Type {
    pub(crate) fn is_ref(self) -> bool {
        matches!(self, Self::Ref(_))
    }
    pub(crate) fn is_compatible_with(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct WasmAccess {
    pub offset: u64,
    pub width: u64,
    pub limit: u64,
}

impl WasmAccess {
    pub(crate) fn in_bounds(self) -> bool {
        self.offset
            .checked_add(self.width)
            .is_some_and(|end| end <= self.limit)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signature {
    pub params: collections::Vec<Type>,
    pub results: collections::Vec<Type>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AliasClass {
    Unknown,
    AddressSpace(AddressSpace),
    NoAlias,
}

impl AliasClass {
    pub(crate) fn may_alias(self, other: Self) -> bool {
        match (self, other) {
            (Self::NoAlias, _) | (_, Self::NoAlias) => false,
            (Self::AddressSpace(a), Self::AddressSpace(b)) => a == b,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_and_bounded_wasm_pointers_share_one_type() {
        assert_eq!(Type::I32, Type::I32);
        assert_ne!(
            Type::Ptr {
                address_space: AddressSpace::Native,
                bits: 64
            },
            Type::Ptr {
                address_space: AddressSpace::WasmMemory(0),
                bits: 32
            }
        );
        assert_eq!(
            Type::Ptr {
                address_space: AddressSpace::WasmMemory(0),
                bits: 32
            },
            Type::Ptr {
                address_space: AddressSpace::WasmMemory(0),
                bits: 32
            }
        );
    }

    #[test]
    fn trap_alias_atomic_and_call_effects_block_reordering() {
        assert!(!Effect::TRAPPING_READ.can_reorder(Effect::PURE));
        assert!(!Effect::TRAPPING_READ.can_reorder(Effect::TRAPPING_READ));
        for order in [
            AtomicOrder::Relaxed,
            AtomicOrder::Acquire,
            AtomicOrder::Release,
            AtomicOrder::AcqRel,
            AtomicOrder::SeqCst,
        ] {
            assert!(!Effect::atomic(order).can_reorder(Effect::PURE));
            assert!(!Effect::PURE.can_reorder(Effect::atomic(order)));
        }
        assert!(!Effect::CALL.can_reorder(Effect::PURE));
        assert!(Effect::PURE.can_reorder(Effect::PURE));
        assert!(!AliasClass::AddressSpace(AddressSpace::Native)
            .may_alias(AliasClass::AddressSpace(AddressSpace::WasmMemory(0))));
        assert!(AliasClass::Unknown.may_alias(AliasClass::AddressSpace(AddressSpace::Native)));
        assert!(WasmAccess {
            offset: 4,
            width: 4,
            limit: 8
        }
        .in_bounds());
        assert!(!WasmAccess {
            offset: u64::MAX,
            width: 2,
            limit: u64::MAX
        }
        .in_bounds());
    }
}
