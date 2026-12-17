//! Optimization policy and implementation inventory shared by code generators.
//! Most planned passes and alternate allocators are not yet wired into lowering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum OptimizationLevel {
    #[default]
    O0 = 0,
    O1 = 1,
    O2 = 2,
    O3 = 3,
}
impl OptimizationLevel {
    pub const fn from_u8(n: u8) -> Option<Self> {
        match n {
            0 => Some(Self::O0),
            1 => Some(Self::O1),
            2 => Some(Self::O2),
            3 => Some(Self::O3),
            _ => None,
        }
    }
    /// Select constant-condition branch folding during Wasm SSA preparation.
    pub const fn folds_constant_branches(self) -> bool {
        !matches!(self, Self::O0)
    }

    pub const fn requested_allocator(self) -> RegisterAllocator {
        match self {
            Self::O0 => RegisterAllocator::Legacy,
            Self::O1 => RegisterAllocator::Fastalloc,
            Self::O2 | Self::O3 => RegisterAllocator::Ion,
        }
    }
    pub const fn planned_passes(self) -> PassSet {
        match self {
            Self::O0 => PassSet::NONE,
            Self::O1 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                ..PassSet::NONE
            },
            Self::O2 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                micro_sroa: true,
                licm: true,
                inlining: true,
                jump_threading: true,
                ..PassSet::NONE
            },
            Self::O3 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                micro_sroa: true,
                licm: true,
                inlining: true,
                jump_threading: true,
                pgo: true,
                hot_block_layout: true,
                guarded_devirtualization: true,
                loop_unrolling: true,
                auto_simd: true,
            },
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterAllocator {
    Legacy,
    Fastalloc,
    Ion,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassSet {
    pub constant_folding: bool,
    pub copy_propagation: bool,
    pub local_cse: bool,
    pub micro_sroa: bool,
    pub licm: bool,
    pub inlining: bool,
    pub jump_threading: bool,
    pub pgo: bool,
    pub hot_block_layout: bool,
    pub guarded_devirtualization: bool,
    pub loop_unrolling: bool,
    pub auto_simd: bool,
}
impl PassSet {
    const NONE: Self = Self {
        constant_folding: false,
        copy_propagation: false,
        local_cse: false,
        micro_sroa: false,
        licm: false,
        inlining: false,
        jump_threading: false,
        pgo: false,
        hot_block_layout: false,
        guarded_devirtualization: false,
        loop_unrolling: false,
        auto_simd: false,
    };
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_mapping_is_explicit() {
        assert_eq!(
            OptimizationLevel::O0.requested_allocator(),
            RegisterAllocator::Legacy
        );
        assert_eq!(
            OptimizationLevel::O1.requested_allocator(),
            RegisterAllocator::Fastalloc
        );
        assert_eq!(
            OptimizationLevel::O2.requested_allocator(),
            RegisterAllocator::Ion
        );
        assert!(OptimizationLevel::O1.planned_passes().constant_folding);
        assert!(OptimizationLevel::O2.planned_passes().licm);
        assert!(OptimizationLevel::O3.planned_passes().pgo);
        assert_eq!(OptimizationLevel::from_u8(4), None);
    }
}
