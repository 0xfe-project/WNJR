//! SSA operands are already evaluated. Scratch registers are never live on edges.
use super::*;
use njvm_ir::{BinaryOp, SimdBinaryOp, SimdLaneShape, Type};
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
                self.bytes(&[if n == 8 { 0xf2 } else { 0xf3 }, 15, x86, 0xc1])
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
        } else if op == Div && matches!(t, Type::U32 | Type::U64) {
            // wcc's stdarg helpers round addresses using unsigned division.
            if self.arm {
                self.word(sf | 0x1aca096b); // udiv w11, w11, w10 (or x)
            } else {
                // Both operands are in scratch registers. Divide rdx:rax by
                // r10 and move the quotient back to r11.
                self.bytes(&[rex & !1, 0x89, 0xd8, 0x31, 0xd2]);
                self.bytes(&[rex & !4, 0xf7, 0xf2, rex & !4, 0x89, 0xc3]);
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
            if n < 4 {
                if self.arm {
                    self.word(if n == 1 { 0x53001d6b } else { 0x53003d6b })
                } else {
                    self.bytes(&[0x45, 15, if n == 1 { 0xb6 } else { 0xb7 }, 0xdb])
                }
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
