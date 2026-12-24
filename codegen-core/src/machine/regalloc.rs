//! Function-wide unified regalloc2 register allocation for shared MachineIR.
//!
//! Covers both frontends (NJVM Native and Wasm) through the exact same
//! `MachineFunction` / `MachineProgram` / `MachineBlock` / `MachineInst` IR:
//! - `O0`: lightweight bypass (records `RegisterAllocator::Legacy`, no regalloc2 run).
//! - `O1`: `regalloc2::Algorithm::Fastalloc`.
//! - `O2` / `O3`: `regalloc2::Algorithm::Ion`.
//!
//! Handles integer/pointer (`RegClass::Int`), floating-point (`RegClass::Float`),
//! and 128-bit SIMD vector (`RegClass::Vector`, mapped onto the target's FP/SIMD
//! bank) values, multi-block CFGs with block parameters, call clobbers
//! (`NativeCallC`, `CallRuntime`, `MachineTerminator::Call`), and full edit
//! materialization (register-to-register moves, cycle-broken parallel moves,
//! and spill/reload against dedicated 16-byte aligned spill slots).

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use regalloc2::{
    self, Algorithm, Allocation, Block, Edit, Function as RegallocFunction, Inst, InstOrEdit,
    InstRange, MachineEnv, Operand, Output, PReg, PRegSet, RegClass, RegallocOptions, VReg,
};

use crate::backend::BackendConfig;
use crate::machine::machine_ir::{
    is_fp_reg, MachineAddr, MachineArgSrc, MachineBlock, MachineBlockId, MachineBlockParam,
    MachineBranchCond, MachineCallArgs, MachineCallLaneArg, MachineCallResults, MachineCallTarget,
    MachineEdge, MachineInst, MachineInstKind, MachineLoadExtension, MachineMemWidth,
    MachineProgram, MachineReg, MachineRegOwner, MachineResultDst, MachineResultSrc,
    MachineReturnValue, MachineStorageType, MachineTerminator, MachineValue,
    MACHINE_FIXED_REG_COUNT, MACHINE_FP_REG,
};
use crate::machine::peephole::helpers;
use crate::optimization::RegisterAllocator;
use crate::simd_op::OpcodeFD;

/// Summary record of a real regalloc2 allocation run on one `MachineFunction`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FunctionRegallocRecord {
    pub allocator: Option<RegisterAllocator>,
    pub used_regalloc2: bool,
    pub whole_function: bool,
    pub num_blocks: usize,
    pub num_insts: usize,
    pub num_vregs: usize,
    pub num_int_vregs: usize,
    pub num_float_vregs: usize,
    pub num_vector_vregs: usize,
    pub num_spillslots: usize,
    pub num_edits: usize,
    pub num_reg_moves: usize,
    pub num_spills: usize,
    pub num_reloads: usize,
    pub num_call_sites: usize,
}

/// Spill-slot layout descriptor for materializing regalloc2 stack edits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpillArea {
    /// No spill area available (e.g. frozen Wasm frame where spills are not legal).
    #[default]
    None,
    /// Native64 frame: 16-byte aligned slots placed at `MACHINE_FP_REG + base_offset + slot * 16`.
    NativeFrame { base_offset: u32 },
}

/// Optional regalloc2 execution constraints (used by stress tests to force spills/reloads).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegallocRunConfig {
    /// Optional cap on allocatable GP dynamic registers (None = use full backend config).
    pub max_gp_regs: Option<u8>,
    /// Optional cap on allocatable FP/SIMD dynamic registers (None = use full backend config).
    pub max_fp_regs: Option<u8>,
    /// Spill area for stack edits.
    pub spill_area: SpillArea,
    /// Whether this function is a Native64 function (uses `NativeCallC` / native frame).
    pub is_native: bool,
    /// When set, the input `MachineProgram` uses virtual registers laid out according to
    /// `input_config` (with expanded GP/FP dynamic budgets), while regalloc2 allocates into
    /// the real physical `config`.
    pub input_config: Option<BackendConfig>,
}

/// Result of running unified regalloc2 on one `MachineProgram`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegallocOutcome {
    pub record: FunctionRegallocRecord,
    /// Total bytes consumed in `SpillArea::NativeFrame` (rounded up to 16 bytes).
    pub spill_frame_bytes: u32,
    /// Per-entry-parameter native spill offset (Some(offset) if regalloc2 assigned that
    /// entry parameter directly to a spill slot instead of a physical register).
    pub entry_param_spills: Vec<Option<u32>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegValKind {
    Int,
    F32,
    F64,
    V128,
}

impl RegValKind {
    fn reg_class(self) -> RegClass {
        match self {
            Self::Int => RegClass::Int,
            Self::F32 | Self::F64 => RegClass::Float,
            Self::V128 => RegClass::Vector,
        }
    }

    fn storage_type(self) -> MachineStorageType {
        match self {
            Self::Int => MachineStorageType::GpI64,
            Self::F32 => MachineStorageType::Fp32,
            Self::F64 => MachineStorageType::Fp64,
            Self::V128 => MachineStorageType::V128,
        }
    }

    fn from_storage(ty: MachineStorageType) -> Self {
        match ty {
            MachineStorageType::GpWord | MachineStorageType::GpI64 => Self::Int,
            MachineStorageType::Fp32 => Self::F32,
            MachineStorageType::Fp64 => Self::F64,
            MachineStorageType::V128 => Self::V128,
        }
    }
}

/// Map a dynamic `MachineReg` to a regalloc2 `PReg` for a given class.
fn machine_reg_to_preg(reg: MachineReg, class: RegClass, config: BackendConfig) -> Option<PReg> {
    if reg.0 < MACHINE_FIXED_REG_COUNT || reg.0 >= config.total_reg_count() {
        return None;
    }
    let first_fp = config.first_fp_reg();
    match class {
        RegClass::Int => {
            if reg.0 < first_fp {
                let idx = (reg.0 - MACHINE_FIXED_REG_COUNT) as usize;
                if idx < usize::from(config.allocatable_gp_dynamic_budget()) && idx <= PReg::MAX {
                    return Some(PReg::new(idx, RegClass::Int));
                }
            }
            None
        }
        RegClass::Float | RegClass::Vector => {
            if reg.0 >= first_fp {
                let idx = (reg.0 - first_fp) as usize;
                if idx < usize::from(config.allocatable_fp_dynamic_budget()) && idx <= PReg::MAX {
                    return Some(PReg::new(idx, class));
                }
            }
            None
        }
    }
}

/// Map a regalloc2 `PReg` back to a `MachineReg`.
fn preg_to_machine_reg(preg: PReg, config: BackendConfig) -> MachineReg {
    match preg.class() {
        RegClass::Int => MachineReg(MACHINE_FIXED_REG_COUNT + preg.hw_enc() as u16),
        RegClass::Float | RegClass::Vector => MachineReg(config.first_fp_reg() + preg.hw_enc() as u16),
    }
}

/// Build the `MachineEnv` for regalloc2 from `BackendConfig` and optional stress caps.
///
/// Note on FP vs Vector aliasing: on x86-64 and AArch64, scalar FP and V128
/// share the XMM/V register bank. To guarantee regalloc2 never assigns the
/// same physical XMM/V register simultaneously to a `Float` vreg and a `Vector`
/// vreg, we partition the FP bank when both classes are present, or give the
/// full bank to the active class when only one is used.
fn build_machine_env(
    config: BackendConfig,
    run_cfg: RegallocRunConfig,
    has_float: bool,
    has_vector: bool,
) -> (MachineEnv, PRegSet) {
    let mut env = MachineEnv {
        preferred_regs_by_class: [PRegSet::empty(); 3],
        non_preferred_regs_by_class: [PRegSet::empty(); 3],
        scratch_by_class: [None; 3],
        fixed_stack_slots: Vec::new(),
    };

    let gp_total = usize::from(config.allocatable_gp_dynamic_budget());
    let gp_cap = run_cfg
        .max_gp_regs
        .map(|m| usize::from(m).min(gp_total))
        .unwrap_or(gp_total);
    let gp_vol = usize::from(config.gp_volatile_dynamic).min(gp_cap);

    let mut call_clobbers = PRegSet::empty();
    for i in 0..gp_cap {
        let p = PReg::new(i, RegClass::Int);
        if i < gp_vol {
            env.preferred_regs_by_class[RegClass::Int as usize] =
                env.preferred_regs_by_class[RegClass::Int as usize].with(p);
            call_clobbers = call_clobbers.with(p);
        } else {
            env.non_preferred_regs_by_class[RegClass::Int as usize] =
                env.non_preferred_regs_by_class[RegClass::Int as usize].with(p);
        }
    }

    let fp_total = usize::from(config.allocatable_fp_dynamic_budget());
    let fp_cap = run_cfg
        .max_fp_regs
        .map(|m| usize::from(m).min(fp_total))
        .unwrap_or(fp_total);
    let fp_vol = usize::from(config.fp_volatile_dynamic).min(fp_cap);

    if has_float && has_vector {
        // Partition FP/SIMD physical bank cleanly so Float and Vector PRegs never alias.
        let split = (fp_cap / 2).max(1).min(fp_cap.saturating_sub(1));
        for i in 0..split {
            let p = PReg::new(i, RegClass::Float);
            if i < fp_vol {
                env.preferred_regs_by_class[RegClass::Float as usize] =
                    env.preferred_regs_by_class[RegClass::Float as usize].with(p);
                call_clobbers = call_clobbers.with(p);
            } else {
                env.non_preferred_regs_by_class[RegClass::Float as usize] =
                    env.non_preferred_regs_by_class[RegClass::Float as usize].with(p);
            }
        }
        for i in split..fp_cap {
            let p = PReg::new(i, RegClass::Vector);
            if i < fp_vol {
                env.preferred_regs_by_class[RegClass::Vector as usize] =
                    env.preferred_regs_by_class[RegClass::Vector as usize].with(p);
            } else {
                env.non_preferred_regs_by_class[RegClass::Vector as usize] =
                    env.non_preferred_regs_by_class[RegClass::Vector as usize].with(p);
            }
            // C ABI (SysV and AAPCS64) never preserves full 128-bit V128 registers across calls.
            call_clobbers = call_clobbers.with(p);
        }
    } else if has_vector {
        for i in 0..fp_cap {
            let p = PReg::new(i, RegClass::Vector);
            if i < fp_vol {
                env.preferred_regs_by_class[RegClass::Vector as usize] =
                    env.preferred_regs_by_class[RegClass::Vector as usize].with(p);
            } else {
                env.non_preferred_regs_by_class[RegClass::Vector as usize] =
                    env.non_preferred_regs_by_class[RegClass::Vector as usize].with(p);
            }
            // C ABI (SysV and AAPCS64) never preserves full 128-bit V128 registers across calls.
            call_clobbers = call_clobbers.with(p);
        }
    } else {
        for i in 0..fp_cap {
            let p = PReg::new(i, RegClass::Float);
            if i < fp_vol {
                env.preferred_regs_by_class[RegClass::Float as usize] =
                    env.preferred_regs_by_class[RegClass::Float as usize].with(p);
                call_clobbers = call_clobbers.with(p);
            } else {
                env.non_preferred_regs_by_class[RegClass::Float as usize] =
                    env.non_preferred_regs_by_class[RegClass::Float as usize].with(p);
            }
        }
    }

    (env, call_clobbers)
}

/// Function-wide regalloc2 adapter over a `MachineProgram`'s CFG.
struct MachineRegallocAdapter {
    num_blocks: usize,
    entry: Block,
    block_ranges: Vec<InstRange>,
    block_succs: Vec<Vec<Block>>,
    block_preds: Vec<Vec<Block>>,
    block_params: Vec<Vec<VReg>>,
    inst_operands: Vec<Vec<Operand>>,
    inst_clobbers: Vec<PRegSet>,
    is_ret: Vec<bool>,
    is_branch: Vec<bool>,
    branch_params: BTreeMap<(usize, usize), Vec<VReg>>,
    vreg_kinds: Vec<RegValKind>,
}

impl MachineRegallocAdapter {
    fn fresh(&mut self, kind: RegValKind) -> VReg {
        let id = self.vreg_kinds.len();
        self.vreg_kinds.push(kind);
        VReg::new(id, kind.reg_class())
    }
}

impl RegallocFunction for MachineRegallocAdapter {
    fn num_insts(&self) -> usize {
        self.inst_operands.len()
    }
    fn num_blocks(&self) -> usize {
        self.num_blocks
    }
    fn entry_block(&self) -> Block {
        self.entry
    }
    fn block_insns(&self, block: Block) -> InstRange {
        self.block_ranges[block.index()]
    }
    fn block_succs(&self, block: Block) -> &[Block] {
        &self.block_succs[block.index()]
    }
    fn block_preds(&self, block: Block) -> &[Block] {
        &self.block_preds[block.index()]
    }
    fn block_params(&self, block: Block) -> &[VReg] {
        &self.block_params[block.index()]
    }
    fn is_ret(&self, insn: Inst) -> bool {
        self.is_ret[insn.index()]
    }
    fn is_branch(&self, insn: Inst) -> bool {
        self.is_branch[insn.index()]
    }
    fn branch_blockparams(&self, block: Block, _insn: Inst, succ_idx: usize) -> &[VReg] {
        self.branch_params
            .get(&(block.index(), succ_idx))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn inst_operands(&self, insn: Inst) -> &[Operand] {
        &self.inst_operands[insn.index()]
    }
    fn inst_clobbers(&self, insn: Inst) -> PRegSet {
        self.inst_clobbers[insn.index()]
    }
    fn num_vregs(&self) -> usize {
        self.vreg_kinds.len()
    }
    fn spillslot_size(&self, _regclass: RegClass) -> usize {
        // Every spill slot in our unified frame is 16 bytes (holds GP, FP, or V128).
        1
    }
}

/// Infer the `RegValKind` of a register defined by an instruction.
fn inst_def_kind(kind: &MachineInstKind, reg: MachineReg, config: BackendConfig) -> RegValKind {
    if !is_fp_reg(reg, config) {
        return RegValKind::Int;
    }
    match kind {
        MachineInstKind::Move { ty, .. }
        | MachineInstKind::Load { ty, .. }
        | MachineInstKind::Select { ty, .. } => RegValKind::from_storage(*ty),
        MachineInstKind::FloatConst { width, .. }
        | MachineInstKind::FloatUnary { width, .. }
        | MachineInstKind::FloatBinary { width, .. } => match width {
            crate::machine::machine_ir::MachineFloatWidth::F32 => RegValKind::F32,
            crate::machine::machine_ir::MachineFloatWidth::F64 => RegValKind::F64,
        },
        MachineInstKind::V128Const { .. }
        | MachineInstKind::V128FromRaw { .. }
        | MachineInstKind::SimdShift { .. }
        | MachineInstKind::SimdReplaceLane { .. }
        | MachineInstKind::SimdShuffle { .. }
        | MachineInstKind::SimdLoad { .. }
        | MachineInstKind::SimdLoadLane { .. } => RegValKind::V128,
        MachineInstKind::SimdUnary { dst_ty, .. }
        | MachineInstKind::SimdBinary { dst_ty, .. }
        | MachineInstKind::SimdTernary { dst_ty, .. }
        | MachineInstKind::SimdExtractLane { dst_ty, .. } => RegValKind::from_storage(*dst_ty),
        MachineInstKind::NativeCallC { result, .. } => result
            .map(|(_, ty)| RegValKind::from_storage(ty))
            .unwrap_or(RegValKind::F64),
        MachineInstKind::Convert { op, .. } => {
            use crate::machine::machine_ir::MachineConvertOp;
            match op {
                MachineConvertOp::F32DemoteF64
                | MachineConvertOp::F32ConvertI32S
                | MachineConvertOp::F32ConvertI32U
                | MachineConvertOp::F32ConvertI64S
                | MachineConvertOp::F32ConvertI64U
                | MachineConvertOp::F32ReinterpretI32 => RegValKind::F32,
                _ => RegValKind::F64,
            }
        }
        _ => RegValKind::F64,
    }
}

/// Check if an instruction clobbers volatile registers across a call boundary.
fn is_call_inst(kind: &MachineInstKind) -> bool {
    matches!(
        kind,
        MachineInstKind::NativeCallC { .. } | MachineInstKind::CallRuntime(_)
    )
}

/// Run function-wide regalloc2 on a `MachineProgram` (for O1 Fastalloc / O2-O3 Ion).
///
/// For `O0`, returns immediately with `used_regalloc2 = false` so O0 stays
/// lightweight with zero regalloc2 overhead.
///
/// For `O1`/`O2`/`O3`, runs regalloc2 over the entire function CFG when
/// eligible (no critical edges that violate regalloc2 invariants, or splits
/// them via per-block/region fallback if a complex Wasm terminator such as
/// `MachineTerminator::Call` with `thrown` is present).
pub fn allocate_machine_program(
    program: &mut MachineProgram,
    config: BackendConfig,
    run_cfg: RegallocRunConfig,
) -> RegallocOutcome {
    let algorithm = match config.optimization_level.requested_allocator() {
        RegisterAllocator::Legacy => {
            if run_cfg.input_config.is_some() {
                // Virtual-register input MUST be allocated into real physical regs even at O0
                // (Fastalloc is linear-time and lightweight).
                Algorithm::Fastalloc
            } else {
                return RegallocOutcome {
                    record: FunctionRegallocRecord {
                        allocator: Some(RegisterAllocator::Legacy),
                        used_regalloc2: false,
                        num_blocks: program.blocks.len(),
                        num_insts: program.blocks.iter().map(|b| b.ops.len()).sum(),
                        ..FunctionRegallocRecord::default()
                    },
                    spill_frame_bytes: 0,
                    entry_param_spills: Vec::new(),
                };
            }
        }
        RegisterAllocator::Fastalloc => Algorithm::Fastalloc,
        RegisterAllocator::Ion => Algorithm::Ion,
    };

    if config.gp_unit_bytes != 8 || program.blocks.is_empty() {
        return RegallocOutcome {
            record: FunctionRegallocRecord {
                allocator: Some(config.optimization_level.requested_allocator()),
                used_regalloc2: false,
                num_blocks: program.blocks.len(),
                num_insts: program.blocks.iter().map(|b| b.ops.len()).sum(),
                ..FunctionRegallocRecord::default()
            },
            spill_frame_bytes: 0,
            entry_param_spills: Vec::new(),
        };
    }

    // Try whole-function CFG regalloc2 first; if the CFG has features outside
    // direct whole-CFG modeling (e.g. Wasm Call terminators or critical edges
    // with non-param args), fall back cleanly to block-level regalloc2 over
    // every eligible block (still using Fastalloc/Ion, never legacy emitter).
    if let Some(outcome) = try_allocate_whole_function(program, config, run_cfg, algorithm) {
        return outcome;
    }

    allocate_per_block_regions(program, config, run_cfg, algorithm)
}

/// Whole-function regalloc2 over a `MachineProgram` CFG.
///
/// Supports multi-block CFGs (Jump, Branch, JumpTable, Return, ReturnScalar, Trap),
/// block parameters, integer/pointer/float/V128 values, `NativeCallC` clobbers,
/// and full edit materialization (moves, spills, reloads).
/// Split any critical edges (and duplicate-target branch edges) in `program` by inserting
/// empty trampoline blocks so regalloc2's no-critical-edge invariant always holds.
fn split_critical_edges_in_place(program: &mut MachineProgram) {
    let orig_n = program.blocks.len();
    let mut pred_count = vec![0usize; orig_n];
    for block in &program.blocks {
        match &block.terminator {
            MachineTerminator::Jump(e) => {
                if let Some(c) = pred_count.get_mut(e.target.as_usize()) {
                    *c += 1;
                }
            }
            MachineTerminator::Branch { then_edge, else_edge, .. } => {
                if let Some(c) = pred_count.get_mut(then_edge.target.as_usize()) {
                    *c += 1;
                }
                if let Some(c) = pred_count.get_mut(else_edge.target.as_usize()) {
                    *c += 1;
                }
            }
            MachineTerminator::JumpTable { entries, .. } => {
                for e in entries {
                    if let Some(c) = pred_count.get_mut(e.target.as_usize()) {
                        *c += 1;
                    }
                }
            }
            _ => {}
        }
    }

    // Snapshot target block param types so trampolines can forward live regs cleanly.
    let target_param_types: Vec<Vec<(MachineStorageType, MachineRegOwner)>> = program
        .blocks
        .iter()
        .map(|b| b.params.iter().map(|p| (p.ty, p.owner)).collect())
        .collect();

    let make_trampoline = |edge: &mut MachineEdge,
                           next_id: &mut u32,
                           trampolines: &mut Vec<MachineBlock>| {
        let tramp_id = MachineBlockId(*next_id);
        *next_id += 1;
        let orig_target = edge.target.as_usize();
        let target_tys = target_param_types.get(orig_target);
        let mut tramp_params: Vec<MachineBlockParam> = Vec::new();
        let mut incoming_args: Vec<MachineValue> = Vec::new();
        for (ai, arg) in edge.args.iter().enumerate() {
            if let MachineValue::Reg(r) = *arg {
                if !tramp_params.iter().any(|p| p.reg == r) {
                    let (ty, owner) = target_tys
                        .and_then(|tys| tys.get(ai).copied())
                        .unwrap_or((MachineStorageType::GpI64, MachineRegOwner::LinearValue));
                    tramp_params.push(MachineBlockParam { reg: r, ty, owner });
                    incoming_args.push(MachineValue::Reg(r));
                }
            }
        }
        let fwd = core::mem::replace(
            edge,
            MachineEdge {
                target: tramp_id,
                args: incoming_args,
            },
        );
        trampolines.push(MachineBlock {
            id: tramp_id,
            params: tramp_params,
            ops: Vec::new(),
            terminator: MachineTerminator::Jump(fwd),
        });
    };

    let mut new_trampolines: Vec<MachineBlock> = Vec::new();
    for bi in 0..orig_n {
        let mut next_id = (orig_n + new_trampolines.len()) as u32;
        match &mut program.blocks[bi].terminator {
            MachineTerminator::Branch { then_edge, else_edge, .. } => {
                let same_target = then_edge.target == else_edge.target;
                let split_then = same_target || pred_count.get(then_edge.target.as_usize()).copied().unwrap_or(0) > 1;
                let split_else = same_target || pred_count.get(else_edge.target.as_usize()).copied().unwrap_or(0) > 1;
                if split_then {
                    make_trampoline(then_edge, &mut next_id, &mut new_trampolines);
                }
                if split_else {
                    make_trampoline(else_edge, &mut next_id, &mut new_trampolines);
                }
            }
            MachineTerminator::JumpTable { entries, .. } => {
                // Always split every JumpTable entry into its own trampoline block so that
                // duplicate targets and critical edges are impossible for regalloc2.
                for e in entries.iter_mut() {
                    make_trampoline(e, &mut next_id, &mut new_trampolines);
                }
            }
            _ => {}
        }
    }
    program.blocks.extend(new_trampolines);
}

fn try_allocate_whole_function(
    program: &mut MachineProgram,
    config: BackendConfig,
    run_cfg: RegallocRunConfig,
    algorithm: Algorithm,
) -> Option<RegallocOutcome> {
    let in_cfg = run_cfg.input_config.unwrap_or(config);
    // Whole-function mode requires entry == 0 and no Wasm Call/TailCall terminators
    // (which carry implicit ABI lane shuffles handled by the block-region path).
    if program.entry.as_usize() != 0 {
        return None;
    }
    for block in &program.blocks {
        match &block.terminator {
            MachineTerminator::Jump(_)
            | MachineTerminator::Branch { .. }
            | MachineTerminator::JumpTable { .. }
            | MachineTerminator::Return
            | MachineTerminator::ReturnScalar { .. }
            | MachineTerminator::Trap { .. } => {}
            MachineTerminator::Call { .. }
            | MachineTerminator::TailCall { .. } => return None,
        }
        // Check that all instructions are rewritable by our generic operand visitor.
        for inst in &block.ops {
            if !is_rewritable_inst(&inst.kind) {
                return None;
            }
        }
        // Reject ReservedReg in block edge args (Wasm cache-reserve sentinel).
        let has_reserved = |edge: &MachineEdge| {
            edge.args
                .iter()
                .any(|a| matches!(a, MachineValue::ReservedReg(_)))
        };
        match &block.terminator {
            MachineTerminator::Jump(e) if has_reserved(e) => return None,
            MachineTerminator::Branch {
                then_edge,
                else_edge,
                ..
            } if has_reserved(then_edge) || has_reserved(else_edge) => return None,
            MachineTerminator::JumpTable { entries, .. }
                if entries.iter().any(has_reserved) =>
            {
                return None;
            }
            _ => {}
        }
    }

    // Split any critical edges so regalloc2 always accepts loops/diamonds/switches.
    split_critical_edges_in_place(program);
    let nblocks = program.blocks.len();

    // Build CFG successors & predecessors.
    let mut succs: Vec<Vec<Block>> = vec![Vec::new(); nblocks];
    let mut preds: Vec<Vec<Block>> = vec![Vec::new(); nblocks];
    for (bi, block) in program.blocks.iter().enumerate() {
        let targets: Vec<usize> = match &block.terminator {
            MachineTerminator::Jump(e) => vec![e.target.as_usize()],
            MachineTerminator::Branch {
                then_edge,
                else_edge,
                ..
            } => vec![then_edge.target.as_usize(), else_edge.target.as_usize()],
            MachineTerminator::JumpTable { entries, .. } => {
                entries.iter().map(|e| e.target.as_usize()).collect()
            }
            _ => Vec::new(),
        };
        for t in targets {
            if t >= nblocks {
                return None;
            }
            succs[bi].push(Block::new(t));
            preds[t].push(Block::new(bi));
        }
    }
    // Compute Reverse Postorder (RPO) so regalloc2's Fastalloc (which visits blocks
    // in reverse block-index order) sees every dominating block before its dominated
    // successors, and reject unreachable blocks.
    let mut visited = vec![false; nblocks];
    let mut postorder = Vec::with_capacity(nblocks);
    let mut dfs: Vec<(usize, usize)> = vec![(0, 0)];
    visited[0] = true;
    while let Some((b, next_s)) = dfs.last_mut() {
        let b_idx = *b;
        if *next_s < succs[b_idx].len() {
            let s = succs[b_idx][*next_s].index();
            *next_s += 1;
            if !visited[s] {
                visited[s] = true;
                dfs.push((s, 0));
            }
        } else {
            postorder.push(b_idx);
            dfs.pop();
        }
    }
    // Drop unreachable blocks if any (e.g. left behind by rotate_loops / CFG simplification)
    // before building the regalloc2 CFG.
    if postorder.len() != nblocks {
        let mut remap = vec![usize::MAX; nblocks];
        let mut next_id = 0usize;
        for bi in 0..nblocks {
            if visited[bi] {
                remap[bi] = next_id;
                next_id += 1;
            }
        }
        let old_blocks = core::mem::take(&mut program.blocks);
        for (bi, mut blk) in old_blocks.into_iter().enumerate() {
            if !visited[bi] {
                continue;
            }
            blk.id = MachineBlockId(remap[bi] as u32);
            match &mut blk.terminator {
                MachineTerminator::Jump(e) => e.target = MachineBlockId(remap[e.target.as_usize()] as u32),
                MachineTerminator::Branch { then_edge, else_edge, .. } => {
                    then_edge.target = MachineBlockId(remap[then_edge.target.as_usize()] as u32);
                    else_edge.target = MachineBlockId(remap[else_edge.target.as_usize()] as u32);
                }
                MachineTerminator::JumpTable { entries, .. } => {
                    for e in entries.iter_mut() {
                        e.target = MachineBlockId(remap[e.target.as_usize()] as u32);
                    }
                }
                _ => {}
            }
            program.blocks.push(blk);
        }
        program.entry = MachineBlockId(remap[program.entry.as_usize()] as u32);
        return try_allocate_whole_function(program, config, run_cfg, algorithm);
    }
    postorder.reverse();
    let rpo_to_orig = postorder;
    let mut orig_to_rpo = vec![0usize; nblocks];
    for (rpo, &orig) in rpo_to_orig.iter().enumerate() {
        orig_to_rpo[orig] = rpo;
    }
    let mut rpo_succs: Vec<Vec<Block>> = vec![Vec::new(); nblocks];
    let mut rpo_preds: Vec<Vec<Block>> = vec![Vec::new(); nblocks];
    for (rpo, &orig) in rpo_to_orig.iter().enumerate() {
        for &s in &succs[orig] {
            let s_rpo = orig_to_rpo[s.index()];
            rpo_succs[rpo].push(Block::new(s_rpo));
            rpo_preds[s_rpo].push(Block::new(rpo));
        }
    }

    // Check which FP/Vector classes are present so we partition FP/Vector PRegs cleanly.
    let mut has_float = false;
    let mut has_vector = false;
    for block in &program.blocks {
        for p in &block.params {
            match RegValKind::from_storage(p.ty) {
                RegValKind::F32 | RegValKind::F64 => has_float = true,
                RegValKind::V128 => has_vector = true,
                RegValKind::Int => {}
            }
        }
        for inst in &block.ops {
            inst.kind.for_each_defined_reg(|r| {
                if is_fp_reg(r, in_cfg) {
                    match inst_def_kind(&inst.kind, r, in_cfg) {
                        RegValKind::F32 | RegValKind::F64 => has_float = true,
                        RegValKind::V128 => has_vector = true,
                        RegValKind::Int => {}
                    }
                }
            });
        }
    }

    let (env, call_clobbers) = build_machine_env(config, run_cfg, has_float, has_vector);

    let mut adapter = MachineRegallocAdapter {
        num_blocks: nblocks,
        entry: Block::new(0),
        block_ranges: vec![InstRange::new(Inst::new(0), Inst::new(0)); nblocks],
        block_succs: rpo_succs,
        block_preds: rpo_preds,
        block_params: vec![Vec::new(); nblocks],
        inst_operands: Vec::new(),
        inst_clobbers: Vec::new(),
        is_ret: Vec::new(),
        is_branch: Vec::new(),
        branch_params: BTreeMap::new(),
        vreg_kinds: Vec::new(),
    };

    // Pre-create block param VRegs for non-entry blocks in RPO order (entry block params are
    // defined by a synthetic entry-def instruction at the start of block 0 because
    // regalloc2 forbids entry blockparams).
    let mut entry_param_vregs: Vec<(VReg, MachineReg, RegValKind)> = Vec::new();
    let mut block_param_vregs: Vec<Vec<(VReg, MachineReg, RegValKind)>> = vec![Vec::new(); nblocks];
    for (rpo, &orig_bi) in rpo_to_orig.iter().enumerate() {
        let block = &program.blocks[orig_bi];
        for p in &block.params {
            let kind = RegValKind::from_storage(p.ty);
            let v = adapter.fresh(kind);
            if rpo == 0 {
                entry_param_vregs.push((v, p.reg, kind));
            } else {
                adapter.block_params[rpo].push(v);
                block_param_vregs[orig_bi].push((v, p.reg, kind));
            }
        }
    }

    // Track per-block instruction mapping:
    // Each regalloc2 Inst corresponds to either EntryDef, RealOp(op_idx), ImmEdgeMat, or Term.
    #[derive(Clone, Copy, Debug)]
    enum InstOrigin {
        EntryDef,
        RealOp(usize),
        ImmEdgeArg { edge_idx: usize, arg_idx: usize, imm: u64, kind: RegValKind },
        Term,
    }
    let mut inst_origins: Vec<InstOrigin> = Vec::new();
    let mut call_sites = 0usize;

    let total_regs = in_cfg.total_reg_count() as usize;

    for (rpo, &orig_bi) in rpo_to_orig.iter().enumerate() {
        let block = &program.blocks[orig_bi];
        let bi = rpo;
        let start_inst = adapter.inst_operands.len();
        let mut reg_map: Vec<Option<(VReg, RegValKind)>> = vec![None; total_regs];

        if bi == 0 {
            // Synthetic entry instruction defining all entry params.
            let mut ops = Vec::with_capacity(entry_param_vregs.len());
            for &(v, mreg, kind) in &entry_param_vregs {
                if run_cfg.is_native {
                    // Native prologue reads new_entry_params (or param_spill_offsets) and
                    // moves staged args directly into whatever PReg or SpillSlot regalloc2 chose.
                    ops.push(Operand::any_def(v));
                } else if let Some(preg) = machine_reg_to_preg(mreg, kind.reg_class(), config) {
                    let in_env = env.preferred_regs_by_class[kind.reg_class() as usize].contains(preg)
                        || env.non_preferred_regs_by_class[kind.reg_class() as usize].contains(preg);
                    if in_env {
                        ops.push(Operand::reg_fixed_def(v, preg));
                    } else {
                        ops.push(Operand::reg_def(v));
                    }
                } else {
                    return None;
                }
                reg_map[mreg.0 as usize] = Some((v, kind));
            }
            adapter.inst_operands.push(ops);
            adapter.inst_clobbers.push(PRegSet::empty());
            adapter.is_ret.push(false);
            adapter.is_branch.push(false);
            inst_origins.push(InstOrigin::EntryDef);
        } else {
            for &(v, mreg, kind) in &block_param_vregs[orig_bi] {
                reg_map[mreg.0 as usize] = Some((v, kind));
            }
        }

        // Process each real instruction in block.
        for (op_idx, inst) in block.ops.iter().enumerate() {
            let mut ops = Vec::new();
            let mut ok = true;
            visit_dynamic_uses(&inst.kind, in_cfg, |mreg| {
                if let Some((v, _)) = reg_map.get(mreg.0 as usize).copied().flatten() {
                    ops.push(Operand::reg_use(v));
                } else {
                    ok = false;
                }
            });
            if !ok {
                return None;
            }
            let is_call = is_call_inst(&inst.kind);
            let mut clobbers = if is_call {
                call_sites += 1;
                call_clobbers
            } else {
                PRegSet::empty()
            };
            inst.kind.for_each_defined_reg(|mreg| {
                if mreg.0 >= MACHINE_FIXED_REG_COUNT && mreg.0 < in_cfg.total_reg_count() {
                    let kind = inst_def_kind(&inst.kind, mreg, in_cfg);
                    let v = adapter.fresh(kind);
                    if is_call {
                        // A call's return value is defined after the call returns, so it must
                        // not collide with inst_clobbers even when all registers in its class
                        // are caller-saved. Pin it to the first available register in its class
                        // and exclude that register from this instruction's clobber set.
                        let class_idx = kind.reg_class() as usize;
                        let mut avail = env.preferred_regs_by_class[class_idx];
                        avail.union_from(env.non_preferred_regs_by_class[class_idx]);
                        if let Some(ret_preg) = avail.into_iter().next() {
                            clobbers.remove(ret_preg);
                            ops.push(Operand::reg_fixed_def(v, ret_preg));
                        } else {
                            ops.push(Operand::reg_def(v));
                        }
                    } else {
                        ops.push(Operand::reg_def(v));
                    }
                    reg_map[mreg.0 as usize] = Some((v, kind));
                }
            });
            adapter.inst_operands.push(ops);
            adapter.inst_clobbers.push(clobbers);
            adapter.is_ret.push(false);
            adapter.is_branch.push(false);
            inst_origins.push(InstOrigin::RealOp(op_idx));
        }

        // Process terminator.
        let mut term_ops = Vec::new();
        let mut ok = true;
        match &block.terminator {
            MachineTerminator::Jump(edge) => {
                let mut edge_vregs = Vec::with_capacity(edge.args.len());
                for (ai, arg) in edge.args.iter().enumerate() {
                    match *arg {
                        MachineValue::Reg(r) => {
                            if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                                edge_vregs.push(v);
                            } else {
                                return None;
                            }
                        }
                        MachineValue::Imm64(imm) => {
                            let target_kind = block_param_vregs[edge.target.as_usize()]
                                .get(ai)
                                .map(|(_, _, k)| *k)
                                .unwrap_or(RegValKind::Int);
                            let v = adapter.fresh(target_kind);
                            adapter.inst_operands.push(vec![Operand::reg_def(v)]);
                            adapter.inst_clobbers.push(PRegSet::empty());
                            adapter.is_ret.push(false);
                            adapter.is_branch.push(false);
                            inst_origins.push(InstOrigin::ImmEdgeArg {
                                edge_idx: 0,
                                arg_idx: ai,
                                imm,
                                kind: target_kind,
                            });
                            edge_vregs.push(v);
                        }
                        MachineValue::ReservedReg(_) => return None,
                    }
                }
                adapter.branch_params.insert((bi, 0), edge_vregs);
                adapter.inst_operands.push(term_ops);
                adapter.inst_clobbers.push(PRegSet::empty());
                adapter.is_ret.push(false);
                adapter.is_branch.push(true);
                inst_origins.push(InstOrigin::Term);
            }
            MachineTerminator::Branch {
                cond,
                then_edge,
                else_edge,
            } => {
                // First materialize any Imm64 edge args before the branch instruction.
                for (edge_idx, edge) in [then_edge, else_edge].iter().enumerate() {
                    let mut edge_vregs = Vec::with_capacity(edge.args.len());
                    for (ai, arg) in edge.args.iter().enumerate() {
                        match *arg {
                            MachineValue::Reg(r) => {
                                if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                                    edge_vregs.push(v);
                                } else {
                                    return None;
                                }
                            }
                            MachineValue::Imm64(imm) => {
                                let target_kind = block_param_vregs[edge.target.as_usize()]
                                    .get(ai)
                                    .map(|(_, _, k)| *k)
                                    .unwrap_or(RegValKind::Int);
                                let v = adapter.fresh(target_kind);
                                adapter.inst_operands.push(vec![Operand::reg_def(v)]);
                                adapter.inst_clobbers.push(PRegSet::empty());
                                adapter.is_ret.push(false);
                                adapter.is_branch.push(false);
                                inst_origins.push(InstOrigin::ImmEdgeArg {
                                    edge_idx,
                                    arg_idx: ai,
                                    imm,
                                    kind: target_kind,
                                });
                                edge_vregs.push(v);
                            }
                            MachineValue::ReservedReg(_) => return None,
                        }
                    }
                    adapter.branch_params.insert((bi, edge_idx), edge_vregs);
                }
                visit_branch_cond_dynamic_uses(cond, in_cfg, |r| {
                    if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                        term_ops.push(Operand::reg_use(v));
                    } else {
                        ok = false;
                    }
                });
                if !ok {
                    return None;
                }
                adapter.inst_operands.push(term_ops);
                adapter.inst_clobbers.push(PRegSet::empty());
                adapter.is_ret.push(false);
                adapter.is_branch.push(true);
                inst_origins.push(InstOrigin::Term);
            }
            MachineTerminator::JumpTable { index, entries, .. } => {
                for (edge_idx, edge) in entries.iter().enumerate() {
                    let mut edge_vregs = Vec::with_capacity(edge.args.len());
                    for (ai, arg) in edge.args.iter().enumerate() {
                        match *arg {
                            MachineValue::Reg(r) => {
                                if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                                    edge_vregs.push(v);
                                } else {
                                    return None;
                                }
                            }
                            MachineValue::Imm64(imm) => {
                                let target_kind = block_param_vregs[edge.target.as_usize()]
                                    .get(ai)
                                    .map(|(_, _, k)| *k)
                                    .unwrap_or(RegValKind::Int);
                                let v = adapter.fresh(target_kind);
                                adapter.inst_operands.push(vec![Operand::reg_def(v)]);
                                adapter.inst_clobbers.push(PRegSet::empty());
                                adapter.is_ret.push(false);
                                adapter.is_branch.push(false);
                                inst_origins.push(InstOrigin::ImmEdgeArg {
                                    edge_idx,
                                    arg_idx: ai,
                                    imm,
                                    kind: target_kind,
                                });
                                edge_vregs.push(v);
                            }
                            MachineValue::ReservedReg(_) => return None,
                        }
                    }
                    adapter.branch_params.insert((bi, edge_idx), edge_vregs);
                }
                if let MachineValue::Reg(r) = *index {
                    if is_dyn(r, in_cfg) {
                        if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                            term_ops.push(Operand::reg_use(v));
                        } else {
                            return None;
                        }
                    }
                }
                adapter.inst_operands.push(term_ops);
                adapter.inst_clobbers.push(PRegSet::empty());
                adapter.is_ret.push(false);
                adapter.is_branch.push(true);
                inst_origins.push(InstOrigin::Term);
            }
            MachineTerminator::ReturnScalar { value } => {
                visit_return_value_dynamic_uses(value, in_cfg, |r| {
                    if let Some((v, _)) = reg_map.get(r.0 as usize).copied().flatten() {
                        term_ops.push(Operand::reg_use(v));
                    } else {
                        ok = false;
                    }
                });
                if !ok {
                    return None;
                }
                adapter.inst_operands.push(term_ops);
                adapter.inst_clobbers.push(PRegSet::empty());
                adapter.is_ret.push(true);
                adapter.is_branch.push(false);
                inst_origins.push(InstOrigin::Term);
            }
            MachineTerminator::Return | MachineTerminator::Trap { .. } => {
                adapter.inst_operands.push(term_ops);
                adapter.inst_clobbers.push(PRegSet::empty());
                adapter.is_ret.push(true);
                adapter.is_branch.push(false);
                inst_origins.push(InstOrigin::Term);
            }
            _ => return None,
        }

        let end_inst = adapter.inst_operands.len();
        adapter.block_ranges[bi] = InstRange::new(Inst::new(start_inst), Inst::new(end_inst));
    }

    // Run regalloc2!
    let out = regalloc2::run(
        &adapter,
        &env,
        &RegallocOptions {
            algorithm,
            validate_ssa: true,
            verbose_log: false,
        },
    )
    .ok()?;

    #[cfg(debug_assertions)]
    {
        let mut checker = regalloc2::checker::Checker::new(&adapter, &env);
        checker.prepare(&out);
        checker.run().expect("invalid whole-function regalloc2 output");
    }

    // Check if spill edits can be materialized.
    if out.num_spillslots > 0 && matches!(run_cfg.spill_area, SpillArea::None) {
        return None;
    }

    // Materialize allocations and edits back into `MachineProgram`!
    let spill_base = match run_cfg.spill_area {
        SpillArea::NativeFrame { base_offset } => base_offset,
        SpillArea::None => 0,
    };

    // Determine the spill-slot storage kind for each spillslot from edits.
    let mut spill_slot_kinds: Vec<RegValKind> = vec![RegValKind::Int; out.num_spillslots];
    for &(_, ref edit) in &out.edits {
        let Edit::Move { from, to } = edit;
        if let (Some(preg), Some(slot)) = (from.as_reg(), to.as_stack()) {
            let kind = match preg.class() {
                RegClass::Int => RegValKind::Int,
                RegClass::Float => RegValKind::F64,
                RegClass::Vector => RegValKind::V128,
            };
            if let Some(s) = spill_slot_kinds.get_mut(slot.index()) {
                *s = kind;
            }
        } else if let (Some(slot), Some(preg)) = (from.as_stack(), to.as_reg()) {
            let kind = match preg.class() {
                RegClass::Int => RegValKind::Int,
                RegClass::Float => RegValKind::F64,
                RegClass::Vector => RegValKind::V128,
            };
            if let Some(s) = spill_slot_kinds.get_mut(slot.index()) {
                *s = kind;
            }
        }
    }

    let mut num_edits = 0usize;
    let mut num_reg_moves = 0usize;
    let mut num_spills = 0usize;
    let mut num_reloads = 0usize;

    // Collect block-param allocated regs for non-entry blocks (we clear MachineBlock.params
    // and edge args because regalloc2 has already inserted all block-edge parallel moves
    // as explicit Edits before each branch terminator!).
    // Wait: regalloc2 emits edge moves BEFORE the branch terminator! So the successor
    // block receives its values directly in the allocated PRegs/SpillSlots!
    // However, MachineIR's block_params metadata is still needed for entry block (native prologue)
    // and for fp_reg_init_widths / backend FP width tracking!
    // Let's preserve entry block params with their newly allocated regs, and for non-entry blocks
    // keep empty params (since regalloc2 materialized all edge moves before the branch!).
    // Wait: does arch/common/core.rs or backend need non-entry block.params for FP width?
    // Let's check: backend.begin_block(block) sets fp_reg widths from block.params!
    // So if a non-entry block receives an F32/F64 value in a register, keeping its
    // live-in FP params or setting them accurately is good, OR even better: for
    // non-entry blocks, since regalloc2 already placed all edge moves before the branch,
    // edge.args = [] and block.params = [] works cleanly for GP and V128; for F32/F64,
    // we track the FP width in `fp_reg_init_widths`!

    let mut new_blocks: Vec<Option<MachineBlock>> = vec![None; nblocks];
    let mut new_entry_params: Vec<MachineBlockParam> = Vec::new();
    let mut entry_param_spills: Vec<Option<u32>> = vec![None; entry_param_vregs.len()];

    for (bi, &orig_bi) in rpo_to_orig.iter().enumerate() {
        let orig_block = &program.blocks[orig_bi];
        let mut new_ops: Vec<MachineInst> = Vec::new();
        let mut new_term = orig_block.terminator.clone();

        for item in out.block_insts_and_edits(&adapter, Block::new(bi)) {
            match item {
                InstOrEdit::Edit(Edit::Move { from, to }) => {
                    if from == to {
                        continue;
                    }
                    num_edits += 1;
                    match (from.as_reg(), to.as_reg()) {
                        (Some(src_p), Some(dst_p)) => {
                            num_reg_moves += 1;
                            let src_m = preg_to_machine_reg(src_p, config);
                            let dst_m = preg_to_machine_reg(dst_p, config);
                            let ty = match dst_p.class() {
                                RegClass::Int => MachineStorageType::GpI64,
                                RegClass::Float => MachineStorageType::Fp64,
                                RegClass::Vector => MachineStorageType::V128,
                            };
                            new_ops.push(MachineInst {
                                kind: MachineInstKind::Move {
                                    owner: MachineRegOwner::LinearValue,
                                    ty,
                                    dst: dst_m,
                                    src: MachineValue::Reg(src_m),
                                },
                            });
                        }
                        (Some(src_p), None) => {
                            // Spill: reg -> stack slot
                            num_spills += 1;
                            let slot = to.as_stack()?;
                            let src_m = preg_to_machine_reg(src_p, config);
                            let offset = (spill_base + (slot.index() as u32) * 16) as i32;
                            emit_spill_inst(&mut new_ops, src_p.class(), src_m, offset);
                        }
                        (None, Some(dst_p)) => {
                            // Reload: stack slot -> reg
                            num_reloads += 1;
                            let slot = from.as_stack()?;
                            let dst_m = preg_to_machine_reg(dst_p, config);
                            let offset = (spill_base + (slot.index() as u32) * 16) as i32;
                            emit_reload_inst(&mut new_ops, dst_p.class(), dst_m, offset);
                        }
                        (None, None) => return None,
                    }
                }
                InstOrEdit::Inst(inst_id) => {
                    let allocs = out.inst_allocs(inst_id);
                    match inst_origins[inst_id.index()] {
                        InstOrigin::EntryDef => {
                            for (pi, &(_, _, _kind)) in entry_param_vregs.iter().enumerate() {
                                let alloc = allocs[pi];
                                if let Some(p) = alloc.as_reg() {
                                    let mreg = preg_to_machine_reg(p, config);
                                    let orig_p = orig_block.params[pi];
                                    new_entry_params.push(MachineBlockParam {
                                        reg: mreg,
                                        ty: orig_p.ty,
                                        owner: orig_p.owner,
                                    });
                                } else if let Some(slot) = alloc.as_stack() {
                                    let off = spill_base + (slot.index() as u32) * 16;
                                    entry_param_spills[pi] = Some(off);
                                } else {
                                    return None;
                                }
                            }
                        }
                        InstOrigin::RealOp(op_idx) => {
                            let mut op = orig_block.ops[op_idx].clone();
                            let mut cursor = 0usize;
                            rewrite_dynamic_uses(&mut op.kind, in_cfg, |r| {
                                if let Some(p) = allocs[cursor].as_reg() {
                                    *r = preg_to_machine_reg(p, config);
                                }
                                cursor += 1;
                            });
                            rewrite_dynamic_defs(&mut op.kind, in_cfg, |r| {
                                if let Some(p) = allocs[cursor].as_reg() {
                                    *r = preg_to_machine_reg(p, config);
                                }
                                cursor += 1;
                            });
                            new_ops.push(op);
                        }
                        InstOrigin::ImmEdgeArg { imm, kind, .. } => {
                            let p = allocs[0].as_reg()?;
                            let dst = preg_to_machine_reg(p, config);
                            match kind {
                                RegValKind::Int => {
                                    new_ops.push(MachineInst {
                                        kind: MachineInstKind::Move {
                                            owner: MachineRegOwner::LinearValue,
                                            ty: MachineStorageType::GpI64,
                                            dst,
                                            src: MachineValue::Imm64(imm),
                                        },
                                    });
                                }
                                RegValKind::F32 => {
                                    new_ops.push(MachineInst {
                                        kind: MachineInstKind::FloatConst {
                                            width: crate::machine::machine_ir::MachineFloatWidth::F32,
                                            dst,
                                            bits: imm,
                                        },
                                    });
                                }
                                RegValKind::F64 => {
                                    new_ops.push(MachineInst {
                                        kind: MachineInstKind::FloatConst {
                                            width: crate::machine::machine_ir::MachineFloatWidth::F64,
                                            dst,
                                            bits: imm,
                                        },
                                    });
                                }
                                RegValKind::V128 => {
                                    return None;
                                }
                            }
                        }
                        InstOrigin::Term => {
                            let mut cursor = 0usize;
                            match &mut new_term {
                                MachineTerminator::Jump(edge) => {
                                    edge.args.clear();
                                }
                                MachineTerminator::Branch {
                                    cond,
                                    then_edge,
                                    else_edge,
                                } => {
                                    rewrite_branch_cond_dynamic_uses(cond, in_cfg, |r| {
                                        if let Some(p) = allocs[cursor].as_reg() {
                                            *r = preg_to_machine_reg(p, config);
                                        }
                                        cursor += 1;
                                    });
                                    then_edge.args.clear();
                                    else_edge.args.clear();
                                }
                                MachineTerminator::JumpTable { index, entries, .. } => {
                                    if let MachineValue::Reg(r) = index {
                                        if is_dyn(*r, in_cfg) {
                                            if let Some(p) = allocs[0].as_reg() {
                                                *r = preg_to_machine_reg(p, config);
                                            }
                                        }
                                    }
                                    for edge in entries.iter_mut() {
                                        edge.args.clear();
                                    }
                                }
                                MachineTerminator::ReturnScalar { value } => {
                                    rewrite_return_value_dynamic_uses(value, in_cfg, |r| {
                                        if let Some(p) = allocs[cursor].as_reg() {
                                            *r = preg_to_machine_reg(p, config);
                                        }
                                        cursor += 1;
                                    });
                                }
                                MachineTerminator::Return | MachineTerminator::Trap { .. } => {}
                                _ => return None,
                            }
                        }
                    }
                }
            }
        }

        new_blocks[orig_bi] = Some(MachineBlock {
            id: orig_block.id,
            params: if bi == 0 {
                core::mem::take(&mut new_entry_params)
            } else {
                Vec::new()
            },
            ops: new_ops,
            terminator: new_term,
        });
    }

    // Ensure FP init widths cover any float regs used across blocks so backend float tracking
    // never misses a width on block entry.
    let fp_count = usize::from(config.fp_dynamic_budget);
    if has_float && program.fp_reg_init_widths.len() != fp_count {
        program.fp_reg_init_widths = vec![None; fp_count];
    }
    if has_float {
        // Default any unassigned FP bank width to F64 (overwritten by any F32 def).
        for w in &mut program.fp_reg_init_widths {
            if w.is_none() {
                *w = Some(crate::machine::machine_ir::MachineFloatWidth::F64);
            }
        }
    }

    program.blocks = new_blocks.into_iter().map(|b| b.unwrap()).collect();

    let mut num_int = 0usize;
    let mut num_float = 0usize;
    let mut num_vec = 0usize;
    for k in &adapter.vreg_kinds {
        match k.reg_class() {
            RegClass::Int => num_int += 1,
            RegClass::Float => num_float += 1,
            RegClass::Vector => num_vec += 1,
        }
    }

    let spill_frame_bytes = ((out.num_spillslots as u32) * 16 + 15) & !15;

    Some(RegallocOutcome {
        record: FunctionRegallocRecord {
            allocator: Some(config.optimization_level.requested_allocator()),
            used_regalloc2: true,
            whole_function: true,
            num_blocks: nblocks,
            num_insts: adapter.inst_operands.len(),
            num_vregs: adapter.vreg_kinds.len(),
            num_int_vregs: num_int,
            num_float_vregs: num_float,
            num_vector_vregs: num_vec,
            num_spillslots: out.num_spillslots,
            num_edits,
            num_reg_moves,
            num_spills,
            num_reloads,
            num_call_sites: call_sites,
        },
        spill_frame_bytes,
        entry_param_spills,
    })
}

fn emit_spill_inst(ops: &mut Vec<MachineInst>, class: RegClass, src: MachineReg, offset: i32) {
    let addr = MachineAddr {
        base: MACHINE_FP_REG,
        offset,
    };
    match class {
        RegClass::Int => ops.push(MachineInst {
            kind: MachineInstKind::Store {
                ty: MachineStorageType::GpI64,
                addr,
                width: MachineMemWidth::U64,
                src: MachineValue::Reg(src),
            },
        }),
        RegClass::Float => ops.push(MachineInst {
            kind: MachineInstKind::Store {
                ty: MachineStorageType::Fp64,
                addr,
                width: MachineMemWidth::U64,
                src: MachineValue::Reg(src),
            },
        }),
        RegClass::Vector => ops.push(MachineInst {
            kind: MachineInstKind::SimdStore {
                opcode: OpcodeFD::V128_STORE as u32,
                addr,
                src: MachineValue::Reg(src),
            },
        }),
    }
}

fn emit_reload_inst(ops: &mut Vec<MachineInst>, class: RegClass, dst: MachineReg, offset: i32) {
    let addr = MachineAddr {
        base: MACHINE_FP_REG,
        offset,
    };
    match class {
        RegClass::Int => ops.push(MachineInst {
            kind: MachineInstKind::Load {
                owner: MachineRegOwner::LinearValue,
                ty: MachineStorageType::GpI64,
                dst,
                addr,
                width: MachineMemWidth::U64,
                extension: MachineLoadExtension::None,
            },
        }),
        RegClass::Float => ops.push(MachineInst {
            kind: MachineInstKind::Load {
                owner: MachineRegOwner::LinearValue,
                ty: MachineStorageType::Fp64,
                dst,
                addr,
                width: MachineMemWidth::U64,
                extension: MachineLoadExtension::None,
            },
        }),
        RegClass::Vector => ops.push(MachineInst {
            kind: MachineInstKind::SimdLoad {
                opcode: OpcodeFD::V128_LOAD as u32,
                dst,
                addr,
            },
        }),
    }
}

/// Fallback per-block region regalloc2 (still uses real Fastalloc/Ion, supports Int + Float + Vector).
fn allocate_per_block_regions(
    program: &mut MachineProgram,
    config: BackendConfig,
    run_cfg: RegallocRunConfig,
    algorithm: Algorithm,
) -> RegallocOutcome {
    let mut record = FunctionRegallocRecord {
        allocator: Some(config.optimization_level.requested_allocator()),
        used_regalloc2: false,
        num_blocks: program.blocks.len(),
        ..FunctionRegallocRecord::default()
    };

    for block in &mut program.blocks {
        let mut start = 0usize;
        while start < block.ops.len() {
            if !is_region_eligible(&block.ops[start], config) {
                start += 1;
                continue;
            }
            let end = start
                + block.ops[start..]
                    .iter()
                    .take(128)
                    .take_while(|op| is_region_eligible(op, config))
                    .count();
            if end - start >= 2 {
                if let Some((new_ops, sub_rec)) =
                    allocate_straight_line_region(&block.ops[start..end], config, run_cfg, algorithm)
                {
                    record.used_regalloc2 = true;
                    record.num_insts += sub_rec.num_insts;
                    record.num_vregs += sub_rec.num_vregs;
                    record.num_int_vregs += sub_rec.num_int_vregs;
                    record.num_float_vregs += sub_rec.num_float_vregs;
                    record.num_vector_vregs += sub_rec.num_vector_vregs;
                    record.num_edits += sub_rec.num_edits;
                    record.num_reg_moves += sub_rec.num_reg_moves;
                    let len = new_ops.len();
                    block.ops.splice(start..end, new_ops);
                    start += len;
                    continue;
                }
            }
            start = end;
        }
    }

    RegallocOutcome {
        record,
        spill_frame_bytes: 0,
        entry_param_spills: Vec::new(),
    }
}

fn is_region_eligible(inst: &MachineInst, config: BackendConfig) -> bool {
    if !is_rewritable_inst(&inst.kind) || is_call_inst(&inst.kind) {
        return false;
    }
    let mut ok = true;
    visit_dynamic_uses(&inst.kind, config, |r| {
        if r.0 >= config.total_reg_count() || r.0 < MACHINE_FIXED_REG_COUNT {
            ok = false;
        }
    });
    inst.kind.for_each_defined_reg(|r| {
        if r.0 < MACHINE_FIXED_REG_COUNT || r.0 >= config.total_reg_count() {
            ok = false;
        }
    });
    ok
}

fn allocate_straight_line_region(
    ops: &[MachineInst],
    config: BackendConfig,
    run_cfg: RegallocRunConfig,
    algorithm: Algorithm,
) -> Option<(Vec<MachineInst>, FunctionRegallocRecord)> {
    let mut has_float = false;
    let mut has_vector = false;
    for op in ops {
        op.kind.for_each_defined_reg(|r| {
            if is_fp_reg(r, config) {
                match inst_def_kind(&op.kind, r, config) {
                    RegValKind::F32 | RegValKind::F64 => has_float = true,
                    RegValKind::V128 => has_vector = true,
                    RegValKind::Int => {}
                }
            }
        });
    }
    let (full_env, _) = build_machine_env(config, run_cfg, has_float, has_vector);
    let mut env = MachineEnv {
        preferred_regs_by_class: [PRegSet::empty(); 3],
        non_preferred_regs_by_class: [PRegSet::empty(); 3],
        scratch_by_class: [None; 3],
        fixed_stack_slots: Vec::new(),
    };
    let total_regs = config.total_reg_count() as usize;
    let mut lanes: Vec<Option<(VReg, RegValKind)>> = vec![None; total_regs];
    let mut adapter = MachineRegallocAdapter {
        num_blocks: 1,
        entry: Block::new(0),
        block_ranges: vec![InstRange::new(Inst::new(0), Inst::new(ops.len() + 2))],
        block_succs: vec![Vec::new()],
        block_preds: vec![Vec::new()],
        block_params: vec![Vec::new()],
        inst_operands: Vec::with_capacity(ops.len() + 2),
        inst_clobbers: vec![PRegSet::empty(); ops.len() + 2],
        is_ret: vec![false; ops.len() + 2],
        is_branch: vec![false; ops.len() + 2],
        branch_params: BTreeMap::new(),
        vreg_kinds: Vec::new(),
    };
    adapter.is_ret[ops.len() + 1] = true;

    let mut entry_ops = Vec::new();
    let mut body_ops: Vec<Vec<Operand>> = Vec::with_capacity(ops.len());

    for op in ops {
        let mut operands = Vec::new();
        let mut ok = true;
        visit_dynamic_uses(&op.kind, config, |mreg| {
            let idx = mreg.0 as usize;
            let (v, _) = *lanes[idx].get_or_insert_with(|| {
                let kind = if is_fp_reg(mreg, config) {
                    if has_vector && !has_float {
                        RegValKind::V128
                    } else {
                        RegValKind::F64
                    }
                } else {
                    RegValKind::Int
                };
                let v = adapter.fresh(kind);
                if let Some(p) = machine_reg_to_preg(mreg, kind.reg_class(), config) {
                    entry_ops.push(Operand::reg_fixed_def(v, p));
                } else {
                    ok = false;
                }
                (v, kind)
            });
            operands.push(Operand::reg_use(v));
        });
        if !ok {
            return None;
        }
        op.kind.for_each_defined_reg(|mreg| {
            if mreg.0 >= MACHINE_FIXED_REG_COUNT && mreg.0 < config.total_reg_count() {
                let kind = inst_def_kind(&op.kind, mreg, config);
                let v = adapter.fresh(kind);
                lanes[mreg.0 as usize] = Some((v, kind));
                operands.push(Operand::reg_def(v));
            }
        });
        body_ops.push(operands);
    }

    let mut exit_ops = Vec::new();
    for (idx, lane) in lanes.iter().enumerate() {
        if let Some((v, kind)) = *lane {
            let mreg = MachineReg(idx as u16);
            let p = machine_reg_to_preg(mreg, kind.reg_class(), config)?;
            let cls = kind.reg_class() as usize;
            if full_env.preferred_regs_by_class[cls].contains(p) {
                env.preferred_regs_by_class[cls] = env.preferred_regs_by_class[cls].with(p);
            } else if full_env.non_preferred_regs_by_class[cls].contains(p) {
                env.non_preferred_regs_by_class[cls] = env.non_preferred_regs_by_class[cls].with(p);
            } else {
                return None;
            }
            exit_ops.push(Operand::reg_fixed_use(v, p));
        }
    }

    adapter.inst_operands.push(entry_ops);
    adapter.inst_operands.extend(body_ops);
    adapter.inst_operands.push(exit_ops);

    let out = regalloc2::run(
        &adapter,
        &env,
        &RegallocOptions {
            algorithm,
            validate_ssa: true,
            verbose_log: false,
        },
    )
    .ok()?;

    if out.num_spillslots > 0 {
        return None;
    }

    let mut result = Vec::with_capacity(ops.len());
    let mut num_edits = 0usize;
    let mut num_reg_moves = 0usize;

    for item in out.block_insts_and_edits(&adapter, Block::new(0)) {
        match item {
            InstOrEdit::Edit(Edit::Move { from, to }) => {
                if from != to {
                    num_edits += 1;
                    num_reg_moves += 1;
                    let src_p = from.as_reg()?;
                    let dst_p = to.as_reg()?;
                    let ty = match dst_p.class() {
                        RegClass::Int => MachineStorageType::GpI64,
                        RegClass::Float => MachineStorageType::Fp64,
                        RegClass::Vector => MachineStorageType::V128,
                    };
                    result.push(MachineInst {
                        kind: MachineInstKind::Move {
                            owner: MachineRegOwner::LinearValue,
                            ty,
                            dst: preg_to_machine_reg(dst_p, config),
                            src: MachineValue::Reg(preg_to_machine_reg(src_p, config)),
                        },
                    });
                }
            }
            InstOrEdit::Inst(i) if i.index() > 0 && i.index() <= ops.len() => {
                let mut op = ops[i.index() - 1].clone();
                let allocs = out.inst_allocs(i);
                let mut cursor = 0usize;
                rewrite_dynamic_uses(&mut op.kind, config, |r| {
                    if let Some(p) = allocs[cursor].as_reg() {
                        *r = preg_to_machine_reg(p, config);
                    }
                    cursor += 1;
                });
                rewrite_dynamic_defs(&mut op.kind, config, |r| {
                    if let Some(p) = allocs[cursor].as_reg() {
                        *r = preg_to_machine_reg(p, config);
                    }
                    cursor += 1;
                });
                result.push(op);
            }
            _ => {}
        }
    }

    let mut num_int = 0;
    let mut num_float = 0;
    let mut num_vec = 0;
    for k in &adapter.vreg_kinds {
        match k.reg_class() {
            RegClass::Int => num_int += 1,
            RegClass::Float => num_float += 1,
            RegClass::Vector => num_vec += 1,
        }
    }

    Some((
        result,
        FunctionRegallocRecord {
            allocator: Some(config.optimization_level.requested_allocator()),
            used_regalloc2: true,
            whole_function: false,
            num_blocks: 1,
            num_insts: ops.len(),
            num_vregs: adapter.vreg_kinds.len(),
            num_int_vregs: num_int,
            num_float_vregs: num_float,
            num_vector_vregs: num_vec,
            num_spillslots: 0,
            num_edits,
            num_reg_moves,
            num_spills: 0,
            num_reloads: 0,
            num_call_sites: 0,
        },
    ))
}

fn is_dyn(r: MachineReg, config: BackendConfig) -> bool {
    r.0 >= MACHINE_FIXED_REG_COUNT && r.0 < config.total_reg_count()
}

fn is_rewritable_inst(kind: &MachineInstKind) -> bool {
    matches!(
        kind,
        MachineInstKind::Move { .. }
            | MachineInstKind::FloatConst { .. }
            | MachineInstKind::V128Const { .. }
            | MachineInstKind::V128FromRaw { .. }
            | MachineInstKind::V128ToRaw { .. }
            | MachineInstKind::Load { .. }
            | MachineInstKind::Store { .. }
            | MachineInstKind::IndexedLoad { .. }
            | MachineInstKind::IndexedStore { .. }
            | MachineInstKind::IntUnary { .. }
            | MachineInstKind::IntBinary { .. }
            | MachineInstKind::IntCompare { .. }
            | MachineInstKind::BitfieldExtractU { .. }
            | MachineInstKind::IntBinaryShifted { .. }
            | MachineInstKind::TestBits { .. }
            | MachineInstKind::FloatUnary { .. }
            | MachineInstKind::FloatBinary { .. }
            | MachineInstKind::FloatCompare { .. }
            | MachineInstKind::SimdUnary { .. }
            | MachineInstKind::SimdBinary { .. }
            | MachineInstKind::SimdTernary { .. }
            | MachineInstKind::SimdShift { .. }
            | MachineInstKind::SimdExtractLane { .. }
            | MachineInstKind::SimdReplaceLane { .. }
            | MachineInstKind::SimdShuffle { .. }
            | MachineInstKind::SimdLoad { .. }
            | MachineInstKind::SimdStore { .. }
            | MachineInstKind::SimdLoadLane { .. }
            | MachineInstKind::SimdStoreLane { .. }
            | MachineInstKind::Convert { .. }
            | MachineInstKind::Select { .. }
            | MachineInstKind::TrapIf { .. }
            | MachineInstKind::NativeFrameAddr { .. }
            | MachineInstKind::NativeExternGlobalAddr { .. }
            | MachineInstKind::NativeMemcpy { .. }
            | MachineInstKind::NativeCallC { .. }
    )
}

fn visit_dynamic_uses(kind: &MachineInstKind, config: BackendConfig, mut f: impl FnMut(MachineReg)) {
    helpers::visit_source_values(kind, |v| {
        if let MachineValue::Reg(r) = *v {
            if is_dyn(r, config) {
                f(r);
            }
        }
    });
}

fn rewrite_val_dyn(v: &mut MachineValue, config: BackendConfig, f: &mut impl FnMut(&mut MachineReg)) {
    if let MachineValue::Reg(r) = v {
        if is_dyn(*r, config) {
            f(r);
        }
    }
}

fn rewrite_reg_dyn(r: &mut MachineReg, config: BackendConfig, f: &mut impl FnMut(&mut MachineReg)) {
    if is_dyn(*r, config) {
        f(r);
    }
}

fn rewrite_dynamic_uses(
    kind: &mut MachineInstKind,
    config: BackendConfig,
    mut f: impl FnMut(&mut MachineReg),
) {
    match kind {
        MachineInstKind::Move { src, .. }
        | MachineInstKind::V128FromRaw { raw: src, .. }
        | MachineInstKind::V128ToRaw { src, .. }
        | MachineInstKind::IntUnary { src, .. }
        | MachineInstKind::FloatUnary { src, .. }
        | MachineInstKind::Convert { src, .. }
        | MachineInstKind::SimdUnary { src, .. }
        | MachineInstKind::SimdExtractLane { src, .. } => rewrite_val_dyn(src, config, &mut f),
        MachineInstKind::FloatConst { .. }
        | MachineInstKind::V128Const { .. }
        | MachineInstKind::NativeFrameAddr { .. }
        | MachineInstKind::NativeExternGlobalAddr { .. } => {}
        MachineInstKind::Load { addr, .. } | MachineInstKind::SimdLoad { addr, .. } => {
            rewrite_reg_dyn(&mut addr.base, config, &mut f);
        }
        MachineInstKind::Store { addr, src, .. }
        | MachineInstKind::SimdStore { addr, src, .. } => {
            rewrite_reg_dyn(&mut addr.base, config, &mut f);
            rewrite_val_dyn(src, config, &mut f);
        }
        MachineInstKind::SimdLoadLane { addr, vector, .. }
        | MachineInstKind::SimdStoreLane { addr, vector, .. } => {
            rewrite_reg_dyn(&mut addr.base, config, &mut f);
            rewrite_val_dyn(vector, config, &mut f);
        }
        MachineInstKind::IndexedLoad { base, index, .. } => {
            rewrite_reg_dyn(base, config, &mut f);
            rewrite_reg_dyn(index, config, &mut f);
        }
        MachineInstKind::IndexedStore {
            base, index, src, ..
        } => {
            rewrite_reg_dyn(base, config, &mut f);
            rewrite_reg_dyn(index, config, &mut f);
            rewrite_val_dyn(src, config, &mut f);
        }
        MachineInstKind::IntBinary { lhs, rhs, .. }
        | MachineInstKind::IntCompare { lhs, rhs, .. }
        | MachineInstKind::FloatBinary { lhs, rhs, .. }
        | MachineInstKind::FloatCompare { lhs, rhs, .. }
        | MachineInstKind::SimdBinary { lhs, rhs, .. }
        | MachineInstKind::SimdShuffle { lhs, rhs, .. } => {
            rewrite_val_dyn(lhs, config, &mut f);
            rewrite_val_dyn(rhs, config, &mut f);
        }
        MachineInstKind::SimdTernary { a, b, c, .. } => {
            rewrite_val_dyn(a, config, &mut f);
            rewrite_val_dyn(b, config, &mut f);
            rewrite_val_dyn(c, config, &mut f);
        }
        MachineInstKind::SimdShift { vector, shift, .. } => {
            rewrite_val_dyn(vector, config, &mut f);
            rewrite_val_dyn(shift, config, &mut f);
        }
        MachineInstKind::SimdReplaceLane { vector, scalar, .. } => {
            rewrite_val_dyn(vector, config, &mut f);
            rewrite_val_dyn(scalar, config, &mut f);
        }
        MachineInstKind::BitfieldExtractU { src, .. } => {
            rewrite_reg_dyn(src, config, &mut f);
        }
        MachineInstKind::IntBinaryShifted { lhs, rhs, .. } => {
            rewrite_reg_dyn(lhs, config, &mut f);
            rewrite_reg_dyn(rhs, config, &mut f);
        }
        MachineInstKind::TestBits { src, mask, .. } => {
            rewrite_reg_dyn(src, config, &mut f);
            rewrite_val_dyn(mask, config, &mut f);
        }
        MachineInstKind::Select {
            on_true,
            on_false,
            cond,
            ..
        } => {
            rewrite_val_dyn(on_true, config, &mut f);
            rewrite_val_dyn(on_false, config, &mut f);
            rewrite_val_dyn(cond, config, &mut f);
        }
        MachineInstKind::TrapIf { cond, .. } => {
            rewrite_branch_cond_dynamic_uses(cond, config, f);
        }
        MachineInstKind::NativeMemcpy {
            dst_ptr, src_ptr, ..
        } => {
            rewrite_val_dyn(dst_ptr, config, &mut f);
            rewrite_val_dyn(src_ptr, config, &mut f);
        }
        MachineInstKind::NativeCallC {
            target,
            args,
            sret_dst,
            ..
        } => {
            if let crate::machine::machine_ir::NativeCallCTarget::Indirect(ptr) = target {
                rewrite_val_dyn(ptr, config, &mut f);
            }
            if let Some(sret) = sret_dst {
                rewrite_val_dyn(sret, config, &mut f);
            }
            for (arg, _) in args {
                if let crate::machine::machine_ir::NativeCallCArg::Value(v) = arg {
                    rewrite_val_dyn(v, config, &mut f);
                }
            }
        }
        _ => {}
    }
}

fn rewrite_dynamic_defs(
    kind: &mut MachineInstKind,
    config: BackendConfig,
    mut f: impl FnMut(&mut MachineReg),
) {
    match kind {
        MachineInstKind::Move { dst, .. }
        | MachineInstKind::FloatConst { dst, .. }
        | MachineInstKind::V128Const { dst, .. }
        | MachineInstKind::V128FromRaw { dst, .. }
        | MachineInstKind::V128ToRaw { dst, .. }
        | MachineInstKind::Load { dst, .. }
        | MachineInstKind::IndexedLoad { dst, .. }
        | MachineInstKind::IntUnary { dst, .. }
        | MachineInstKind::IntBinary { dst, .. }
        | MachineInstKind::IntCompare { dst, .. }
        | MachineInstKind::BitfieldExtractU { dst, .. }
        | MachineInstKind::IntBinaryShifted { dst, .. }
        | MachineInstKind::TestBits { dst, .. }
        | MachineInstKind::FloatUnary { dst, .. }
        | MachineInstKind::FloatBinary { dst, .. }
        | MachineInstKind::FloatCompare { dst, .. }
        | MachineInstKind::SimdUnary { dst, .. }
        | MachineInstKind::SimdBinary { dst, .. }
        | MachineInstKind::SimdTernary { dst, .. }
        | MachineInstKind::SimdShift { dst, .. }
        | MachineInstKind::SimdExtractLane { dst, .. }
        | MachineInstKind::SimdReplaceLane { dst, .. }
        | MachineInstKind::SimdShuffle { dst, .. }
        | MachineInstKind::SimdLoad { dst, .. }
        | MachineInstKind::SimdLoadLane { dst, .. }
        | MachineInstKind::Convert { dst, .. }
        | MachineInstKind::Select { dst, .. }
        | MachineInstKind::NativeFrameAddr { dst, .. }
        | MachineInstKind::NativeExternGlobalAddr { dst, .. } => {
            rewrite_reg_dyn(dst, config, &mut f);
        }
        MachineInstKind::NativeCallC { result, .. } => {
            if let Some((dst, _)) = result {
                rewrite_reg_dyn(dst, config, &mut f);
            }
        }
        _ => {}
    }
}

fn visit_branch_cond_dynamic_uses(
    cond: &MachineBranchCond,
    config: BackendConfig,
    mut f: impl FnMut(MachineReg),
) {
    match cond {
        MachineBranchCond::Value(v) => {
            if let MachineValue::Reg(r) = *v {
                if is_dyn(r, config) {
                    f(r);
                }
            }
        }
        MachineBranchCond::IntCompare { lhs, rhs, .. } => {
            for v in [lhs, rhs] {
                if let MachineValue::Reg(r) = *v {
                    if is_dyn(r, config) {
                        f(r);
                    }
                }
            }
        }
        MachineBranchCond::TestBits { src, mask, .. } => {
            for v in [src, mask] {
                if let MachineValue::Reg(r) = *v {
                    if is_dyn(r, config) {
                        f(r);
                    }
                }
            }
        }
    }
}

fn rewrite_branch_cond_dynamic_uses(
    cond: &mut MachineBranchCond,
    config: BackendConfig,
    mut f: impl FnMut(&mut MachineReg),
) {
    match cond {
        MachineBranchCond::Value(v) => rewrite_val_dyn(v, config, &mut f),
        MachineBranchCond::IntCompare { lhs, rhs, .. } => {
            rewrite_val_dyn(lhs, config, &mut f);
            rewrite_val_dyn(rhs, config, &mut f);
        }
        MachineBranchCond::TestBits { src, mask, .. } => {
            rewrite_val_dyn(src, config, &mut f);
            rewrite_val_dyn(mask, config, &mut f);
        }
    }
}

fn visit_return_value_dynamic_uses(
    val: &MachineReturnValue,
    config: BackendConfig,
    mut f: impl FnMut(MachineReg),
) {
    match val {
        MachineReturnValue::ScalarGp { src, .. } | MachineReturnValue::ScalarFp { src, .. } => {
            if let MachineResultSrc::Reg(r) = *src {
                if is_dyn(r, config) {
                    f(r);
                }
            }
        }
        MachineReturnValue::ScalarGpPair { lo, hi } => {
            for s in [lo, hi] {
                if let MachineResultSrc::Reg(r) = *s {
                    if is_dyn(r, config) {
                        f(r);
                    }
                }
            }
        }
    }
}

fn rewrite_return_value_dynamic_uses(
    val: &mut MachineReturnValue,
    config: BackendConfig,
    mut f: impl FnMut(&mut MachineReg),
) {
    match val {
        MachineReturnValue::ScalarGp { src, .. } | MachineReturnValue::ScalarFp { src, .. } => {
            if let MachineResultSrc::Reg(r) = src {
                if is_dyn(*r, config) {
                    f(r);
                }
            }
        }
        MachineReturnValue::ScalarGpPair { lo, hi } => {
            for s in [lo, hi] {
                if let MachineResultSrc::Reg(r) = s {
                    if is_dyn(*r, config) {
                        f(r);
                    }
                }
            }
        }
    }
}
