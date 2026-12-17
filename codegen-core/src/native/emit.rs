use super::*;
// Scratch: r10/x10 pointer, r11/x11 data, x12 address expansion.
// r12/x19 is the preserved local-slot base. SP is always call-aligned.
#[derive(Clone, Copy)]
pub(super) enum Base {
    Sp,
    Local,
    Ptr,
}
use Base::*;
impl Emitter<'_> {
    pub(super) fn bytes(&mut self, b: &[u8]) {
        self.code.extend_from_slice(b)
    }
    pub(super) fn word(&mut self, x: u32) {
        self.bytes(&x.to_le_bytes())
    }
    pub(super) fn enter(&mut self) {
        if self.arm {
            self.word(0xa9bf7bf3);
            self.word(0xaa0003f3)
        } else {
            self.bytes(&[0x41, 0x54, 0x49, 0x89, 0xfc])
        }
    }
    pub(super) fn leave(&mut self) {
        if self.arm {
            self.word(0xa8c17bf3);
            self.word(0xd65f03c0)
        } else {
            self.bytes(&[0x41, 0x5c, 0xc3])
        }
    }
    pub(super) fn adjust(&mut self, n: u32, allocate: bool) {
        if self.arm {
            self.arm_addr(31, 31, n, allocate)
        } else {
            self.bytes(&[0x48, 0x81, if allocate { 0xec } else { 0xc4 }]);
            self.word(n)
        }
    }
    fn arm_addr(&mut self, d: u32, b: u32, n: u32, sub: bool) {
        let op = if sub { 0xd1000000 } else { 0x91000000 };
        self.word(op | ((n & 4095) << 10) | (b << 5) | d);
        let mut hi = n >> 12;
        while hi > 0 {
            let k = hi.min(4095);
            self.word(op | 1 << 22 | k << 10 | d << 5 | d);
            hi -= k
        }
    }
    pub(super) fn addr(&mut self, off: u32) {
        if self.arm {
            self.arm_addr(11, 31, off, false)
        } else {
            self.bytes(&[0x4c, 0x8d, 0x9c, 0x24]);
            self.word(off)
        }
    }
    pub(super) fn literal(&mut self, x: u64) {
        if self.arm {
            for i in 0..4 {
                self.word(
                    if i == 0 { 0xd2800000 } else { 0xf2800000 }
                        | i << 21
                        | (((x >> (16 * i)) as u32 & 65535) << 5)
                        | 11,
                )
            }
        } else {
            self.bytes(&[0x49, 0xbb]);
            self.bytes(&x.to_le_bytes())
        }
    }
    pub(super) fn pointer(&mut self, slot: u32, off: u32) {
        self.mem(true, Sp, slot, 10, 8, false);
        if off != 0 {
            if self.arm {
                self.arm_addr(10, 10, off, false)
            } else {
                self.literal(off as u64);
                self.bytes(&[0x4d, 0x01, 0xda])
            }
        }
    }
    // Emit exactly one native memory operation, with no VM context or trap path.
    pub(super) fn mem(&mut self, load: bool, base: Base, off: u32, r: u8, n: u32, fp: bool) {
        if self.arm {
            let mut b = match base {
                Sp => 31,
                Local => 19,
                Ptr => 10,
            };
            let mut imm = off / n;
            if imm > 4095 || off % n != 0 {
                self.arm_addr(12, b, off, false);
                b = 12;
                imm = 0
            }
            let op = match (fp, n) {
                (true, 16) => 0x3d800000,
                (true, 8) => 0xfd000000,
                (true, 4) => 0xbd000000,
                (false, 8) => 0xf9000000,
                (false, 4) => 0xb9000000,
                (false, 2) => 0x79000000,
                (false, 1) => 0x39000000,
                _ => unreachable!(),
            };
            self.word(op | (load as u32) << 22 | imm << 10 | b << 5 | r as u32);
        } else {
            let b = match base {
                Sp => 4,
                Local => 12,
                Ptr => 10,
            };
            if fp {
                self.code.push(if n == 8 { 0xf2 } else { 0xf3 })
            } else if n == 2 && !load {
                self.code.push(0x66)
            }
            let rex = 0x40 | ((!fp && n == 8) as u8) << 3 | (r >> 3) << 2 | (b >> 3);
            if rex != 0x40 || (!fp && n == 1) {
                self.code.push(rex)
            }
            if fp {
                self.bytes(&[
                    15,
                    if n == 16 {
                        if load {
                            0x6f
                        } else {
                            0x7f
                        }
                    } else if load {
                        0x10
                    } else {
                        0x11
                    },
                ])
            } else if load && n < 4 {
                self.bytes(&[15, if n == 1 { 0xb6 } else { 0xb7 }])
            } else {
                self.code.push(if load {
                    0x8b
                } else if n == 1 {
                    0x88
                } else {
                    0x89
                })
            }
            self.code.push(0x80 | (r & 7) << 3 | (b & 7));
            if b & 7 == 4 {
                self.code.push(0x24)
            }
            self.word(off);
        }
    }
    pub(super) fn extend(&mut self, n: u32, signed: bool) {
        match (self.arm, n, signed) {
            (true, 1, true) => self.word(0x93401d6b),
            (true, 2, true) => self.word(0x93403d6b),
            (false, 1, true) => self.bytes(&[0x4d, 15, 0xbe, 0xdb]),
            (false, 2, true) => self.bytes(&[0x4d, 15, 0xbf, 0xdb]),
            _ => {}
        }
    }
    pub(super) fn promote_float(&mut self, slot: u32) {
        self.mem(true, Sp, slot, 0, 4, true);
        if self.arm {
            self.word(0x1e22c000)
        } else {
            self.bytes(&[0xf3, 15, 0x5a, 0xc0])
        }
        self.mem(false, Sp, slot, 0, 8, true)
    }
    pub(super) fn copy(&mut self, src: Base, s: u32, dst: Base, d: u32, n: u32) {
        let mut i = 0;
        for w in [8, 4, 2, 1] {
            while n - i >= w {
                self.mem(true, src, s + i, 11, w, false);
                self.mem(false, dst, d + i, 11, w, false);
                i += w
            }
        }
    }
    fn reloc(&mut self, target: RelocTarget, kind: RelocKind) {
        self.relocs.push(Relocation {
            section: SectionId(0),
            offset: self.code.len() as u64,
            kind,
            target,
            addend: if self.arm { 0 } else { -4 },
        })
    }
    pub(super) fn global(&mut self, id: ExternSymbolId) {
        if self.arm {
            self.reloc(RelocTarget::ExternSymbol(id), RelocKind::Arm64GotAdrpPage21);
            self.word(0x9000000b);
            self.reloc(
                RelocTarget::ExternSymbol(id),
                RelocKind::Arm64GotLdPageOff12,
            );
            self.word(0xf940016b)
        } else {
            self.bytes(&[0x4c, 0x8b, 0x1d]);
            self.reloc(RelocTarget::ExternSymbol(id), RelocKind::X64GotPcRel32);
            self.word(0)
        }
    }
    pub(super) fn invoke(&mut self, id: Option<RelocTarget>, xmm: Option<u8>) {
        if let Some(n) = xmm {
            self.bytes(&[0xb0, n])
        }
        match (self.arm, id) {
            (true, Some(i)) => {
                self.reloc(i, RelocKind::Arm64Call26);
                self.word(0x94000000)
            }
            (false, Some(i)) => {
                self.code.push(0xe8);
                self.reloc(i, RelocKind::X64CallRel32);
                self.word(0)
            }
            (true, None) => self.word(0xd63f0140),
            (false, None) => self.bytes(&[0x41, 0xff, 0xd2]),
        }
    }
}
