use crate::collections;

use crate::{
    error::WasmError,
    vm::{
        jit::arch::{resolve_host_symbol, CompiledArchEntry},
        jit::entities::ModuleInst,
        jit::runtime::{
            code::{CompiledNativeModule, NativeRootEntry},
            dispatch_view::NativeLocalCallInfo64,
        },
    },
};

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use crate::vm::jit::runtime::trap_signal;
use codegen_core::arch::common::helpers::page_align_function;
#[cfg(debug_assertions)]
use codegen_core::arch::common::types::DebugRegion;

struct EmittedFunction64 {
    text_offset: usize,
    text_len: usize,
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    body_local_error_offset: usize,
    #[cfg(debug_assertions)]
    debug_regions: collections::Vec<DebugRegion>,
}

type NativeFunctionInfo64 = NativeLocalCallInfo64;
const NATIVE_FUNCTION_INFO64_SIZE: usize = core::mem::size_of::<NativeFunctionInfo64>();

pub(crate) fn compile_module_64(
    module: &ModuleInst,
    compiled: &CompiledNativeModule,
) -> Result<collections::Vec<Option<CompiledArchEntry>>, WasmError> {
    let mut artifacts = collections::Vec::with_capacity(compiled.module().functions.len());
    for function in &compiled.module().functions {
        artifacts.push(codegen_core::arch::compile_function(compiled, function)?);
    }

    let mut base_offsets = collections::Vec::with_capacity(artifacts.len());
    let mut running_offset = 0usize;
    for artifact in &artifacts {
        running_offset = page_align_function(running_offset, artifact.text.len());
        base_offsets.push(running_offset);
        running_offset = running_offset.saturating_add(artifact.text.len());
    }
    let function_info_table_offset = running_offset;

    let base_ptr = {
        let executable = module
            .native_code_buffer()
            .map_err(|err| WasmError::internal(err))?;
        let needed = function_info_table_offset
            .saturating_add(compiled.abi().functions.len() * NATIVE_FUNCTION_INFO64_SIZE);
        if needed > executable.capacity() {
            return Err(crate::vm::jit::code_arena_exhausted());
        }
        executable.as_ptr()
    };
    let mut internal_entry_addrs = collections::Vec::with_capacity(artifacts.len());
    for (i, base_offset) in base_offsets.iter().enumerate() {
        internal_entry_addrs.push(unsafe {
            base_ptr.add(*base_offset + artifacts[i].internal_entry_offset)
        } as usize);
    }

    for (index, artifact) in artifacts.iter_mut().enumerate() {
        let function_base = base_offsets[index];
        for patch in &artifact.local_ptr_patches {
            jit_core::reloc::patch_local(
                &mut artifact.text,
                0,
                base_ptr as usize + function_base,
                *patch,
            )?;
        }
        for patch in &artifact.direct_call_patches {
            let callee_addr = *internal_entry_addrs
                .get(patch.callee.0 as usize)
                .ok_or_else(|| WasmError::internal("direct callee address is out of range"))?;
            let function_addr_base = (base_ptr as usize)
                .checked_add(function_base)
                .ok_or_else(|| WasmError::internal("direct-call function base overflow"))?;
            jit_core::reloc::patch_direct_call(
                &mut artifact.text,
                0,
                function_addr_base,
                patch.site,
                callee_addr,
            )?;
        }
        #[cfg(not(target_arch = "aarch64"))]
        for patch in &artifact.host_symbol_patches {
            let addr = resolve_host_symbol(patch.symbol);
            artifact.text.patch_u64(patch.literal_offset, addr);
        }
    }

    let mut function_info_bytes =
        collections::Vec::with_capacity(artifacts.len() * NATIVE_FUNCTION_INFO64_SIZE);
    for (func_idx, runtime) in compiled.abi().functions.iter().enumerate() {
        let info = NativeFunctionInfo64 {
            entry: *internal_entry_addrs
                .get(func_idx)
                .ok_or_else(|| WasmError::internal("function entry is out of range"))?
                as u64,
            total_frame_bytes: u64::from(runtime.total_frame_slots) * 8,
            frame_prefix_slots: u64::from(runtime.frame_prefix_slots),
        };
        function_info_bytes.extend_from_slice(&info.entry.to_le_bytes());
        function_info_bytes.extend_from_slice(&info.total_frame_bytes.to_le_bytes());
        function_info_bytes.extend_from_slice(&info.frame_prefix_slots.to_le_bytes());
    }

    let mut executable = module
        .native_code_buffer()
        .map_err(|err| WasmError::internal(err))?;
    executable.begin_write();
    executable.reset();

    let written_start = executable.len();
    #[cfg(target_arch = "aarch64")]
    let mut pending_arm64_host_patches = collections::Vec::new();
    #[cfg(target_arch = "aarch64")]
    let mut pending_arm64_const_patches = collections::Vec::new();
    let mut emitted = collections::Vec::with_capacity(artifacts.len());
    for (func_idx, artifact) in artifacts.into_iter().enumerate() {
        let current = executable.len() - written_start;
        let expected = base_offsets[func_idx];
        debug_assert!(expected >= current);
        let padding = expected - current;
        if padding > 0 {
            crate::vm::jit::arch::dispatch_emit_nop_padding(&mut executable, padding);
        }
        let text_bytes = artifact.text.finish();
        let text_len = text_bytes.len();
        let text_offset = executable.emit_bytes(&text_bytes);
        #[cfg(target_arch = "aarch64")]
        {
            for patch in &artifact.host_symbol_patches {
                pending_arm64_host_patches.push((text_offset, *patch));
            }
            for patch in &artifact.const_pool_patches {
                pending_arm64_const_patches.push((text_offset, *patch));
            }
        }
        emitted.push(EmittedFunction64 {
            text_offset,
            text_len,
            #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
            body_local_error_offset: artifact.body_local_error_offset,
            #[cfg(debug_assertions)]
            debug_regions: artifact.debug_regions,
        });
    }
    executable.emit_bytes(&function_info_bytes);
    #[cfg(target_arch = "aarch64")]
    {
        let mut linker = jit_core::reloc::ObjectLinker::new(&mut executable);
        for (function_base, patch) in &pending_arm64_host_patches {
            let addr = resolve_host_symbol(patch.symbol) as usize;
            let off = (function_base + patch.literal_offset) as u64;
            linker
                .apply(
                    0,
                    &codegen_core::Relocation {
                        section: codegen_core::SectionId(0),
                        offset: off,
                        kind: codegen_core::RelocKind::Arm64GotAdrpPage21,
                        target: codegen_core::RelocTarget::ExternSymbol(
                            codegen_core::ExternSymbolId(0),
                        ),
                        addend: 0,
                    },
                    addr,
                )
                .map_err(WasmError::from)?;
            linker
                .apply(
                    0,
                    &codegen_core::Relocation {
                        section: codegen_core::SectionId(0),
                        offset: off + 4,
                        kind: codegen_core::RelocKind::Arm64GotLdPageOff12,
                        target: codegen_core::RelocTarget::ExternSymbol(
                            codegen_core::ExternSymbolId(0),
                        ),
                        addend: 0,
                    },
                    addr,
                )
                .map_err(WasmError::from)?;
        }
        for (function_base, patch) in &pending_arm64_const_patches {
            let addr = patch.old_address as usize;
            let off = (function_base + patch.literal_offset) as u64;
            linker
                .apply(
                    0,
                    &codegen_core::Relocation {
                        section: codegen_core::SectionId(0),
                        offset: off,
                        kind: codegen_core::RelocKind::Arm64AdrpPage21,
                        target: codegen_core::RelocTarget::LocalSymbol(codegen_core::SymbolId(0)),
                        addend: 0,
                    },
                    addr,
                )
                .map_err(WasmError::from)?;
            linker
                .apply(
                    0,
                    &codegen_core::Relocation {
                        section: codegen_core::SectionId(0),
                        offset: off + 4,
                        kind: codegen_core::RelocKind::Arm64AddPageOff12,
                        target: codegen_core::RelocTarget::LocalSymbol(codegen_core::SymbolId(0)),
                        addend: 0,
                    },
                    addr,
                )
                .map_err(WasmError::from)?;
        }
    }
    let written_len = executable.len().saturating_sub(written_start);
    executable.finish_write(written_start, written_len);
    compiled
        .publish_local_call_infos(unsafe { executable.as_ptr().add(function_info_table_offset) });

    let mut entries = collections::Vec::with_capacity(emitted.len());
    for ef in &emitted {
        entries.push(Some(CompiledArchEntry {
            entry: unsafe { executable.fn_ptr::<NativeRootEntry>(ef.text_offset) },
            text_len: ef.text_len,
            #[cfg(debug_assertions)]
            debug_regions: ef.debug_regions.clone(),
        }));
    }

    #[cfg(debug_assertions)]
    {
        let module_name = &module.name;
        for (func_idx, ef) in emitted.iter().enumerate() {
            let func_base = unsafe { base_ptr.add(base_offsets[func_idx]) };
            for region in &ef.debug_regions {
                if region.len > 0 {
                    let region_start = unsafe { func_base.add(region.offset) };
                    let code_bytes =
                        unsafe { core::slice::from_raw_parts(region_start, region.len) };
                    let symbol = tracked_alloc::format!(
                        "jit::{}::func{}::{}",
                        module_name,
                        func_idx,
                        region.label
                    );
                    crate::vm::jit::debug::jitdump::record_function(
                        region_start,
                        code_bytes,
                        &symbol,
                    );
                }
            }
        }
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    {
        let ranges: collections::Vec<_> = emitted
            .iter()
            .enumerate()
            .map(|(func_idx, ef)| {
                let func_start = unsafe { base_ptr.add(base_offsets[func_idx]) } as usize;
                let func_end = func_start + ef.text_len;
                let body_local_error = func_start + ef.body_local_error_offset;
                (func_start, func_end, body_local_error)
            })
            .collect();
        trap_signal::register_jit_ranges(&ranges);
    }

    Ok(entries)
}
