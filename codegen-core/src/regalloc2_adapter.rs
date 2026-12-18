//! Straight-line SSA regions. Clients keep ownership of frame and ABI boundaries.
use crate::{OptimizationLevel, RegisterAllocator};
use alloc::{vec, vec::Vec};
use regalloc2::*;

pub use regalloc2::{
    Allocation, Block, Edit, Inst, InstOrEdit, Operand, Output, PReg, PRegSet, RegClass, VReg,
};
#[derive(Default)]
pub struct Region {
    pub instructions: Vec<Vec<Operand>>,
    pub count: usize,
    pub call: Option<(usize, PRegSet)>,
}
impl Function for Region {
    fn num_insts(&self) -> usize {
        self.instructions.len()
    }
    fn num_blocks(&self) -> usize {
        1
    }
    fn entry_block(&self) -> Block {
        Block::new(0)
    }
    fn block_insns(&self, _: Block) -> InstRange {
        InstRange::new(Inst::new(0), Inst::new(self.num_insts()))
    }
    fn block_succs(&self, _: Block) -> &[Block] {
        &[]
    }
    fn block_preds(&self, _: Block) -> &[Block] {
        &[]
    }
    fn block_params(&self, _: Block) -> &[VReg] {
        &[]
    }
    fn is_ret(&self, i: Inst) -> bool {
        i.index() + 1 == self.num_insts()
    }
    fn is_branch(&self, _: Inst) -> bool {
        false
    }
    fn branch_blockparams(&self, _: Block, _: Inst, _: usize) -> &[VReg] {
        &[]
    }
    fn inst_operands(&self, i: Inst) -> &[Operand] {
        &self.instructions[i.index()]
    }
    fn inst_clobbers(&self, i: Inst) -> PRegSet {
        self.call
            .filter(|c| c.0 == i.index())
            .map(|c| c.1)
            .unwrap_or_default()
    }
    fn num_vregs(&self) -> usize {
        self.count
    }
    fn spillslot_size(&self, _: RegClass) -> usize {
        1
    } // each native slot is 16 bytes
}
impl Region {
    pub fn fresh(&mut self, class: RegClass) -> VReg {
        let v = VReg::new(self.count, class);
        self.count += 1;
        v
    }
    pub fn allocate(&self, level: OptimizationLevel, regs: &[PReg]) -> Option<Output> {
        let algorithm = match level.requested_allocator() {
            RegisterAllocator::Legacy => return None,
            RegisterAllocator::Fastalloc => Algorithm::Fastalloc,
            RegisterAllocator::Ion => Algorithm::Ion,
        };
        let mut env = MachineEnv {
            preferred_regs_by_class: [PRegSet::empty(); 3],
            non_preferred_regs_by_class: [PRegSet::empty(); 3],
            scratch_by_class: [None; 3],
            fixed_stack_slots: vec![],
        };
        for &r in regs {
            let set = &mut env.preferred_regs_by_class[r.class() as usize];
            *set = set.with(r);
        }
        let out = run(
            self,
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
            let mut checker = checker::Checker::new(self, &env);
            checker.prepare(&out);
            checker.run().expect("invalid regional allocation");
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OptimizationLevel::*;
    #[test]
    fn regalloc_call_clobber_and_swap() {
        for level in [O1, O2, O3] {
            for class in [RegClass::Int, RegClass::Float] {
                let mut f = Region::default();
                let a = f.fresh(class);
                let b = f.fresh(class);
                let x = PReg::new(0, class);
                let y = PReg::new(1, class);
                f.instructions = vec![
                    vec![Operand::reg_fixed_def(a, x), Operand::reg_fixed_def(b, y)],
                    vec![Operand::reg_fixed_use(a, y), Operand::reg_fixed_use(b, x)],
                    vec![],
                    vec![Operand::reg_fixed_use(a, x), Operand::reg_fixed_use(b, y)],
                ];
                f.call = Some((2, PRegSet::empty().with(x).with(y)));
                assert!(f.allocate(O0, &[x, y]).is_none());
                let out = f.allocate(level, &[x, y]).unwrap();
                assert!(out.num_spillslots >= 2);
                let mut state = [0usize; 32];
                state[0] = 10;
                state[1] = 20;
                let index = |a: Allocation| {
                    a.as_reg()
                        .map(|r| r.hw_enc())
                        .unwrap_or_else(|| 2 + a.as_stack().unwrap().index())
                };
                for item in out.block_insts_and_edits(&f, Block::new(0)) {
                    match item {
                        InstOrEdit::Edit(Edit::Move { from, to }) => {
                            state[index(*to)] = state[index(*from)]
                        }
                        InstOrEdit::Inst(i) => match i.index() {
                            1 => assert_eq!(state[..2], [20, 10]),
                            2 => state[..2].fill(0),
                            3 => assert_eq!(state[..2], [10, 20]),
                            _ => {}
                        },
                    }
                }
            }
        }
    }
}
