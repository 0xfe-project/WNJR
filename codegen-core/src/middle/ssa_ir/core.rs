//! Frontend-neutral SSA semantic vocabulary.
//!
//! Wasm stack/cache state and native frame placement stay outside this module.
//! Lowerers map their source types to these values before constructing SSA.
use crate::collections;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Type {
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
    Ref,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AddressSpace {
    Generic,
    Native,
    WasmMemory(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FloatSemantics {
    Strict,
    Relaxed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AtomicOrder {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// Explicit memory/call behavior consumed by legality checks in later passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Effect {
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
        assert!(!Effect::atomic(AtomicOrder::SeqCst).can_reorder(Effect::PURE));
        assert!(!Effect::CALL.can_reorder(Effect::PURE));
        assert!(Effect::PURE.can_reorder(Effect::PURE));
        assert!(!AliasClass::AddressSpace(AddressSpace::Native)
            .may_alias(AliasClass::AddressSpace(AddressSpace::WasmMemory(0))));
        assert!(AliasClass::Unknown.may_alias(AliasClass::AddressSpace(AddressSpace::Native)));
    }

    #[test]
    fn float_semantics_are_explicit() {
        assert_ne!(FloatSemantics::Strict, FloatSemantics::Relaxed);
    }
}
