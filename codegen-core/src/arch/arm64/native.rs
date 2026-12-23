//! ARM64 AAPCS64 Native64 C-ABI prologue/epilogue, native frame/global addressing,
//! memcpy, and CallC/CallCIndirect lowering inside the shared Arm64Backend.

use crate::arch::common::types::{NativeRelocPatch, NativeRelocTarget};
use crate::collections::Vec;
use crate::error::WasmError;
use crate::machine::machine_ir::{
    MachineFloatWidth, MachineReg, MachineResultSrc, MachineReturnValue, MachineStorageType,
    MachineValue, NativeCallCArg, NativeCallCTarget, MACHINE_FP_REG,
};
use crate::native::{Place, Plan};
use crate::object::RelocKind;
use njvm_ir::AbiType;

use super::abi::{self, map_fixed_reg};
use super::backend::Arm64Backend;
use super::enc;
use super::reg::{Arm64FpReg, Arm64Reg};

const CALLEE_SAVED_GP_PAIRS: [(Arm64Reg, Arm64Reg); 6] = [
    (Arm64Reg::from_raw(19), Arm64Reg::from_raw(20)),
    (Arm64Reg::from_raw(21), Arm64Reg::from_raw(22)),
    (Arm64Reg::from_raw(23), Arm64Reg::from_raw(24)),
    (Arm64Reg::from_raw(25), Arm64Reg::from_raw(26)),
    (Arm64Reg::from_raw(27), Arm64Reg::from_raw(28)),
    (Arm64Reg::from_raw(29), Arm64Reg::from_raw(30)),
];
const CALLEE_SAVED_FP: [Arm64FpReg; 8] = [
    Arm64FpReg::from_raw(8),
    Arm64FpReg::from_raw(9),
    Arm64FpReg::from_raw(10),
    Arm64FpReg::from_raw(11),
    Arm64FpReg::from_raw(12),
    Arm64FpReg::from_raw(13),
    Arm64FpReg::from_raw(14),
    Arm64FpReg::from_raw(15),
];
// 6 GP pairs = 96B; 8 FP Q regs = 128B; total = 224B (16-byte aligned).
const CALLEE_SAVED_GP_BYTES: u32 = 96;
const CALLEE_SAVED_TOTAL: u32 = 224;

const VOLATILE_GP: [Arm64Reg; 16] = [
    Arm64Reg::from_raw(0),
    Arm64Reg::from_raw(1),
    Arm64Reg::from_raw(2),
    Arm64Reg::from_raw(3),
    Arm64Reg::from_raw(4),
    Arm64Reg::from_raw(5),
    Arm64Reg::from_raw(6),
    Arm64Reg::from_raw(7),
    Arm64Reg::from_raw(8),
    Arm64Reg::from_raw(9),
    Arm64Reg::from_raw(10),
    Arm64Reg::from_raw(11),
    Arm64Reg::from_raw(12),
    Arm64Reg::from_raw(13),
    Arm64Reg::from_raw(14),
    Arm64Reg::from_raw(15),
];

const SCRATCH_ADDR: Arm64Reg = Arm64Reg::from_raw(16);
const SCRATCH_DATA: Arm64Reg = Arm64Reg::from_raw(17);

fn round16(n: u32) -> u32 {
    (n + 15) & !15
}

fn emit_add_sub_imm64(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    dst: Arm64Reg,
    src: Arm64Reg,
    mut amount: u32,
    sub: bool,
) {
    if amount == 0 {
        if dst != src {
            e.emit_u32(enc::add_imm_64(dst, src, 0));
        }
        return;
    }
    let lo = amount & 0xFFF;
    let hi = amount >> 12;
    let mut cur_src = src;
    if lo != 0 {
        e.emit_u32(if sub {
            enc::sub_imm_64(dst, cur_src, lo)
        } else {
            enc::add_imm_64(dst, cur_src, lo)
        });
        cur_src = dst;
    }
    let mut rem_hi = hi;
    while rem_hi > 0 {
        let chunk = rem_hi.min(0xFFF);
        let op = if sub { 0xD140_0000u32 } else { 0x9140_0000u32 };
        e.emit_u32(op | (chunk << 10) | ((cur_src.index() as u32) << 5) | (dst.index() as u32));
        cur_src = dst;
        rem_hi -= chunk;
    }
    let _ = &mut amount;
}

/// Compute `SCRATCH_ADDR = base + off` and emit a GP/FP load or store.
fn emit_mem_gp(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    load: bool,
    reg: Arm64Reg,
    base: Arm64Reg,
    off: u32,
    bytes: u32,
) {
    emit_add_sub_imm64(e, SCRATCH_ADDR, base, off, false);
    let inst = match (load, bytes) {
        (true, 1) => enc::ldrb_imm(reg, SCRATCH_ADDR, 0),
        (true, 2) => enc::ldrh_imm(reg, SCRATCH_ADDR, 0),
        (true, 4) => enc::ldr_32(reg, SCRATCH_ADDR, 0),
        (true, _) => enc::ldr_64(reg, SCRATCH_ADDR, 0),
        (false, 1) => enc::strb_imm(reg, SCRATCH_ADDR, 0),
        (false, 2) => enc::strh_imm(reg, SCRATCH_ADDR, 0),
        (false, 4) => enc::str_32(reg, SCRATCH_ADDR, 0),
        (false, _) => enc::str_64(reg, SCRATCH_ADDR, 0),
    };
    e.emit_u32(inst);
}

fn emit_mem_fp(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    load: bool,
    reg: Arm64FpReg,
    base: Arm64Reg,
    off: u32,
    bytes: u32,
) {
    emit_add_sub_imm64(e, SCRATCH_ADDR, base, off, false);
    let inst = match (load, bytes) {
        (true, 4) => enc::ldr_s(reg, SCRATCH_ADDR, 0),
        (true, 8) => enc::ldr_d(reg, SCRATCH_ADDR, 0),
        (true, _) => enc::ldr_q(reg, SCRATCH_ADDR, 0),
        (false, 4) => enc::str_s(reg, SCRATCH_ADDR, 0),
        (false, 8) => enc::str_d(reg, SCRATCH_ADDR, 0),
        (false, _) => enc::str_q(reg, SCRATCH_ADDR, 0),
    };
    e.emit_u32(inst);
}

fn emit_mem_copy(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    src_base: Arm64Reg,
    src_off: u32,
    dst_base: Arm64Reg,
    dst_off: u32,
    bytes: u32,
) {
    let mut i = 0u32;
    for w in [8u32, 4, 2, 1] {
        while bytes - i >= w {
            emit_mem_gp(e, true, SCRATCH_DATA, src_base, src_off + i, w);
            emit_mem_gp(e, false, SCRATCH_DATA, dst_base, dst_off + i, w);
            i += w;
        }
    }
}

impl<'a> Arm64Backend<'a> {
    pub(super) fn lower_native_prologue_arm64(&mut self) -> Result<(), WasmError> {
        let ctx = self
            .core
            .native_ctx
            .ok_or_else(|| WasmError::internal("missing native_ctx in arm64 native prologue"))?;
        let frame_bytes = round16(ctx.meta.total_frame_bytes);
        let total_alloc = CALLEE_SAVED_TOTAL + frame_bytes;
        let sp = abi::stack_reg();

        emit_add_sub_imm64(&mut self.core.text, sp, sp, total_alloc, true);

        // Save callee-saved GP pairs and FP Q8..Q15 above `frame_bytes`.
        for (idx, &(r1, r2)) in CALLEE_SAVED_GP_PAIRS.iter().enumerate() {
            let off = frame_bytes + (idx as u32) * 16;
            emit_mem_gp(&mut self.core.text, false, r1, sp, off, 8);
            emit_mem_gp(&mut self.core.text, false, r2, sp, off + 8, 8);
        }
        for (idx, &f) in CALLEE_SAVED_FP.iter().enumerate() {
            let off = frame_bytes + CALLEE_SAVED_GP_BYTES + (idx as u32) * 16;
            emit_mem_fp(&mut self.core.text, false, f, sp, off, 16);
        }

        // MACHINE_FP_REG (X20) points to the base of our native frame [SP + 0].
        let fp = map_fixed_reg(MACHINE_FP_REG);
        emit_add_sub_imm64(&mut self.core.text, fp, sp, 0, false);

        // Stage incoming AAPCS64 arguments safely before unpacking into MachineIR regs / spill slots.
        let param_count = ctx.meta.abi_plan.args.len();
        if param_count > 0 {
            let stage_bytes = round16((param_count as u32) * 16);
            emit_add_sub_imm64(&mut self.core.text, sp, sp, stage_bytes, true);
            let caller_stack_base = total_alloc + stage_bytes;

            for (i, arg) in ctx.meta.abi_plan.args.iter().enumerate() {
                let stage_off = (i as u32) * 16;
                // Zero high 8 bytes of staging slot.
                self.core.text.emit_u32(enc::mov_zero_64(SCRATCH_DATA));
                emit_mem_gp(&mut self.core.text, false, SCRATCH_DATA, sp, stage_off + 8, 8);
                for &piece in &arg.pieces {
                    let dst_off = stage_off + piece.offset;
                    match piece.place {
                        Place::Gp(idx) => {
                            emit_mem_gp(
                                &mut self.core.text,
                                false,
                                Arm64Reg::from_raw(idx),
                                sp,
                                dst_off,
                                piece.bytes,
                            );
                        }
                        Place::Fp(idx) => {
                            emit_mem_fp(
                                &mut self.core.text,
                                false,
                                Arm64FpReg::from_raw(idx),
                                sp,
                                dst_off,
                                piece.bytes,
                            );
                        }
                        Place::Stack(off) => {
                            emit_mem_copy(
                                &mut self.core.text,
                                sp,
                                caller_stack_base + off,
                                sp,
                                dst_off,
                                piece.bytes,
                            );
                        }
                        Place::Sret => {
                            emit_mem_gp(&mut self.core.text, false, Arm64Reg::from_raw(8), sp, dst_off, 8);
                        }
                    }
                }
            }

            let mut param_cursor = 0usize;
            for i in 0..param_count {
                let stage_off = (i as u32) * 16;
                if let Some(spill_off) = ctx.meta.param_spill_offsets.get(i).copied().flatten() {
                    emit_mem_copy(&mut self.core.text, sp, stage_off, fp, spill_off, 16);
                } else if let Some(mparam) = ctx.entry_params.get(param_cursor) {
                    param_cursor += 1;
                    match mparam.ty {
                        MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                            let dst = self.map_gp_reg(mparam.reg)?;
                            emit_mem_gp(&mut self.core.text, true, dst, sp, stage_off, 8);
                        }
                        MachineStorageType::Fp32 => {
                            let dst = self.map_fp_reg(mparam.reg)?;
                            emit_mem_fp(&mut self.core.text, true, dst, sp, stage_off, 4);
                            self.core.set_fp_reg_width(mparam.reg, MachineFloatWidth::F32)?;
                        }
                        MachineStorageType::Fp64 => {
                            let dst = self.map_fp_reg(mparam.reg)?;
                            emit_mem_fp(&mut self.core.text, true, dst, sp, stage_off, 8);
                            self.core.set_fp_reg_width(mparam.reg, MachineFloatWidth::F64)?;
                        }
                        MachineStorageType::V128 => {
                            let dst = self.map_fp_reg(mparam.reg)?;
                            emit_mem_fp(&mut self.core.text, true, dst, sp, stage_off, 16);
                        }
                    }
                }
            }
            emit_add_sub_imm64(&mut self.core.text, sp, sp, stage_bytes, false);
        }

        Ok(())
    }

    pub(super) fn lower_native_return_arm64(
        &mut self,
        value: Option<&MachineReturnValue>,
    ) -> Result<(), WasmError> {
        let ctx = self
            .core
            .native_ctx
            .ok_or_else(|| WasmError::internal("missing native_ctx in arm64 native return"))?;
        let frame_bytes = round16(ctx.meta.total_frame_bytes);
        let total_alloc = CALLEE_SAVED_TOTAL + frame_bytes;
        let sp = abi::stack_reg();
        let fp = map_fixed_reg(MACHINE_FP_REG);

        if let Some(val) = value {
            match val {
                MachineReturnValue::ScalarGp { src, .. } => match *src {
                    MachineResultSrc::Reg(r) => {
                        let g = self.map_gp_reg(r)?;
                        if g != Arm64Reg::from_raw(0) {
                            self.core.text.emit_u32(enc::mov_reg_64(Arm64Reg::from_raw(0), g));
                        }
                    }
                    MachineResultSrc::FrameSlot(slot) => {
                        emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(0), fp, u32::from(slot.0) * 8, 8);
                    }
                    MachineResultSrc::FrameSlotOffset { slot, byte_offset } => {
                        let off = (i32::from(slot.0) * 8 + i32::from(byte_offset)) as u32;
                        emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(0), fp, off, 8);
                    }
                },
                MachineReturnValue::ScalarFp { src, ty } => {
                    let w = ty.float_width().unwrap_or(MachineFloatWidth::F64);
                    let bytes = if matches!(w, MachineFloatWidth::F32) { 4 } else { 8 };
                    match *src {
                        MachineResultSrc::Reg(r) => {
                            let f = self.map_fp_reg(r)?;
                            if f != Arm64FpReg::from_raw(0) {
                                self.core.text.emit_u32(enc::orr_16b(Arm64FpReg::from_raw(0), f, f));
                            }
                        }
                        MachineResultSrc::FrameSlot(slot) => {
                            emit_mem_fp(&mut self.core.text, true, Arm64FpReg::from_raw(0), fp, u32::from(slot.0) * 8, bytes);
                        }
                        MachineResultSrc::FrameSlotOffset { slot, byte_offset } => {
                            let off = (i32::from(slot.0) * 8 + i32::from(byte_offset)) as u32;
                            emit_mem_fp(&mut self.core.text, true, Arm64FpReg::from_raw(0), fp, off, bytes);
                        }
                    }
                }
                MachineReturnValue::ScalarGpPair { .. } => {
                    return Err(WasmError::internal("arm64 native return does not use GP pair"));
                }
            }
        } else if ctx.meta.signature.ret == AbiType::V128 {
            emit_mem_fp(&mut self.core.text, true, Arm64FpReg::from_raw(0), fp, 0, 16);
        }

        // Restore callee-saved FP and GP regs.
        for (idx, &f) in CALLEE_SAVED_FP.iter().enumerate() {
            let off = frame_bytes + CALLEE_SAVED_GP_BYTES + (idx as u32) * 16;
            emit_mem_fp(&mut self.core.text, true, f, sp, off, 16);
        }
        for (idx, &(r1, r2)) in CALLEE_SAVED_GP_PAIRS.iter().enumerate() {
            let off = frame_bytes + (idx as u32) * 16;
            emit_mem_gp(&mut self.core.text, true, r1, sp, off, 8);
            emit_mem_gp(&mut self.core.text, true, r2, sp, off + 8, 8);
        }
        emit_add_sub_imm64(&mut self.core.text, sp, sp, total_alloc, false);
        self.core.text.emit_u32(enc::ret());
        Ok(())
    }

    pub(super) fn lower_native_frame_addr_arm64(
        &mut self,
        dst: MachineReg,
        offset: u32,
    ) -> Result<(), WasmError> {
        let dst_gp = self.map_gp_reg(dst)?;
        let fp = map_fixed_reg(MACHINE_FP_REG);
        emit_add_sub_imm64(&mut self.core.text, dst_gp, fp, offset, false);
        Ok(())
    }

    pub(super) fn lower_native_extern_global_addr_arm64(
        &mut self,
        dst: MachineReg,
        global_idx: u32,
    ) -> Result<(), WasmError> {
        let dst_gp = self.map_gp_reg(dst)?;
        let adrp_off = self.core.text.len();
        self.core.text.emit_u32(0x9000_0000 | (dst_gp.index() as u32));
        self.core.native_relocs.push(NativeRelocPatch {
            offset: adrp_off,
            kind: RelocKind::Arm64GotAdrpPage21,
            target: NativeRelocTarget::ExternGlobal(global_idx),
            addend: 0,
        });
        let ldr_off = self.core.text.len();
        self.core
            .text
            .emit_u32(0xF940_0000 | ((dst_gp.index() as u32) << 5) | (dst_gp.index() as u32));
        self.core.native_relocs.push(NativeRelocPatch {
            offset: ldr_off,
            kind: RelocKind::Arm64GotLdPageOff12,
            target: NativeRelocTarget::ExternGlobal(global_idx),
            addend: 0,
        });
        Ok(())
    }

    pub(super) fn lower_native_memcpy_arm64(
        &mut self,
        dst_ptr: MachineValue,
        src_ptr: MachineValue,
        size: u32,
    ) -> Result<(), WasmError> {
        let dst_gp = match dst_ptr {
            MachineValue::Reg(r) => self.map_gp_reg(r)?,
            _ => return Err(WasmError::internal("NativeMemcpy dst_ptr must be a GP reg")),
        };
        let src_gp = match src_ptr {
            MachineValue::Reg(r) => self.map_gp_reg(r)?,
            _ => return Err(WasmError::internal("NativeMemcpy src_ptr must be a GP reg")),
        };
        emit_mem_copy(&mut self.core.text, src_gp, 0, dst_gp, 0, size);
        Ok(())
    }

    pub(super) fn lower_native_call_c_arm64(
        &mut self,
        target: &NativeCallCTarget,
        plan: &Plan,
        sig_idx: u32,
        args: &[(NativeCallCArg, MachineStorageType)],
        sret_dst: Option<MachineValue>,
        result: Option<(MachineReg, MachineStorageType)>,
    ) -> Result<(), WasmError> {
        let ctx = self
            .core
            .native_ctx
            .ok_or_else(|| WasmError::internal("missing native_ctx in arm64 NativeCallC"))?;
        let sp = abi::stack_reg();

        let (param_abi_types, ret_abi_type): (Vec<AbiType>, AbiType) = match target {
            NativeCallCTarget::LocalFunc(_) => (Vec::new(), AbiType::Void),
            NativeCallCTarget::ExternFunc(_) | NativeCallCTarget::Indirect(_) => {
                let sig = ctx
                    .call_c_sigs
                    .get(sig_idx as usize)
                    .ok_or_else(|| WasmError::internal("unknown CallC sig_idx in arm64 backend"))?;
                (sig.params.clone(), sig.ret)
            }
        };

        // When whole-function regalloc2 already modeled call clobbers, volatile
        // GP/FP regs do not need bulk save/restore around every call.
        let save_volatiles = !ctx.meta.regalloc_handled_call_clobbers;
        let save_gp_bytes: u32 = if save_volatiles { 128 } else { 0 };
        let save_fp_bytes: u32 = if save_volatiles { 512 } else { 0 };

        let out_stack = plan.frame;
        let result_off = out_stack;
        let sret_off = result_off + 64;
        let target_off = sret_off + 16;
        let save_gp_off = target_off + 16;
        let save_fp_off = save_gp_off + save_gp_bytes;
        let mut frame = save_fp_off + save_fp_bytes;

        let mut arg_slots = Vec::with_capacity(plan.args.len());
        for a in &plan.args {
            arg_slots.push(frame);
            frame = frame
                .checked_add(if a.copy.is_some() { 16 } else { round16(a.size.max(16)) })
                .ok_or_else(|| WasmError::internal("arm64 NativeCallC frame overflow"))?;
        }
        frame = round16(frame);

        emit_add_sub_imm64(&mut self.core.text, sp, sp, frame, true);

        if save_volatiles {
            for (i, &g) in VOLATILE_GP.iter().enumerate() {
                emit_mem_gp(&mut self.core.text, false, g, sp, save_gp_off + (i as u32) * 8, 8);
            }
            for i in 0..32u8 {
                emit_mem_fp(
                    &mut self.core.text,
                    false,
                    Arm64FpReg::from_raw(i),
                    sp,
                    save_fp_off + u32::from(i) * 16,
                    16,
                );
            }
        }

        if let NativeCallCTarget::Indirect(ptr_val) = target {
            let reg = match *ptr_val {
                MachineValue::Reg(r) => self.map_gp_reg(r)?,
                _ => return Err(WasmError::internal("indirect CallC target must be GP reg")),
            };
            emit_mem_gp(&mut self.core.text, false, reg, sp, target_off, 8);
        }
        if let Some(sret_val) = sret_dst {
            let reg = match sret_val {
                MachineValue::Reg(r) => self.map_gp_reg(r)?,
                _ => return Err(WasmError::internal("CallC sret_dst must be GP reg")),
            };
            emit_mem_gp(&mut self.core.text, false, reg, sp, sret_off, 8);
        }

        let fp = map_fixed_reg(MACHINE_FP_REG);
        for (i, ((arg_src, storage), a)) in args.iter().zip(plan.args.iter()).enumerate() {
            let slot_off = arg_slots[i];
            let is_struct = param_abi_types
                .get(i)
                .is_some_and(|t| matches!(t, AbiType::Struct(_)));
            match *arg_src {
                NativeCallCArg::FrameOffset(frame_off) => {
                    if is_struct {
                        let ptr_tmp = Arm64Reg::from_raw(9);
                        emit_mem_gp(&mut self.core.text, true, ptr_tmp, fp, frame_off, 8);
                        let copy_dst = a.copy.unwrap_or(slot_off);
                        emit_mem_copy(&mut self.core.text, ptr_tmp, 0, sp, copy_dst, a.size);
                        if let Some(c) = a.copy {
                            emit_add_sub_imm64(&mut self.core.text, SCRATCH_DATA, sp, c, false);
                            emit_mem_gp(&mut self.core.text, false, SCRATCH_DATA, sp, slot_off, 8);
                        }
                    } else {
                        emit_mem_copy(&mut self.core.text, fp, frame_off, sp, slot_off, 16);
                    }
                }
                NativeCallCArg::Value(val) => {
                    if is_struct {
                        let src_ptr = match val {
                            MachineValue::Reg(r) => self.map_gp_reg(r)?,
                            _ => return Err(WasmError::internal("CallC struct arg must be pointer reg")),
                        };
                        let copy_dst = a.copy.unwrap_or(slot_off);
                        emit_mem_copy(&mut self.core.text, src_ptr, 0, sp, copy_dst, a.size);
                        if let Some(c) = a.copy {
                            emit_add_sub_imm64(&mut self.core.text, SCRATCH_DATA, sp, c, false);
                            emit_mem_gp(&mut self.core.text, false, SCRATCH_DATA, sp, slot_off, 8);
                        }
                    } else {
                        match val {
                            MachineValue::Reg(r) => match storage {
                                MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                                    let g = self.map_gp_reg(r)?;
                                    emit_mem_gp(&mut self.core.text, false, g, sp, slot_off, 8);
                                }
                                MachineStorageType::Fp32 => {
                                    let f = self.map_fp_reg(r)?;
                                    emit_mem_fp(&mut self.core.text, false, f, sp, slot_off, 4);
                                }
                                MachineStorageType::Fp64 => {
                                    let f = self.map_fp_reg(r)?;
                                    emit_mem_fp(&mut self.core.text, false, f, sp, slot_off, 8);
                                }
                                MachineStorageType::V128 => {
                                    let f = self.map_fp_reg(r)?;
                                    emit_mem_fp(&mut self.core.text, false, f, sp, slot_off, 16);
                                }
                            },
                            MachineValue::Imm64(imm) => {
                                self.materialize_u64(SCRATCH_DATA, imm);
                                emit_mem_gp(&mut self.core.text, false, SCRATCH_DATA, sp, slot_off, 8);
                            }
                            MachineValue::ReservedReg(_) => {
                                return Err(WasmError::internal("CallC arg cannot be ReservedReg"));
                            }
                        }
                    }
                }
            }
        }

        let hidden_sret = plan.result.first().is_some_and(|p| p.place == Place::Sret);
        if hidden_sret {
            emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(8), sp, sret_off, 8);
        }
        for (a, &slot) in plan.args.iter().zip(arg_slots.iter()) {
            for &p in &a.pieces {
                let src_off = slot + p.offset;
                match p.place {
                    Place::Gp(idx) => {
                        emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(idx), sp, src_off, p.bytes);
                    }
                    Place::Fp(idx) => {
                        emit_mem_fp(&mut self.core.text, true, Arm64FpReg::from_raw(idx), sp, src_off, p.bytes);
                    }
                    Place::Stack(off) => {
                        emit_mem_copy(&mut self.core.text, sp, src_off, sp, off, p.bytes);
                    }
                    Place::Sret => {
                        emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(8), sp, src_off, 8);
                    }
                }
            }
        }

        match target {
            NativeCallCTarget::LocalFunc(fid) => {
                let off = self.core.text.emit_u32(enc::bl(0));
                self.core.native_relocs.push(NativeRelocPatch {
                    offset: off,
                    kind: RelocKind::Arm64Call26,
                    target: NativeRelocTarget::LocalFunc(*fid),
                    addend: 0,
                });
            }
            NativeCallCTarget::ExternFunc(ext_idx) => {
                let off = self.core.text.emit_u32(enc::bl(0));
                self.core.native_relocs.push(NativeRelocPatch {
                    offset: off,
                    kind: RelocKind::Arm64Call26,
                    target: NativeRelocTarget::ExternFunc(*ext_idx),
                    addend: 0,
                });
            }
            NativeCallCTarget::Indirect(_) => {
                emit_mem_gp(&mut self.core.text, true, SCRATCH_DATA, sp, target_off, 8);
                self.core.text.emit_u32(enc::blr(SCRATCH_DATA));
            }
        }

        if !hidden_sret {
            for &p in &plan.result {
                let dst_off = result_off + p.offset;
                match p.place {
                    Place::Gp(idx) => {
                        emit_mem_gp(&mut self.core.text, false, Arm64Reg::from_raw(idx), sp, dst_off, p.bytes);
                    }
                    Place::Fp(idx) => {
                        emit_mem_fp(&mut self.core.text, false, Arm64FpReg::from_raw(idx), sp, dst_off, p.bytes);
                    }
                    Place::Stack(_) | Place::Sret => {}
                }
            }
            if let AbiType::Struct(sid) = ret_abi_type {
                let sz = ctx.abi_structs[sid.0 as usize].size;
                emit_mem_gp(&mut self.core.text, true, Arm64Reg::from_raw(9), sp, sret_off, 8);
                emit_mem_copy(&mut self.core.text, sp, result_off, Arm64Reg::from_raw(9), 0, sz);
            }
        }

        if save_volatiles {
            for (i, &g) in VOLATILE_GP.iter().enumerate() {
                emit_mem_gp(&mut self.core.text, true, g, sp, save_gp_off + (i as u32) * 8, 8);
            }
            for i in 0..32u8 {
                emit_mem_fp(
                    &mut self.core.text,
                    true,
                    Arm64FpReg::from_raw(i),
                    sp,
                    save_fp_off + u32::from(i) * 16,
                    16,
                );
            }
        }

        if let Some((dst_reg, dst_ty)) = result {
            match dst_ty {
                MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                    let g = self.map_gp_reg(dst_reg)?;
                    emit_add_sub_imm64(&mut self.core.text, SCRATCH_ADDR, sp, result_off, false);
                    let inst = match ret_abi_type {
                        AbiType::I8 => enc::ldrsb_imm_64(g, SCRATCH_ADDR, 0),
                        AbiType::U8 => enc::ldrb_imm(g, SCRATCH_ADDR, 0),
                        AbiType::I16 => enc::ldrsh_imm_64(g, SCRATCH_ADDR, 0),
                        AbiType::U16 => enc::ldrh_imm(g, SCRATCH_ADDR, 0),
                        AbiType::I32 | AbiType::U32 => enc::ldr_32(g, SCRATCH_ADDR, 0),
                        _ => enc::ldr_64(g, SCRATCH_ADDR, 0),
                    };
                    self.core.text.emit_u32(inst);
                }
                MachineStorageType::Fp32 => {
                    let f = self.map_fp_reg(dst_reg)?;
                    emit_mem_fp(&mut self.core.text, true, f, sp, result_off, 4);
                    self.core.set_fp_reg_width(dst_reg, MachineFloatWidth::F32)?;
                }
                MachineStorageType::Fp64 => {
                    let f = self.map_fp_reg(dst_reg)?;
                    emit_mem_fp(&mut self.core.text, true, f, sp, result_off, 8);
                    self.core.set_fp_reg_width(dst_reg, MachineFloatWidth::F64)?;
                }
                MachineStorageType::V128 => {
                    let f = self.map_fp_reg(dst_reg)?;
                    emit_mem_fp(&mut self.core.text, true, f, sp, result_off, 16);
                }
            }
        }

        emit_add_sub_imm64(&mut self.core.text, sp, sp, frame, false);
        Ok(())
    }
}
