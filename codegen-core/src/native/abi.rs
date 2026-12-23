use super::*;
use njvm_ir::{AbiStructLayout, CallCSig};
use AbiType::*;

/// Register indices are relative to the ABI's argument or result bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Gp(u8),
    Fp(u8),
    Stack(u32),
    Sret,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub place: Place,
    pub offset: u32,
    pub bytes: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argument {
    pub pieces: Vec<Piece>,
    /// AAPCS64 caller-owned copy, addressed relative to outgoing SP.
    pub copy: Option<u32>,
    pub size: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub args: Vec<Argument>,
    pub result: Vec<Piece>,
    pub frame: u32,
    pub xmm: Option<u8>,
}

pub(super) fn round(n: u32, a: u32) -> u32 {
    (n + a - 1) & !(a - 1)
}
fn layout(ls: &[AbiStructLayout], t: AbiType) -> Result<(u32, u32)> {
    let n = match t {
        Void => return Err(bad("void argument")),
        I8 | U8 => 1,
        I16 | U16 => 2,
        I32 | U32 | F32 => 4,
        V128 => 16,
        Struct(id) => {
            let l = ls.get(id.0 as usize).ok_or(bad("unknown struct"))?;
            if l.size == 0 || l.size > 65536 || !l.align.is_power_of_two() || l.align > 16 {
                return Err(bad("unsupported aggregate size or alignment"));
            }
            return Ok((l.size, l.align));
        }
        _ => 8,
    };
    Ok((n, n))
}
#[derive(Default)]
struct Fields {
    integer: [bool; 2],
    occupied: [bool; 2],
    vector: bool,
    packed: bool,
    homogeneous: Option<AbiType>,
    mixed: bool,
    leaves: u32,
}
impl Fields {
    fn scan(&mut self, ls: &[AbiStructLayout], t: AbiType, base: u32, depth: u32) -> Result<()> {
        let (n, a) = layout(ls, t)?;
        self.packed |= base % a != 0;
        if let Struct(id) = t {
            if depth > 64 || self.leaves > 65536 {
                return Err(bad("recursive or excessive layout"));
            }
            let fields = &ls[id.0 as usize].fields;
            if fields.is_empty() {
                return Err(bad("missing ABI fields"));
            }
            for f in fields {
                if f.offset.saturating_add(layout(ls, f.ty)?.0) > n {
                    return Err(bad("field outside aggregate"));
                }
                self.scan(ls, f.ty, base + f.offset, depth + 1)?
            }
            return Ok(());
        }
        self.leaves += 1;
        let fp = matches!(t, F32 | F64 | V128);
        self.mixed |= !fp || *self.homogeneous.get_or_insert(t) != t;
        self.vector |= t == V128;
        for i in base / 8..=(base + n - 1) / 8 {
            if i < 2 {
                self.integer[i as usize] |= !fp;
                self.occupied[i as usize] = true
            }
        }
        Ok(())
    }
}
// None means MEMORY on SysV, or an indirect argument/result on AAPCS64.
fn classes(ls: &[AbiStructLayout], t: AbiType, arm: bool) -> Result<Option<Vec<Piece>>> {
    let (n, _) = layout(ls, t)?;
    let mut fields = Fields::default();
    fields.scan(ls, t, 0, 0)?;
    let mut pieces = Vec::new();
    let (mut g, mut v) = (0, 0);
    let mut push = |fp: bool, offset, bytes| {
        let place = if fp {
            v += 1;
            Place::Fp(v - 1)
        } else {
            g += 1;
            Place::Gp(g - 1)
        };
        pieces.push(Piece {
            place,
            offset,
            bytes,
        })
    };
    if arm && !fields.mixed {
        let unit = layout(ls, fields.homogeneous.unwrap())?.0;
        if n % unit == 0 && n / unit <= 4 && n / unit <= fields.leaves {
            for i in 0..n / unit {
                push(true, i * unit, unit)
            }
            return Ok(Some(pieces));
        }
    }
    if n > 16 || (!arm && fields.packed) {
        return Ok(None);
    }
    // SSEUP shares the preceding XMM lane (unless merged with INTEGER).
    if !arm && fields.vector && !fields.integer[0] && !fields.integer[1] {
        push(true, 0, 16)
    } else {
        for i in 0..n.div_ceil(8) {
            if arm || fields.occupied[i as usize] {
                push(
                    !arm && !fields.integer[i as usize],
                    i * 8,
                    (n - i * 8).min(8),
                )
            }
        }
    }
    Ok(Some(pieces))
}

/// Classify a complete call-site signature, including its variadic tail.
pub fn classify(abi: TargetAbi, ls: &[AbiStructLayout], sig: &CallCSig) -> Result<Plan> {
    let arm = match abi {
        TargetAbi::Aapcs64Linux => true,
        TargetAbi::SysV => false,
        _ => return Err(bad("unsupported C ABI")),
    };
    if sig.params.len() > 65535
        || sig
            .fixed_args
            .is_some_and(|n| n as usize > sig.params.len())
    {
        return Err(bad("bad argument count"));
    }
    let mut gp = 0;
    let mut fp = 0;
    let mut stack = 0;
    let result = if sig.ret == Void {
        Vec::new()
    } else if let Some(p) = classes(ls, sig.ret, arm)? {
        p
    } else {
        gp = u8::from(!arm);
        vec![Piece {
            place: Place::Sret,
            offset: 0,
            bytes: 8,
        }]
    };
    let mut args = Vec::new();
    for (i, &raw) in sig.params.iter().enumerate() {
        // C default promotions affect both register width and stack slots.
        let t = if sig.fixed_args.is_some_and(|n| i >= n as usize) {
            match raw {
                F32 => F64,
                I8 | U8 | I16 | U16 => I32,
                _ => raw,
            }
        } else {
            raw
        };
        let (size, align) = layout(ls, t)?;
        let c = classes(ls, t, arm)?;
        let indirect = arm && c.is_none();
        let mut pieces = if indirect {
            vec![Piece {
                place: Place::Gp(0),
                offset: 0,
                bytes: 8,
            }]
        } else {
            c.unwrap_or_default()
        };
        let ng = pieces
            .iter()
            .filter(|p| matches!(p.place, Place::Gp(_)))
            .count() as u8;
        let nf = pieces.len() as u8 - ng;
        if arm && ng > 0 && align == 16 && !indirect {
            gp = (gp + 1) & !1
        }
        if !pieces.is_empty() && gp + ng <= if arm { 8 } else { 6 } && fp + nf <= 8 {
            for p in &mut pieces {
                match &mut p.place {
                    Place::Gp(i) => *i += gp,
                    Place::Fp(i) => *i += fp,
                    _ => unreachable!(),
                }
            }
            gp += ng;
            fp += nf;
        } else {
            // SysV rolls back both banks; ARM exhausts the failing bank.
            if arm {
                if ng > 0 {
                    gp = 8
                } else {
                    fp = 8
                }
            }
            let bytes = if indirect { 8 } else { size };
            stack = round(stack, if indirect { 8 } else { align.max(8) });
            pieces = vec![Piece {
                place: Place::Stack(stack),
                offset: 0,
                bytes,
            }];
            stack = stack
                .checked_add(round(bytes, 8))
                .ok_or(bad("frame overflow"))?;
        }
        args.push(Argument {
            pieces,
            size,
            copy: indirect.then_some(0),
        });
    }
    for a in &mut args {
        if a.copy.is_some() {
            stack = round(stack, 16);
            a.copy = Some(stack);
            stack = stack
                .checked_add(round(a.size, 16))
                .ok_or(bad("frame overflow"))?
        }
    }
    Ok(Plan {
        args,
        result,
        frame: round(stack, 16),
        xmm: (!arm && sig.fixed_args.is_some()).then_some(fp),
    })
}
