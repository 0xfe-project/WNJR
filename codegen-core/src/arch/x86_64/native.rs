//! x86_64 SysV Native64 C-ABI prologue/epilogue, native frame/global addressing,
//! memcpy, and CallC/CallCIndirect lowering inside the shared X86_64Backend.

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
use super::backend::X86_64Backend;
use super::enc;
use super::reg::X86Reg;

const SYSV_GP_ARGS: [X86Reg; 6] = [
    X86Reg::RDI,
    X86Reg::RSI,
    X86Reg::RDX,
    X86Reg::RCX,
    X86Reg::R8,
    X86Reg::R9,
];
const SYSV_GP_RETS: [X86Reg; 2] = [X86Reg::RAX, X86Reg::RDX];

/// Emit a parallel move of `(dst, src)` GP register pairs using `scratch` (must not appear
/// in `dst` or `src`) to break any register cycles.
fn emit_parallel_gp_moves(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    pairs: &[(X86Reg, X86Reg)],
    scratch: X86Reg,
) {
    let mut pending: Vec<(X86Reg, X86Reg)> = pairs
        .iter()
        .copied()
        .filter(|(d, s)| d != s)
        .collect();
    while !pending.is_empty() {
        // Find a move whose dst is not read as a src by any other pending move.
        if let Some(pos) = pending
            .iter()
            .position(|(d, _)| !pending.iter().any(|(_, s)| s == d))
        {
            let (d, s) = pending.swap_remove(pos);
            enc::mov_rr_64(e, d, s);
        } else {
            // Cycle: break by saving pending[0].src to scratch.
            let (d, s) = pending[0];
            enc::mov_rr_64(e, scratch, s);
            pending[0] = (d, scratch);
            for item in pending.iter_mut().skip(1) {
                if item.1 == s {
                    item.1 = scratch;
                }
            }
        }
    }
}

fn emit_movdqu_load(e: &mut crate::arch::common::text_emitter::TextEmitter, xmm: u8, base: X86Reg, disp: i32) {
    e.emit_u8(0xF3);
    let r = (xmm >> 3) & 1;
    let b = if base.needs_rex_ext() { 1 } else { 0 };
    if r != 0 || b != 0 {
        e.emit_u8(0x40 | (r << 2) | b);
    }
    e.emit_u8(0x0F);
    e.emit_u8(0x6F);
    e.emit_u8(0x80 | ((xmm & 7) << 3) | base.idx3());
    if base.idx3() == 4 {
        e.emit_u8(0x24);
    }
    e.emit_bytes(&disp.to_le_bytes());
}

fn emit_movdqu_store(e: &mut crate::arch::common::text_emitter::TextEmitter, base: X86Reg, disp: i32, xmm: u8) {
    e.emit_u8(0xF3);
    let r = (xmm >> 3) & 1;
    let b = if base.needs_rex_ext() { 1 } else { 0 };
    if r != 0 || b != 0 {
        e.emit_u8(0x40 | (r << 2) | b);
    }
    e.emit_u8(0x0F);
    e.emit_u8(0x7F);
    e.emit_u8(0x80 | ((xmm & 7) << 3) | base.idx3());
    if base.idx3() == 4 {
        e.emit_u8(0x24);
    }
    e.emit_bytes(&disp.to_le_bytes());
}

fn emit_sub_rsp(e: &mut crate::arch::common::text_emitter::TextEmitter, bytes: u32) {
    if bytes == 0 {
        return;
    }
    if bytes <= 127 {
        enc::sub_rsp_imm8(e, bytes as u8);
    } else {
        enc::sub_rsp_imm32(e, bytes);
    }
}

fn emit_add_rsp(e: &mut crate::arch::common::text_emitter::TextEmitter, bytes: u32) {
    if bytes == 0 {
        return;
    }
    if bytes <= 127 {
        enc::add_rsp_imm8(e, bytes as u8);
    } else {
        enc::add_rsp_imm32(e, bytes);
    }
}

fn emit_mem_copy(
    e: &mut crate::arch::common::text_emitter::TextEmitter,
    src_base: X86Reg,
    src_off: i32,
    dst_base: X86Reg,
    dst_off: i32,
    bytes: u32,
    scratch: X86Reg,
) {
    let mut i = 0u32;
    while bytes - i >= 8 {
        enc::load_64(e, scratch, src_base, src_off + i as i32);
        enc::store_64(e, dst_base, dst_off + i as i32, scratch);
        i += 8;
    }
    if bytes - i >= 4 {
        enc::load_32(e, scratch, src_base, src_off + i as i32);
        enc::store_32(e, dst_base, dst_off + i as i32, scratch);
        i += 4;
    }
    if bytes - i >= 2 {
        enc::load_u16(e, scratch, src_base, src_off + i as i32);
        enc::store_16(e, dst_base, dst_off + i as i32, scratch);
        i += 2;
    }
    if bytes - i >= 1 {
        enc::load_u8(e, scratch, src_base, src_off + i as i32);
        enc::store_8(e, dst_base, dst_off + i as i32, scratch);
    }
}

fn round16(n: u32) -> u32 {
    (n + 15) & !15
}

fn native_frame_alloc(total_frame_bytes: u32) -> u32 {
    // 6 callee-saved pushes (48B) + ret addr (8B) = 56B (mod 16 == 8).
    // Adding 8 + round16(total_frame_bytes) makes RSP 16-byte aligned.
    round16(total_frame_bytes) + 8
}

impl<'a> X86_64Backend<'a> {
    pub(super) fn lower_native_prologue_x64(&mut self) -> Result<(), WasmError> {
        let ctx = self
            .core
            .native_ctx
            .ok_or_else(|| WasmError::internal("missing native_ctx in x86_64 native prologue"))?;
        let alloc = native_frame_alloc(ctx.meta.total_frame_bytes);

        for &reg in abi::callee_saved_gp_regs() {
            enc::push(&mut self.core.text, reg);
        }
        emit_sub_rsp(&mut self.core.text, alloc);

        let fp = map_fixed_reg(MACHINE_FP_REG);
        enc::mov_rr_64(&mut self.core.text, fp, X86Reg::RSP);

        let caller_stack_base = (alloc + 56) as i32;
        let param_count = ctx.meta.abi_plan.args.len();
        let fast_gp_prologue = param_count > 0
            && ctx.entry_params.len() == param_count
            && ctx.meta.param_spill_offsets.iter().all(Option::is_none)
            && ctx.meta.abi_plan.args.iter().zip(ctx.entry_params.iter()).all(|(arg, mp)| {
                arg.pieces.len() == 1
                    && matches!(arg.pieces[0].place, Place::Gp(_))
                    && matches!(mp.ty, MachineStorageType::GpWord | MachineStorageType::GpI64)
            });
        if fast_gp_prologue {
            let mut moves = Vec::with_capacity(param_count);
            for (arg, mp) in ctx.meta.abi_plan.args.iter().zip(ctx.entry_params.iter()) {
                let Place::Gp(idx) = arg.pieces[0].place else { unreachable!() };
                let src = SYSV_GP_ARGS[idx as usize];
                let dst = self.map_gp_reg(mp.reg)?;
                moves.push((dst, src));
            }
            emit_parallel_gp_moves(&mut self.core.text, &moves, X86Reg::RAX);
        } else if param_count > 0 {
            let stage_bytes = round16((param_count as u32) * 16);
            emit_sub_rsp(&mut self.core.text, stage_bytes);
            let adj_caller_stack = caller_stack_base + stage_bytes as i32;

            for (i, arg) in ctx.meta.abi_plan.args.iter().enumerate() {
                let stage_off = (i as i32) * 16;
                enc::xor_rr_32(&mut self.core.text, X86Reg::RAX, X86Reg::RAX);
                enc::store_64(&mut self.core.text, X86Reg::RSP, stage_off + 8, X86Reg::RAX);
                for &piece in &arg.pieces {
                    let dst_off = stage_off + piece.offset as i32;
                    match piece.place {
                        Place::Gp(idx) => {
                            let src = SYSV_GP_ARGS[idx as usize];
                            match piece.bytes {
                                1 => enc::store_8(&mut self.core.text, X86Reg::RSP, dst_off, src),
                                2 => enc::store_16(&mut self.core.text, X86Reg::RSP, dst_off, src),
                                4 => enc::store_32(&mut self.core.text, X86Reg::RSP, dst_off, src),
                                _ => enc::store_64(&mut self.core.text, X86Reg::RSP, dst_off, src),
                            }
                        }
                        Place::Fp(idx) => match piece.bytes {
                            4 => enc::movss_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                            8 => enc::movsd_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                            _ => emit_movdqu_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                        },
                        Place::Stack(off) => {
                            emit_mem_copy(
                                &mut self.core.text,
                                X86Reg::RSP,
                                adj_caller_stack + off as i32,
                                X86Reg::RSP,
                                dst_off,
                                piece.bytes,
                                X86Reg::RAX,
                            );
                        }
                        Place::Sret => {
                            enc::store_64(&mut self.core.text, X86Reg::RSP, dst_off, X86Reg::RDI);
                        }
                    }
                }
            }

            let mut param_cursor = 0usize;
            for i in 0..param_count {
                let stage_off = (i as i32) * 16;
                if let Some(spill_off) = ctx.meta.param_spill_offsets.get(i).copied().flatten() {
                    emit_mem_copy(
                        &mut self.core.text,
                        X86Reg::RSP,
                        stage_off,
                        fp,
                        spill_off as i32,
                        16,
                        X86Reg::RAX,
                    );
                } else if let Some(mparam) = ctx.entry_params.get(param_cursor) {
                    param_cursor += 1;
                    match mparam.ty {
                        MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                            let dst = self.map_gp_reg(mparam.reg)?;
                            enc::load_64(&mut self.core.text, dst, X86Reg::RSP, stage_off);
                        }
                        MachineStorageType::Fp32 => {
                            let dst = self.map_fp_reg(mparam.reg)? as u8;
                            enc::movss_load(&mut self.core.text, dst, X86Reg::RSP, stage_off);
                            self.core.set_fp_reg_width(mparam.reg, MachineFloatWidth::F32)?;
                        }
                        MachineStorageType::Fp64 => {
                            let dst = self.map_fp_reg(mparam.reg)? as u8;
                            enc::movsd_load(&mut self.core.text, dst, X86Reg::RSP, stage_off);
                            self.core.set_fp_reg_width(mparam.reg, MachineFloatWidth::F64)?;
                        }
                        MachineStorageType::V128 => {
                            let dst = self.map_fp_reg(mparam.reg)? as u8;
                            emit_movdqu_load(&mut self.core.text, dst, X86Reg::RSP, stage_off);
                        }
                    }
                }
            }
            emit_add_rsp(&mut self.core.text, stage_bytes);
        }

        Ok(())
    }

    pub(super) fn lower_native_return_x64(
        &mut self,
        value: Option<&MachineReturnValue>,
    ) -> Result<(), WasmError> {
        let ctx = self
            .core
            .native_ctx
            .ok_or_else(|| WasmError::internal("missing native_ctx in x86_64 native return"))?;
        let alloc = native_frame_alloc(ctx.meta.total_frame_bytes);
        let fp = map_fixed_reg(MACHINE_FP_REG);

        if let Some(val) = value {
            match val {
                MachineReturnValue::ScalarGp { src, .. } => match *src {
                    MachineResultSrc::Reg(r) => {
                        let g = self.map_gp_reg(r)?;
                        if g != X86Reg::RAX {
                            enc::mov_rr_64(&mut self.core.text, X86Reg::RAX, g);
                        }
                    }
                    MachineResultSrc::FrameSlot(slot) => {
                        enc::load_64(&mut self.core.text, X86Reg::RAX, fp, i32::from(slot.0) * 8);
                    }
                    MachineResultSrc::FrameSlotOffset { slot, byte_offset } => {
                        enc::load_64(
                            &mut self.core.text,
                            X86Reg::RAX,
                            fp,
                            i32::from(slot.0) * 8 + i32::from(byte_offset),
                        );
                    }
                },
                MachineReturnValue::ScalarFp { src, ty } => {
                    let w = ty.float_width().unwrap_or(MachineFloatWidth::F64);
                    match *src {
                        MachineResultSrc::Reg(r) => {
                            let f = self.map_fp_reg(r)? as u8;
                            if f != 0 {
                                enc::movaps_rr(&mut self.core.text, 0, f);
                            }
                        }
                        MachineResultSrc::FrameSlot(slot) => match w {
                            MachineFloatWidth::F32 => {
                                enc::movss_load(&mut self.core.text, 0, fp, i32::from(slot.0) * 8);
                            }
                            MachineFloatWidth::F64 => {
                                enc::movsd_load(&mut self.core.text, 0, fp, i32::from(slot.0) * 8);
                            }
                        },
                        MachineResultSrc::FrameSlotOffset { slot, byte_offset } => match w {
                            MachineFloatWidth::F32 => {
                                enc::movss_load(
                                    &mut self.core.text,
                                    0,
                                    fp,
                                    i32::from(slot.0) * 8 + i32::from(byte_offset),
                                );
                            }
                            MachineFloatWidth::F64 => {
                                enc::movsd_load(
                                    &mut self.core.text,
                                    0,
                                    fp,
                                    i32::from(slot.0) * 8 + i32::from(byte_offset),
                                );
                            }
                        },
                    }
                }
                MachineReturnValue::ScalarGpPair { .. } => {
                    return Err(WasmError::internal("x86_64 native return does not use GP pair"));
                }
            }
        } else if ctx.meta.signature.ret == AbiType::V128 {
            emit_movdqu_load(&mut self.core.text, 0, fp, 0);
        }

        emit_add_rsp(&mut self.core.text, alloc);
        for &reg in abi::callee_saved_gp_regs().iter().rev() {
            enc::pop(&mut self.core.text, reg);
        }
        enc::ret(&mut self.core.text);
        Ok(())
    }

    pub(super) fn lower_native_frame_addr_x64(
        &mut self,
        dst: MachineReg,
        offset: u32,
    ) -> Result<(), WasmError> {
        let dst_gp = self.map_gp_reg(dst)?;
        let fp = map_fixed_reg(MACHINE_FP_REG);
        enc::lea_offset(&mut self.core.text, true, dst_gp, fp, offset as i32);
        Ok(())
    }

    pub(super) fn lower_native_extern_global_addr_x64(
        &mut self,
        dst: MachineReg,
        global_idx: u32,
    ) -> Result<(), WasmError> {
        let dst_gp = self.map_gp_reg(dst)?;
        let rex = 0x48 | if dst_gp.needs_rex_ext() { 0x04 } else { 0 };
        self.core.text.emit_u8(rex);
        self.core.text.emit_u8(0x8B);
        self.core.text.emit_u8(0x05 | (dst_gp.idx3() << 3));
        let reloc_off = self.core.text.len();
        self.core.text.emit_bytes(&0i32.to_le_bytes());
        self.core.native_relocs.push(NativeRelocPatch {
            offset: reloc_off,
            kind: RelocKind::X64GotPcRel32,
            target: NativeRelocTarget::ExternGlobal(global_idx),
            addend: -4,
        });
        Ok(())
    }

    pub(super) fn lower_native_memcpy_x64(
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
        emit_mem_copy(&mut self.core.text, src_gp, 0, dst_gp, 0, size, X86Reg::RAX);
        Ok(())
    }

    pub(super) fn lower_native_call_c_x64(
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
            .ok_or_else(|| WasmError::internal("missing native_ctx in x86_64 NativeCallC"))?;

        let (param_abi_types, ret_abi_type): (Vec<AbiType>, AbiType) = match target {
            NativeCallCTarget::LocalFunc(_) => (Vec::new(), AbiType::Void),
            NativeCallCTarget::ExternFunc(_) | NativeCallCTarget::Indirect(_) => {
                let sig = ctx
                    .call_c_sigs
                    .get(sig_idx as usize)
                    .ok_or_else(|| WasmError::internal("unknown CallC sig_idx in x86_64 backend"))?;
                (sig.params.clone(), sig.ret)
            }
        };

        const VOLATILE_GP: [X86Reg; 7] = [
            X86Reg::RSI,
            X86Reg::RDI,
            X86Reg::R8,
            X86Reg::R9,
            X86Reg::R10,
            X86Reg::RCX,
            X86Reg::R11,
        ];
        let save_volatiles = !ctx.meta.regalloc_handled_call_clobbers;

        // Fast path: direct GP-register call without stack staging when regalloc2 handled
        // call clobbers, no stack args/sret/variadics/structs, and scalar or void GP return.
        let fast_gp_call = !save_volatiles
            && plan.frame == 0
            && sret_dst.is_none()
            && plan.xmm.is_none()
            && matches!(
                target,
                NativeCallCTarget::LocalFunc(_) | NativeCallCTarget::ExternFunc(_)
            )
            && args.len() == plan.args.len()
            && args.iter().zip(plan.args.iter()).enumerate().all(|(i, ((src, st), a))| {
                !param_abi_types
                    .get(i)
                    .is_some_and(|t| matches!(t, AbiType::Struct(_)))
                    && matches!(src, NativeCallCArg::Value(MachineValue::Reg(_)))
                    && matches!(st, MachineStorageType::GpWord | MachineStorageType::GpI64)
                    && a.pieces.len() == 1
                    && matches!(a.pieces[0].place, Place::Gp(_))
            })
            && match result {
                None => true,
                Some((_, MachineStorageType::GpWord | MachineStorageType::GpI64)) => {
                    plan.result.len() == 1 && matches!(plan.result[0].place, Place::Gp(0))
                }
                Some(_) => false,
            };

        if fast_gp_call {
            let mut moves = Vec::with_capacity(args.len());
            for ((src, _), a) in args.iter().zip(plan.args.iter()) {
                let NativeCallCArg::Value(MachineValue::Reg(r)) = *src else {
                    unreachable!()
                };
                let Place::Gp(idx) = a.pieces[0].place else {
                    unreachable!()
                };
                let src_reg = self.map_gp_reg(r)?;
                let dst_reg = SYSV_GP_ARGS[idx as usize];
                moves.push((dst_reg, src_reg));
            }
            emit_parallel_gp_moves(&mut self.core.text, &moves, X86Reg::RAX);
            match target {
                NativeCallCTarget::LocalFunc(fid) => {
                    let rel32_off = enc::call_rel32(&mut self.core.text);
                    self.core.native_relocs.push(NativeRelocPatch {
                        offset: rel32_off,
                        kind: RelocKind::X64CallRel32,
                        target: NativeRelocTarget::LocalFunc(*fid),
                        addend: -4,
                    });
                }
                NativeCallCTarget::ExternFunc(ext_idx) => {
                    let rel32_off = enc::call_rel32(&mut self.core.text);
                    self.core.native_relocs.push(NativeRelocPatch {
                        offset: rel32_off,
                        kind: RelocKind::X64CallRel32,
                        target: NativeRelocTarget::ExternFunc(*ext_idx),
                        addend: -4,
                    });
                }
                NativeCallCTarget::Indirect(_) => unreachable!(),
            }
            if let Some((dst_mreg, _)) = result {
                let dst_reg = self.map_gp_reg(dst_mreg)?;
                if dst_reg != X86Reg::RAX {
                    enc::mov_rr_64(&mut self.core.text, dst_reg, X86Reg::RAX);
                }
            }
            return Ok(());
        }

        let save_gp_bytes: u32 = if save_volatiles { 64 } else { 0 };
        let save_fp_bytes: u32 = if save_volatiles { 14 * 16 } else { 0 };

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
                .checked_add(round16(a.size.max(16)))
                .ok_or_else(|| WasmError::internal("x86_64 NativeCallC frame overflow"))?;
        }
        frame = round16(frame);

        emit_sub_rsp(&mut self.core.text, frame);

        if save_volatiles {
            for (i, &g) in VOLATILE_GP.iter().enumerate() {
                enc::store_64(&mut self.core.text, X86Reg::RSP, (save_gp_off + (i as u32) * 8) as i32, g);
            }
            for i in 0..14u8 {
                emit_movdqu_store(
                    &mut self.core.text,
                    X86Reg::RSP,
                    (save_fp_off + u32::from(i) * 16) as i32,
                    i + 2,
                );
            }
        }

        if let NativeCallCTarget::Indirect(ptr_val) = target {
            let reg = match *ptr_val {
                MachineValue::Reg(r) => self.map_gp_reg(r)?,
                _ => return Err(WasmError::internal("indirect CallC target must be GP reg")),
            };
            enc::store_64(&mut self.core.text, X86Reg::RSP, target_off as i32, reg);
        }
        if let Some(sret_val) = sret_dst {
            let reg = match sret_val {
                MachineValue::Reg(r) => self.map_gp_reg(r)?,
                _ => return Err(WasmError::internal("CallC sret_dst must be GP reg")),
            };
            enc::store_64(&mut self.core.text, X86Reg::RSP, sret_off as i32, reg);
        }

        let fp = map_fixed_reg(MACHINE_FP_REG);
        for (i, ((arg_src, storage), a)) in args.iter().zip(plan.args.iter()).enumerate() {
            let slot_off = arg_slots[i] as i32;
            let is_struct = param_abi_types
                .get(i)
                .is_some_and(|t| matches!(t, AbiType::Struct(_)));
            match *arg_src {
                NativeCallCArg::FrameOffset(frame_off) => {
                    if is_struct {
                        enc::load_64(&mut self.core.text, X86Reg::RDX, fp, frame_off as i32);
                        emit_mem_copy(
                            &mut self.core.text,
                            X86Reg::RDX,
                            0,
                            X86Reg::RSP,
                            slot_off,
                            a.size,
                            X86Reg::RAX,
                        );
                    } else {
                        emit_mem_copy(
                            &mut self.core.text,
                            fp,
                            frame_off as i32,
                            X86Reg::RSP,
                            slot_off,
                            16,
                            X86Reg::RAX,
                        );
                    }
                }
                NativeCallCArg::Value(val) => {
                    if is_struct {
                        let src_ptr = match val {
                            MachineValue::Reg(r) => self.map_gp_reg(r)?,
                            _ => return Err(WasmError::internal("CallC struct arg must be pointer reg")),
                        };
                        emit_mem_copy(
                            &mut self.core.text,
                            src_ptr,
                            0,
                            X86Reg::RSP,
                            slot_off,
                            a.size,
                            X86Reg::RAX,
                        );
                    } else {
                        match val {
                            MachineValue::Reg(r) => match storage {
                                MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                                    let g = self.map_gp_reg(r)?;
                                    enc::store_64(&mut self.core.text, X86Reg::RSP, slot_off, g);
                                }
                                MachineStorageType::Fp32 => {
                                    let f = self.map_fp_reg(r)? as u8;
                                    enc::movss_store(&mut self.core.text, X86Reg::RSP, slot_off, f);
                                }
                                MachineStorageType::Fp64 => {
                                    let f = self.map_fp_reg(r)? as u8;
                                    enc::movsd_store(&mut self.core.text, X86Reg::RSP, slot_off, f);
                                }
                                MachineStorageType::V128 => {
                                    let f = self.map_fp_reg(r)? as u8;
                                    emit_movdqu_store(&mut self.core.text, X86Reg::RSP, slot_off, f);
                                }
                            },
                            MachineValue::Imm64(imm) => {
                                enc::mov_ri_64(&mut self.core.text, X86Reg::RAX, imm);
                                enc::store_64(&mut self.core.text, X86Reg::RSP, slot_off, X86Reg::RAX);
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
            enc::load_64(&mut self.core.text, X86Reg::RDI, X86Reg::RSP, sret_off as i32);
        }
        for (a, &slot) in plan.args.iter().zip(arg_slots.iter()) {
            for &p in &a.pieces {
                let src_off = (slot + p.offset) as i32;
                match p.place {
                    Place::Gp(idx) => {
                        let dst = SYSV_GP_ARGS[idx as usize];
                        match p.bytes {
                            1 => enc::load_u8(&mut self.core.text, dst, X86Reg::RSP, src_off),
                            2 => enc::load_u16(&mut self.core.text, dst, X86Reg::RSP, src_off),
                            4 => enc::load_32(&mut self.core.text, dst, X86Reg::RSP, src_off),
                            _ => enc::load_64(&mut self.core.text, dst, X86Reg::RSP, src_off),
                        }
                    }
                    Place::Fp(idx) => match p.bytes {
                        4 => enc::movss_load(&mut self.core.text, idx, X86Reg::RSP, src_off),
                        8 => enc::movsd_load(&mut self.core.text, idx, X86Reg::RSP, src_off),
                        _ => emit_movdqu_load(&mut self.core.text, idx, X86Reg::RSP, src_off),
                    },
                    Place::Stack(off) => {
                        emit_mem_copy(
                            &mut self.core.text,
                            X86Reg::RSP,
                            src_off,
                            X86Reg::RSP,
                            off as i32,
                            p.bytes,
                            X86Reg::RAX,
                        );
                    }
                    Place::Sret => {
                        enc::load_64(&mut self.core.text, X86Reg::RDI, X86Reg::RSP, src_off);
                    }
                }
            }
        }

        if let Some(xmm_count) = plan.xmm {
            self.core.text.emit_u8(0xB0);
            self.core.text.emit_u8(xmm_count);
        }
        match target {
            NativeCallCTarget::LocalFunc(fid) => {
                let rel32_off = enc::call_rel32(&mut self.core.text);
                self.core.native_relocs.push(NativeRelocPatch {
                    offset: rel32_off,
                    kind: RelocKind::X64CallRel32,
                    target: NativeRelocTarget::LocalFunc(*fid),
                    addend: -4,
                });
            }
            NativeCallCTarget::ExternFunc(ext_idx) => {
                let rel32_off = enc::call_rel32(&mut self.core.text);
                self.core.native_relocs.push(NativeRelocPatch {
                    offset: rel32_off,
                    kind: RelocKind::X64CallRel32,
                    target: NativeRelocTarget::ExternFunc(*ext_idx),
                    addend: -4,
                });
            }
            NativeCallCTarget::Indirect(_) => {
                enc::load_64(&mut self.core.text, X86Reg::R10, X86Reg::RSP, target_off as i32);
                enc::call_reg(&mut self.core.text, X86Reg::R10);
            }
        }

        if !hidden_sret {
            for &p in &plan.result {
                let dst_off = (result_off + p.offset) as i32;
                match p.place {
                    Place::Gp(idx) => {
                        let src = SYSV_GP_RETS[idx as usize];
                        match p.bytes {
                            1 => enc::store_8(&mut self.core.text, X86Reg::RSP, dst_off, src),
                            2 => enc::store_16(&mut self.core.text, X86Reg::RSP, dst_off, src),
                            4 => enc::store_32(&mut self.core.text, X86Reg::RSP, dst_off, src),
                            _ => enc::store_64(&mut self.core.text, X86Reg::RSP, dst_off, src),
                        }
                    }
                    Place::Fp(idx) => match p.bytes {
                        4 => enc::movss_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                        8 => enc::movsd_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                        _ => emit_movdqu_store(&mut self.core.text, X86Reg::RSP, dst_off, idx),
                    },
                    Place::Stack(_) | Place::Sret => {}
                }
            }
            if let AbiType::Struct(sid) = ret_abi_type {
                let sz = ctx.abi_structs[sid.0 as usize].size;
                enc::load_64(&mut self.core.text, X86Reg::R10, X86Reg::RSP, sret_off as i32);
                emit_mem_copy(
                    &mut self.core.text,
                    X86Reg::RSP,
                    result_off as i32,
                    X86Reg::R10,
                    0,
                    sz,
                    X86Reg::RAX,
                );
            }
        }

        if save_volatiles {
            for (i, &g) in VOLATILE_GP.iter().enumerate() {
                enc::load_64(&mut self.core.text, g, X86Reg::RSP, (save_gp_off + (i as u32) * 8) as i32);
            }
            for i in 0..14u8 {
                emit_movdqu_load(
                    &mut self.core.text,
                    i + 2,
                    X86Reg::RSP,
                    (save_fp_off + u32::from(i) * 16) as i32,
                );
            }
        }

        if let Some((dst_reg, dst_ty)) = result {
            match dst_ty {
                MachineStorageType::GpWord | MachineStorageType::GpI64 => {
                    let g = self.map_gp_reg(dst_reg)?;
                    match ret_abi_type {
                        AbiType::I8 => enc::load_s8_64(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                        AbiType::U8 => enc::load_u8(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                        AbiType::I16 => enc::load_s16_64(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                        AbiType::U16 => enc::load_u16(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                        AbiType::I32 | AbiType::U32 => enc::load_32(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                        _ => enc::load_64(&mut self.core.text, g, X86Reg::RSP, result_off as i32),
                    }
                }
                MachineStorageType::Fp32 => {
                    let f = self.map_fp_reg(dst_reg)? as u8;
                    enc::movss_load(&mut self.core.text, f, X86Reg::RSP, result_off as i32);
                    self.core.set_fp_reg_width(dst_reg, MachineFloatWidth::F32)?;
                }
                MachineStorageType::Fp64 => {
                    let f = self.map_fp_reg(dst_reg)? as u8;
                    enc::movsd_load(&mut self.core.text, f, X86Reg::RSP, result_off as i32);
                    self.core.set_fp_reg_width(dst_reg, MachineFloatWidth::F64)?;
                }
                MachineStorageType::V128 => {
                    let f = self.map_fp_reg(dst_reg)? as u8;
                    emit_movdqu_load(&mut self.core.text, f, X86Reg::RSP, result_off as i32);
                }
            }
        }

        emit_add_rsp(&mut self.core.text, frame);
        Ok(())
    }
}
