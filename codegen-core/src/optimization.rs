//! Optimization policy and pass schedule shared by all code generators and frontends.
//!
//! `PassSchedule::implemented_passes` reports the passes that are actually wired into
//! the shared SSA / MachineIR pipeline; `planned_passes` retains the broader roadmap
//! (for example O3 PGO, loop unrolling, and auto-SIMD) without misrepresenting unimplemented
//! roadmap items as active transforms.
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
    /// Returns the shared middle-end pass schedule for this level.
    /// Backends consume the same schedule; runtime PGO may only add profile data.
    pub const fn pass_schedule(self) -> PassSchedule {
        PassSchedule {
            level: self,
            passes: self.implemented_passes(),
            planned: self.planned_passes(),
        }
    }

    /// Passes actively wired into the shared SSA / MachineIR optimization pipeline.
    pub const fn implemented_passes(self) -> PassSet {
        match self {
            Self::O0 => PassSet::NONE,
            Self::O1 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                cfg_simplify: true,
                jump_threading: true,
                ..PassSet::NONE
            },
            Self::O2 | Self::O3 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                cfg_simplify: true,
                jump_threading: true,
                licm: true,
                inlining: true,
                ..PassSet::NONE
            },
        }
    }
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
                cfg_simplify: true,
                jump_threading: true,
                ..PassSet::NONE
            },
            Self::O2 => PassSet {
                constant_folding: true,
                copy_propagation: true,
                local_cse: true,
                cfg_simplify: true,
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
                cfg_simplify: true,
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
/// Profile counters supplied by a runtime. Zero means unknown, so O3 remains safe before PGO.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PgoProfile {
    pub function_entry_count: u64,
    pub hot_loop_count: u64,
    pub branch_taken_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterAllocator {
    Legacy,
    Fastalloc,
    Ion,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassSchedule {
    pub level: OptimizationLevel,
    /// Passes actively executed at this optimization level.
    pub passes: PassSet,
    /// Full planned pass set for this level (includes unimplemented roadmap passes such as O3 PGO/unroll/auto-SIMD).
    pub planned: PassSet,
}

impl PassSchedule {
    /// Returns true if `pass` is actively implemented and scheduled at this level.
    pub const fn supports(self, pass: Pass) -> bool {
        self.passes.contains(pass)
    }

    /// Returns true if `pass` is on the planned roadmap for this level.
    pub const fn plans(self, pass: Pass) -> bool {
        self.planned.contains(pass)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Pass {
    ConstantFolding,
    CopyPropagation,
    LocalCse,
    CfgSimplify,
    MicroSroa,
    Licm,
    Inlining,
    JumpThreading,
    Pgo,
    HotBlockLayout,
    GuardedDevirtualization,
    LoopUnrolling,
    AutoSimd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassSet {
    pub constant_folding: bool,
    pub copy_propagation: bool,
    pub local_cse: bool,
    pub cfg_simplify: bool,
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
    pub const fn contains(self, pass: Pass) -> bool {
        match pass {
            Pass::ConstantFolding => self.constant_folding,
            Pass::CopyPropagation => self.copy_propagation,
            Pass::LocalCse => self.local_cse,
            Pass::CfgSimplify => self.cfg_simplify,
            Pass::MicroSroa => self.micro_sroa,
            Pass::Licm => self.licm,
            Pass::Inlining => self.inlining,
            Pass::JumpThreading => self.jump_threading,
            Pass::Pgo => self.pgo,
            Pass::HotBlockLayout => self.hot_block_layout,
            Pass::GuardedDevirtualization => self.guarded_devirtualization,
            Pass::LoopUnrolling => self.loop_unrolling,
            Pass::AutoSimd => self.auto_simd,
        }
    }
    const NONE: Self = Self {
        constant_folding: false,
        copy_propagation: false,
        local_cse: false,
        cfg_simplify: false,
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
        assert!(OptimizationLevel::O1.pass_schedule().supports(Pass::ConstantFolding));
        assert!(OptimizationLevel::O1.pass_schedule().supports(Pass::CopyPropagation));
        assert!(OptimizationLevel::O1.pass_schedule().supports(Pass::LocalCse));
        assert!(OptimizationLevel::O1.pass_schedule().supports(Pass::CfgSimplify));
        assert!(OptimizationLevel::O1.pass_schedule().supports(Pass::JumpThreading));
        assert!(!OptimizationLevel::O1.pass_schedule().supports(Pass::Licm));
        assert!(OptimizationLevel::O2.pass_schedule().supports(Pass::Licm));
        assert!(OptimizationLevel::O2.pass_schedule().supports(Pass::Inlining));
        // Unimplemented O3 roadmap passes are tracked in planned, not supports.
        assert!(!OptimizationLevel::O3.pass_schedule().supports(Pass::AutoSimd));
        assert!(OptimizationLevel::O3.pass_schedule().plans(Pass::AutoSimd));
        assert!(!OptimizationLevel::O3.pass_schedule().supports(Pass::LoopUnrolling));
        assert!(OptimizationLevel::O3.pass_schedule().plans(Pass::LoopUnrolling));
        assert!(!OptimizationLevel::O0
            .pass_schedule()
            .supports(Pass::AutoSimd));
        assert_eq!(OptimizationLevel::from_u8(4), None);
    }
}
