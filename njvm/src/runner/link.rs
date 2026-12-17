use codegen_core::{CompiledObject, RelocTarget, SectionKind};
use jit_core::{code_buf::CodeBuffer, dlsym::HostProcess, reloc::ObjectLinker};

pub fn load(obj: &CompiledObject, host: &HostProcess) -> Result<CodeBuffer, String> {
    let [text] = &obj.sections[..] else {
        return Err("expected one text section".into());
    };
    if text.kind != SectionKind::Text {
        return Err("expected native text".into());
    }
    let externs = obj
        .extern_symbols
        .iter()
        .map(|s| {
            host.resolve(&s.name)
                .ok_or_else(|| format!("unresolved host symbol: {}", s.name))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // ObjectLinker appends at most one 16-byte veneer or GOT slot per
    // relocation, with up to seven bytes of padding.
    let size = obj
        .relocations
        .len()
        .checked_mul(24)
        .and_then(|n| n.checked_add(text.bytes.len()))
        .ok_or("text size overflow")?;
    let mut code = CodeBuffer::with_capacity(size)?;
    code.begin_write();
    code.emit_bytes(&text.bytes);
    let base = code.as_ptr() as usize;
    let mut linker = ObjectLinker::new(&mut code);
    for r in &obj.relocations {
        let address = match r.target {
            RelocTarget::ExternSymbol(id) => externs[id.0 as usize],
            RelocTarget::LocalSymbol(id) => base + obj.symbols[id.0 as usize].offset as usize,
            RelocTarget::SectionOffset { section, offset } if section == text.id => {
                base + offset as usize
            }
            _ => return Err("unsupported relocation section".into()),
        };
        linker.apply(0, r, address).map_err(|e| format!("{e:?}"))?;
    }
    code.finish_write(0, code.len());
    Ok(code)
}
