//! SSA operands are already evaluated. Scratch registers are never live on edges.
use super::*;
use njvm_ir::{BinaryOp, SimdBinaryOp, SimdLaneShape, Type, UnaryOp};
fn slot(x: &Expr) -> Result<u32> {
    match x {
        Expr::LocalGet(i) => local(*i),
        _ => Err(bad("expected SSA operand")),
    }
}
fn size(t: Type) -> u32 {
    match t {
        Type::I8 | Type::U8 => 1,
        Type::I16 | Type::U16 => 2,
        Type::I32 | Type::U32 | Type::F32 => 4,
        Type::V128 => 16,
        _ => 8,
    }
}
fn signed(t: Type) -> bool {
    matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64)
}
impl Emitter<'_> {
    pub(super) fn value(&mut self, dst: u32, x: &Expr) -> Result<()> {
        let d = local(dst)?;
        match x {
            Expr::LocalGet(i) => self.copy(Local, local(*i)?, Local, d, 16),
            Expr::Binary { lhs, rhs, op, ty } => {
                self.binary(*op, *ty, slot(lhs)?, slot(rhs)?, d)?
            }
            Expr::Convert { from, to, val }
                if !matches!(from, Type::F32 | Type::F64 | Type::V128)
                    && !matches!(to, Type::F32 | Type::F64 | Type::V128) =>
            {
                let n = size(*from).min(size(*to));
                self.mem(true, Local, slot(val)?, 11, n, false);
                if signed(*from) && size(*to) > n {
                    if n == 4 {
                        if self.arm {
                            self.word(0x93407d6b)
                        } else {
                            self.bytes(&[0x4d, 0x63, 0xdb])
                        }
                    } else {
                        self.extend(n, true)
                    }
                }
                self.mem(false, Local, d, 11, 8, false);
            }
            Expr::Convert { from, to, val }
                if !matches!(from, Type::F32 | Type::F64 | Type::V128)
                    && matches!(to, Type::F32 | Type::F64) =>
            {
                if self.arm {
                    return Err(bad("integer to float conversion on this target"));
                }
                if *from == Type::U64 {
                    return Err(bad("unsigned 64-bit to float conversion"));
                }
                let nf = size(*from);
                self.mem(true, Local, slot(val)?, 11, nf, false);
                if signed(*from) {
                    if nf == 4 {
                        // movsxd r11, r11d
                        self.bytes(&[0x4d, 0x63, 0xdb]);
                    } else if nf < 4 {
                        self.extend(nf, true);
                    }
                }
                // cvtsi2sd/ss xmm0, r11 with the 64-bit source form, which holds
                // any narrower value after the extension above.
                self.bytes(&[
                    if *to == Type::F32 { 0xf3 } else { 0xf2 },
                    0x49,
                    15,
                    0x2a,
                    0xc3,
                ]);
                self.mem(false, Local, d, 0, size(*to), true);
            }
            Expr::Convert { from, to, val }
                if matches!(from, Type::F32 | Type::F64)
                    && !matches!(to, Type::F32 | Type::F64 | Type::V128) =>
            {
                if self.arm {
                    return Err(bad("float to integer conversion on this target"));
                }
                self.mem(true, Local, slot(val)?, 0, size(*from), true);
                // cvttsd2si r11, xmm0 truncates toward zero, as the IR
                // requires. ModRM names r11 in the reg field and xmm0 in rm.
                let wide = size(*to) == 8;
                self.bytes(&[
                    if *from == Type::F32 { 0xf3 } else { 0xf2 },
                    if wide { 0x4c } else { 0x44 },
                    15,
                    0x2c,
                    0xd8,
                ]);
                self.mem(false, Local, d, 11, 8, false);
            }
            Expr::Convert { from, to, val }
                if matches!(from, Type::F32 | Type::F64) && matches!(to, Type::F32 | Type::F64) =>
            {
                self.mem(true, Local, slot(val)?, 0, size(*from), true);
                if from != to {
                    self.bytes(&[if *to == Type::F64 { 0xf3 } else { 0xf2 }, 15, 0x5a, 0xc0]);
                }
                self.mem(false, Local, d, 0, size(*to), true);
            }
            Expr::Unary { op, val, ty } => {
                let n = size(*ty);
                if matches!(ty, Type::F32 | Type::F64) {
                    return Err(bad("float unary on this target"));
                }
                self.mem(true, Local, slot(val)?, 11, n, false);
                if self.arm {
                    let arm = match op {
                        UnaryOp::Neg => 0x4b000000u32, // sub x11, xzr, x11
                        UnaryOp::Not => 0x2a2b03eb,    // orn w11, wzr, w11
                        _ => return Err(bad("unsupported integer unary on this target")),
                    };
                    self.word(if n == 8 { 0xcb000000 } else { arm } | (0u32 << 5) | 11);
                } else {
                    let ext = match op {
                        UnaryOp::Neg => 3,
                        UnaryOp::Not => 2,
                        _ => return Err(bad("unsupported integer unary")),
                    };
                    self.bytes(&[
                        if n == 8 { 0x49 } else { 0x41 },
                        0xf7,
                        0xc0 | (ext << 3) | 3,
                    ]);
                    if n < 4 {
                        self.bytes(&[0x45, 15, if n == 1 { 0xb6 } else { 0xb7 }, 0xdb]);
                    }
                }
                self.mem(false, Local, d, 11, 8, false);
            }
            Expr::SimdSplat { shape, val } => {
                let n = 16 / shape.lane_count() as u32;
                self.mem(true, Local, slot(val)?, 11, n, false);
                for i in 0..16 / n {
                    self.mem(false, Local, d + i * n, 11, n, false)
                }
            }
            Expr::SimdExtractLane {
                shape,
                vec,
                lane,
                signed,
            } => {
                let n = 16 / shape.lane_count() as u32;
                self.mem(true, Local, slot(vec)? + *lane as u32 * n, 11, n, false);
                self.extend(n, *signed);
                self.mem(false, Local, d, 11, 8, false)
            }
            Expr::SimdReplaceLane {
                shape,
                vec,
                lane,
                val,
            } => {
                let n = 16 / shape.lane_count() as u32;
                self.copy(Local, slot(vec)?, Local, d, 16);
                self.copy(Local, slot(val)?, Local, d + *lane as u32 * n, n)
            }
            Expr::SimdShuffle { lanes, lhs, rhs } => {
                for (i, &lane) in lanes.iter().enumerate() {
                    self.copy(
                        Local,
                        slot(if lane < 16 { lhs } else { rhs })? + (lane % 16) as u32,
                        Local,
                        d + i as u32,
                        1,
                    )
                }
            }
            Expr::SimdBinary { op, lhs, rhs } => {
                self.mem(true, Local, slot(lhs)?, 0, 16, true);
                self.mem(true, Local, slot(rhs)?, 1, 16, true);
                self.vector(*op)?;
                self.mem(false, Local, d, 0, 16, true)
            }
            _ => self.op(&Op::LocalSet {
                idx: dst,
                val: x.clone(),
            })?,
        }
        Ok(())
    }
    fn binary(&mut self, op: BinaryOp, t: Type, l: u32, r: u32, d: u32) -> Result<()> {
        use BinaryOp::*;
        let n = size(t);
        if matches!(t, Type::F32 | Type::F64) {
            self.mem(true, Local, l, 0, n, true);
            self.mem(true, Local, r, 1, n, true);
            let wide = n == 8;
            let prefix = if wide { 0xf2 } else { 0xf3 };
            if matches!(op, Lt | Le | Gt | Ge | Eq | Ne) {
                // A comparison yields 0 or 1, never a float: NaN is false for
                // every ordered comparison and true only for Ne, which is what
                // the packed compare predicates below encode.
                let (arm, imm, swap) = match op {
                    Lt => (0x4e61e400u32, 1u8, false),
                    Le => (0x4e61e400, 2, false),
                    Gt => (0x4e61e400, 1, true),
                    Ge => (0x4e61e400, 2, true),
                    Eq => (0x4e61e800, 0, false),
                    _ => (0x4e61e800, 4, false),
                };
                if self.arm {
                    if n != 8 {
                        return Err(bad("single-precision float compare on this target"));
                    }
                    self.word(arm | if swap { 1 << 16 } else { 0 });
                    self.word(0x4e083c0b);
                } else {
                    let (dst, src) = if swap { (1, 0) } else { (0, 1) };
                    self.bytes(&[prefix, 15, 0xc2, 0xc0 | (dst << 3) | src, imm]);
                    // movmskpd/movmskps r11d, xmm<dst>
                    // movmskpd/movmskps r11d, xmm<dst>: the lane mask is the 0
                    // or 1 the IR asks for.
                    if wide {
                        self.bytes(&[0x66, 0x44, 15, 0x50, 0xd8 | dst]);
                    } else {
                        self.bytes(&[0x44, 15, 0x50, 0xd8 | dst]);
                    }
                }
                self.mem(false, Local, d, 11, 8, false);
                return Ok(());
            }
            let (arm, x86) = match op {
                Add => (0x1e212800, 0x58),
                Sub => (0x1e213800, 0x5c),
                Mul => (0x1e210800, 0x59),
                Div => (0x1e211800, 0x5e),
                _ => return Err(bad("unsupported float binary")),
            };
            if self.arm {
                self.word(arm | if n == 8 { 1 << 22 } else { 0 })
            } else {
                self.bytes(&[prefix, 15, x86, 0xc1])
            }
            self.mem(false, Local, d, 0, n, true);
            return Ok(());
        }
        if n > 8 {
            return Err(bad("invalid scalar width"));
        }
        self.mem(true, Local, l, 11, n, false);
        self.mem(true, Local, r, 10, n, false);
        let wide = n == 8;
        let rex = if wide { 0x4d } else { 0x45 };
        let sf = if wide { 1 << 31 } else { 0 };
        if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
            if n < 4 && signed(t) {
                self.extend(n, true);
                if self.arm {
                    self.word(if n == 1 { 0x93401d4a } else { 0x93403d4a })
                } else {
                    self.bytes(&[0x4d, 15, if n == 1 { 0xbe } else { 0xbf }, 0xd2])
                }
            }
            let (arm, x86) = match (op, signed(t)) {
                (Eq, _) => (0, 4),
                (Ne, _) => (1, 5),
                (Lt, true) => (11, 12),
                (Le, true) => (13, 14),
                (Gt, true) => (12, 15),
                (Ge, true) => (10, 13),
                (Lt, false) => (3, 2),
                (Le, false) => (9, 6),
                (Gt, false) => (8, 7),
                (Ge, false) => (2, 3),
                _ => unreachable!(),
            };
            if self.arm {
                self.word(sf | 0x6b0a017f);
                self.word(0x1a9f07eb | ((arm ^ 1) << 12))
            } else {
                self.bytes(&[
                    rex,
                    0x39,
                    0xd3,
                    0x41,
                    15,
                    0x90 | x86,
                    0xc3,
                    0x45,
                    15,
                    0xb6,
                    0xdb,
                ])
            }
        } else if matches!(op, Div | Rem) {
            // x86 divides rdx:rax by the divisor: the quotient lands in rax and
            // the remainder in rdx. A zero divisor faults, as C leaves it
            // undefined; the wasm-facing paths never reach here with zero.
            if self.arm {
                if n < 4 && signed(t) {
                    self.extend(n, true);
                }
                let opcode = if signed(t) { 0x1ac00c00 } else { 0x1ac00800 };
                self.word(sf | opcode);
                if op == Rem {
                    // rem = lhs - quotient * rhs, with rhs in x10 and the
                    // quotient already in x11: msub x11, x11, x10, x12 needs a
                    // spare register this emitter does not keep here.
                    return Err(bad("integer remainder on this target"));
                }
            } else {
                // Narrow operands are zero-extended by the load, so the signed
                // forms must sign-extend both again first.
                if n < 4 && signed(t) {
                    self.bytes(&[0x4d, 15, if n == 1 { 0xbe } else { 0xbf }, 0xdb]);
                    self.bytes(&[0x4d, 15, if n == 1 { 0xbe } else { 0xbf }, 0xd2]);
                }
                // mov rax, r11
                self.bytes(&[if wide { 0x4c } else { 0x44 }, 0x89, 0xd8]);
                if signed(t) {
                    // cqo / cdq sign-extend the dividend into rdx.
                    if wide {
                        self.bytes(&[0x48, 0x99]);
                    } else {
                        self.bytes(&[0x99]);
                    }
                } else {
                    self.bytes(&[0x31, 0xd2]);
                }
                // idiv / div r10
                self.bytes(&[
                    if wide { 0x49 } else { 0x41 },
                    0xf7,
                    if signed(t) { 0xfa } else { 0xf2 },
                ]);
                // mov r11, rax (quotient) or r11, rdx (remainder)
                if op == Div {
                    self.bytes(&[if wide { 0x49 } else { 0x41 }, 0x89, 0xc3]);
                } else {
                    self.bytes(&[if wide { 0x49 } else { 0x41 }, 0x89, 0xd3]);
                }
            }
        } else if matches!(op, Shl | Shr | Rotl | Rotr) {
            if self.arm {
                let opcode = match op {
                    Shl => 0x1ac02000,
                    Shr if signed(t) => 0x1ac02800,
                    Shr => 0x1ac02400,
                    _ => return Err(bad("integer rotate on this target")),
                };
                if op == Shr && n < 4 && signed(t) {
                    self.extend(n, true);
                }
                self.word(sf | opcode | ((10u32) << 16) | ((11u32) << 5) | 11);
            } else {
                // The count must sit in cl. A narrow type counts modulo its own
                // width, so mask the count before the 32-bit shift.
                self.bytes(&[if wide { 0x4c } else { 0x44 }, 0x89, 0xd1]);
                if n < 4 {
                    self.bytes(&[0x41, 0x83, 0xe2, (n * 8 - 1) as u8]);
                }
                if op == Shr && n < 4 && signed(t) {
                    self.extend(n, true);
                }
                if matches!(op, Rotl | Rotr) && n < 4 {
                    return Err(bad("narrow integer rotate"));
                }
                let ext = match op {
                    Shl => 4,
                    Shr if signed(t) => 7,
                    Shr => 5,
                    Rotl => 0,
                    _ => 1,
                };
                self.bytes(&[if wide { 0x49 } else { 0x41 }, 0xd3, 0xc0 | (ext << 3) | 3]);
            }
        } else {
            let (arm, x86) = match op {
                Add => (0x0b0a016b, 1),
                Sub => (0x4b0a016b, 0x29),
                Mul => (0x1b0a7d6b, 0xaf),
                And => (0x0a0a016b, 0x21),
                Or => (0x2a0a016b, 9),
                Xor => (0x4a0a016b, 0x31),
                _ => return Err(bad("unsupported integer binary")),
            };
            if self.arm {
                self.word(sf | arm)
            } else if op == Mul {
                self.bytes(&[rex, 15, x86, 0xda])
            } else {
                self.bytes(&[rex, x86, 0xd3])
            }
        }
        // A narrow result keeps only the low bits of the width, as the wrapping
        // arithmetic of the IR requires.
        if n < 4 {
            if self.arm {
                self.word(if n == 1 { 0x53001d6b } else { 0x53003d6b })
            } else if !self.arm {
                self.bytes(&[0x45, 15, if n == 1 { 0xb6 } else { 0xb7 }, 0xdb])
            }
        }
        self.mem(false, Local, d, 11, 8, false);
        Ok(())
    }
    fn vector(&mut self, op: SimdBinaryOp) -> Result<()> {
        use SimdBinaryOp::*;
        use SimdLaneShape::*;
        let (arm, opcode) = match op {
            V128And => (0x4e211c00, 0xdb),
            V128Or => (0x4ea11c00, 0xeb),
            V128Xor => (0x6e211c00, 0xef),
            Add(s) | Sub(s) | Mul(s) | Div(s) if s.is_float() => {
                let (a, x) = match op {
                    Add(_) => (0x4e21d400, 0x58),
                    Sub(_) => (0x4ea1d400, 0x5c),
                    Mul(_) => (0x6e21dc00, 0x59),
                    _ => (0x6e21fc00, 0x5e),
                };
                if self.arm {
                    self.word(a | if s == F64x2 { 1 << 22 } else { 0 })
                } else {
                    if s == F64x2 {
                        self.code.push(0x66)
                    }
                    self.bytes(&[15, x, 0xc1])
                }
                return Ok(());
            }
            Add(s) | Sub(s) => {
                let k = (16 / s.lane_count()).trailing_zeros();
                if matches!(op, Add(_)) {
                    (0x4e218400 | (k << 22), [0xfc, 0xfd, 0xfe, 0xd4][k as usize])
                } else {
                    (0x6e218400 | (k << 22), 0xf8 + k as u8)
                }
            }
            Mul(I16x8) => (0x4e619c00, 0xd5),
            Mul(I32x4) => {
                if self.arm {
                    self.word(0x4ea19c00)
                } else {
                    // SSE2 pmuludq on even/odd lanes; interleave low products.
                    for bytes in [[0x6f, 0xd0], [0xf4, 0xc1], [0x73, 0xda]] {
                        self.bytes(&[0x66, 15, bytes[0], bytes[1]])
                    }
                    self.bytes(&[
                        4, 0x66, 15, 0x73, 0xd9, 4, 0x66, 15, 0xf4, 0xd1, 0x66, 15, 0x70, 0xc0,
                        0x88, 0x66, 15, 0x70, 0xd2, 0x88, 0x66, 15, 0x62, 0xc2,
                    ])
                }
                return Ok(());
            }
            _ => return Err(bad("unsupported SIMD binary")),
        };
        if self.arm {
            self.word(arm)
        } else {
            self.bytes(&[0x66, 15, opcode, 0xc1])
        }
        Ok(())
    }
}
