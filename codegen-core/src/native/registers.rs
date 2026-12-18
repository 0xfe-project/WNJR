//! Allocate staged scalar and vector arguments. Restore SP before the call
//! so stack arguments and stack alignment remain those of the classified ABI.
use super::*;
use crate::regalloc2_adapter::*;
use alloc::vec::Vec;
impl Emitter<'_> {
    pub(super) fn register_args(&mut self, plan: &Plan, slots: &[u32], frame: u32) -> Result<bool> {
        let mut region = Region::default();
        let mut uses = Vec::new();
        let mut loads = Vec::new();
        let mut regs = Vec::new();
        for (a, &s) in plan.args.iter().zip(slots) {
            for &p in &a.pieces {
                let (r, class, n) = match p.place {
                    Place::Gp(i) => (
                        if self.arm {
                            i
                        } else {
                            [7, 6, 2, 1, 8, 9][i as usize]
                        },
                        RegClass::Int,
                        8,
                    ),
                    Place::Fp(i) => (i, RegClass::Float, p.bytes.next_power_of_two().max(4)),
                    Place::Stack(_) => continue,
                    _ => return Ok(false),
                };
                let pr = PReg::new(r as usize, class);
                regs.push(pr);
                let v = region.fresh(class);
                region.instructions.push(alloc::vec![Operand::reg_def(v)]);
                uses.push(Operand::reg_fixed_use(v, pr));
                loads.push((s + p.offset, n));
            }
        }
        if regs.is_empty() {
            return Ok(false);
        }
        region.call = Some((loads.len(), regs.iter().copied().collect()));
        region.instructions.push(uses);
        region.instructions.push(Vec::new());
        let out = region
            .allocate(self.level, &regs)
            .ok_or(bad("cannot allocate native arguments"))?;
        let extra = out.num_spillslots as u32 * 16;
        if extra + frame > 1024 * 1024 {
            return Err(bad("native spills exceed frame limit"));
        }
        for (a, &s) in plan.args.iter().zip(slots) {
            for &p in &a.pieces {
                if matches!(p.place, Place::Stack(_)) {
                    self.transfer(p, s, true)
                }
            }
        }
        if extra != 0 {
            self.adjust(extra, true)
        }
        for item in out.block_insts_and_edits(&region, Block::new(0)) {
            match item {
                InstOrEdit::Inst(i) if i.index() < loads.len() => {
                    let (off, n) = loads[i.index()];
                    let r = out.inst_allocs(i)[0]
                        .as_reg()
                        .ok_or(bad("expected argument register"))?;
                    self.mem(
                        true,
                        Sp,
                        off + extra,
                        r.hw_enc() as u8,
                        n,
                        r.class() == RegClass::Float,
                    )
                }
                InstOrEdit::Edit(Edit::Move { from, to }) if from != to => self.edit(*from, *to)?,
                _ => {}
            }
        }
        if extra != 0 {
            self.adjust(extra, false)
        }
        Ok(true)
    }
    fn edit(&mut self, from: Allocation, to: Allocation) -> Result<()> {
        let r = from
            .as_reg()
            .or(to.as_reg())
            .ok_or(bad("stack to stack edit"))?;
        let fp = r.class() == RegClass::Float;
        if let Some(slot) = from.as_stack().or(to.as_stack()) {
            self.mem(
                from.as_stack().is_some(),
                Sp,
                slot.index() as u32 * 16,
                r.hw_enc() as u8,
                if fp { 16 } else { 8 },
                fp,
            );
            return Ok(());
        }
        let s = r.hw_enc() as u8;
        let d = to.as_reg().unwrap().hw_enc() as u8;
        if self.arm {
            let s = s as u32;
            self.word(
                if fp {
                    0x4ea01c00 | s << 16 | s << 5
                } else {
                    0xaa0003e0 | s << 16
                } | d as u32,
            )
        } else if fp {
            self.bytes(&[0x0f, 0x28, 0xc0 | d << 3 | s])
        } else {
            self.bytes(&[
                0x48 | (s >> 3) << 2 | (d >> 3),
                0x89,
                0xc0 | (s & 7) << 3 | (d & 7),
            ])
        }
        Ok(())
    }
}
