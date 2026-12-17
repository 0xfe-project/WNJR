//! Bind wcc's explicit image base and downward-growing C stack before
//! compilation. Pointers returned by libc already name native memory.
use njvm_ir::*;

pub struct Image {
    _memory: Vec<u128>,
    _sp: Box<usize>,
}
fn ptr(address: usize) -> Expr {
    Expr::Const {
        ty: Type::Ptr,
        val: ConstVal::I64(address as i64),
    }
}
fn bind(x: &mut Expr, base: usize, sp: usize) {
    match x {
        Expr::GlobalGet(0) => {
            *x = Expr::Load {
                ty: MemType::Ptr,
                ptr: ptr(sp).boxed(),
                offset: 0,
                align: 0,
            }
        }
        Expr::GlobalGet(1) => *x = ptr(base),
        _ => x.visit_operands_mut(&mut |child| bind(child, base, sp)),
    }
}
fn bulk(m: &mut Module, fill: bool) -> u32 {
    use AbiType::*;
    let sig = m.call_c_sigs.len() as u32;
    m.call_c_sigs.push(CallCSig {
        params: [Ptr, if fill { I32 } else { Ptr }, U64]
            .into_iter()
            .collect(),
        ret: Ptr,
        fixed_args: None,
    });
    let id = m.extern_funcs.len() as u32;
    m.extern_funcs.push(ExternFunc {
        name: if fill { "memset" } else { "memmove" }.into(),
        sig,
    });
    id
}
pub fn prepare(m: &mut Module) -> Result<Option<Image>, String> {
    if m.globals.is_empty() && m.data.is_empty() {
        return Ok(None);
    }
    let [stack, origin] = &m.globals[..] else {
        return Err("expected Native64 stack and image base; rebuild with current wcc".into());
    };
    let InitExpr::Const(ConstVal::I64(top)) = stack.init else {
        return Err("invalid stack initializer".into());
    };
    let [mem] = &m.memories[..] else {
        return Err("expected one memory".into());
    };
    let size = mem.min as usize * 65536;
    if m.stack_pointer != Some(0)
        || stack.ty.ty != Type::Ptr
        || !stack.ty.mutable
        || origin.ty.mutable
        || origin.ty.ty != Type::Ptr
        || origin.init != InitExpr::Const(ConstVal::I64(0))
        || mem.shared
        || top <= 0
        || top as usize > size
        || !m.data_label_fixups.is_empty()
    {
        return Err("unsupported native image".into());
    }
    let mut memory = Vec::<u128>::new();
    memory
        .try_reserve_exact(size / 16)
        .map_err(|e| e.to_string())?;
    memory.resize(size / 16, 0);
    // The allocation is 16-byte aligned and contains exactly size bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(memory.as_mut_ptr().cast::<u8>(), size) };
    for segment in m.data.drain(..) {
        let SegmentMode::Active {
            index: 0,
            offset: InitExpr::Const(ConstVal::I32(off)),
        } = segment.mode
        else {
            return Err("expected active image data".into());
        };
        bytes
            .get_mut(off as u32 as usize..)
            .and_then(|b| b.get_mut(..segment.bytes.len()))
            .ok_or("data outside image")?
            .copy_from_slice(&segment.bytes);
    }
    let base = memory.as_mut_ptr() as usize;
    let mut stack = Box::new(base + top as usize);
    let sp = std::ptr::from_mut(stack.as_mut()) as usize;
    m.globals.clear();
    m.stack_pointer = None;
    let mut helpers = [None; 2];
    for mut f in std::mem::take(&mut m.functions) {
        for mut op in std::mem::take(&mut f.body) {
            computed_goto::for_each_expr_mut(&mut op, &mut |x| bind(x, base, sp));
            let fill = matches!(op, Op::MemoryFill { .. });
            f.body.push(match op {
                Op::GlobalSet { idx: 0, val } => Op::Store {
                    ty: MemType::Ptr,
                    ptr: ptr(sp),
                    val,
                    offset: 0,
                    align: 0,
                },
                Op::MemoryCopy { dest, src, len }
                | Op::MemoryFill {
                    dest,
                    val: src,
                    len,
                } => {
                    let func_idx = *helpers[fill as usize].get_or_insert_with(|| bulk(m, fill));
                    let n = Expr::Convert {
                        from: Type::I32,
                        to: Type::U32,
                        val: len.boxed(),
                    };
                    let size = Expr::Convert {
                        from: Type::U32,
                        to: Type::U64,
                        val: n.boxed(),
                    };
                    Op::CallC {
                        func_idx,
                        sig_override: None,
                        args: [dest, src, size].into_iter().collect(),
                        sret_dst: None,
                        ret_local: None,
                    }
                }
                other => other,
            });
        }
        m.functions.push(f);
    }
    Ok(Some(Image {
        _memory: memory,
        _sp: stack,
    }))
}
