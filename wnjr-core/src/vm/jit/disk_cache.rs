//! Wasm declarations, ABI and runtime bindings for the native disk cache.
use crate::collections;
use crate::config::Config;
use crate::error::WasmError;
use crate::module::Module;
use crate::vm::jit::arch::common::types::HostSymbol;
use crate::vm::jit::backend::BackendConfig;
use crate::vm::jit::entities::ModuleInst;
use crate::vm::jit::machine::machine_ir::{MachineConstId, MachineModuleAbi};
use crate::vm::jit::runtime::code::{
    AlignedConstData, CompiledNativeModule, EffectiveMemoryFacts, NativeRootEntry,
    PrecompiledModule,
};
use crate::vm::jit::runtime::code_buf::CodeBuffer;
use jit_core::disk_cache as cache;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tracked_alloc::sync::Arc;
type CacheKey = cache::CacheKey<BackendConfig, Config>;
pub(crate) type NativeCacheImage = cache::NativeCacheImage<MachineModuleAbi>;
#[derive(Clone, Debug)]
pub(crate) struct CacheIdentity {
    path: PathBuf,
    key: CacheKey,
    pub(crate) declarations: std::boxed::Box<Module>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    key: CacheKey,
    memory_facts: EffectiveMemoryFacts,
    module: Module,
    image: NativeCacheImage,
}

fn load(
    image: &NativeCacheImage,
    backend: BackendConfig,
    config: &Config,
) -> Result<PrecompiledModule, WasmError> {
    let mut aligned_consts = collections::Vec::with_capacity(image.consts.len());
    for record in &image.consts {
        aligned_consts.push(AlignedConstData::new(record)?);
    }
    let frames = image.abi.functions.iter().map(|runtime| {
        (
            u64::from(runtime.total_frame_slots) * 8,
            u64::from(runtime.frame_prefix_slots),
        )
    });
    let executable = image.load(
        config.get_code_arena_bytes(),
        frames,
        |index| aligned_consts[index].as_ptr() as u64,
        host_symbol_address,
    )?;
    let compiled = Arc::new(
        CompiledNativeModule::from_streamed(backend, image.abi.clone(), aligned_consts)
            .with_code_buffer(executable),
    );
    compiled.publish_local_call_infos(unsafe { compiled.code_ptr(image.function_info_offset) });
    let mut entries = collections::Vec::with_capacity(image.functions.len());
    for function in &image.functions {
        if let Some(function) = function {
            let entry = unsafe {
                core::mem::transmute::<*const u8, NativeRootEntry>(
                    compiled.code_ptr(function.entry_offset),
                )
            };
            entries.push(Some(entry));
        } else {
            entries.push(None);
        }
    }
    Ok(PrecompiledModule {
        compiled,
        entries,
        memory_facts: EffectiveMemoryFacts {
            use_guard_pages: false,
            memory0_shared: None,
        },
    })
}

fn host_symbol_address(symbol: HostSymbol) -> Option<u64> {
    Some(crate::vm::jit::arch::resolve_host_symbol(symbol))
}

/// Prepare a parsed `Module` whose compiled native image will be written to `aot_path`
/// upon compilation (used by `wnjr-cli compile <in.wasm> -o <out.cwasm>`).
pub(crate) fn module_for_aot_output(
    name: &str,
    wasm: &[u8],
    config: &Config,
    aot_path: PathBuf,
) -> Result<Module, WasmError> {
    let key = cache::cache_key(wasm, super::build::backend_for_config(config), *config)?
        .map(|(k, _)| k)
        .ok_or_else(|| WasmError::invalid("unable to build AOT cache key on this target"))?;
    let mut module = Module::new(name, wasm)?;
    module.disk_cache = Some(CacheIdentity {
        path: aot_path,
        key,
        declarations: std::boxed::Box::new(module.clone()),
    });
    Ok(module)
}

/// Load a precompiled native AOT image (`.cwasm` / `WNJRNAT1`) produced by
/// `module_for_aot_output` directly into executable memory without JIT compilation.
pub(crate) fn load_precompiled_file(
    aot_path: &std::path::Path,
    config: &Config,
) -> Result<Module, WasmError> {
    let mut cached = cache::read::<CacheFile>(aot_path)
        .ok_or_else(|| WasmError::invalid("invalid or unreadable precompiled WNJR AOT image"))?;
    let expected_backend = super::build::backend_for_config(config);
    if cached.key.backend != expected_backend || !valid_declarations(&cached) {
        return Err(WasmError::invalid(
            "precompiled WNJR AOT image does not match current target/config",
        ));
    }
    let mut precompiled = load(&cached.image, cached.key.backend, config)?;
    precompiled.memory_facts = cached.memory_facts;
    *cached.module.code.lock() = Some(precompiled);
    crate::vm::jit::build::set_native_stats(0, 0, 0, 0);
    Ok(cached.module)
}

pub(crate) fn module(name: &str, wasm: &[u8], config: &Config) -> Result<Module, WasmError> {
    let Some((key, path)) =
        cache::cache_key(wasm, super::build::backend_for_config(config), *config)?
    else {
        return Module::new(name, wasm);
    };
    if let Some(mut cached) = cache::read::<CacheFile>(&path) {
        if cached.key == key && valid_declarations(&cached) {
            if let Ok(mut precompiled) = load(&cached.image, key.backend, config) {
                precompiled.memory_facts = cached.memory_facts;
                cached.module.disk_cache = Some(CacheIdentity {
                    path,
                    key,
                    declarations: std::boxed::Box::new(cached.module.clone()),
                });
                *cached.module.code.lock() = Some(precompiled);
                crate::vm::jit::build::set_native_stats(0, 0, 0, 0);
                return Ok(cached.module);
            }
        }
    }
    let mut module = Module::new(name, wasm)?;
    module.disk_cache = Some(CacheIdentity {
        path,
        key,
        declarations: std::boxed::Box::new(module.clone()),
    });
    Ok(module)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn save(
    module: &ModuleInst,
    memory_facts: EffectiveMemoryFacts,
    mut image: NativeCacheImage,
    executable: &CodeBuffer,
    consts: &[AlignedConstData],
    abi: &MachineModuleAbi,
    function_info_offset: usize,
) {
    let Some(identity) = module.disk_cache.as_ref() else {
        return;
    };
    let debug = std::env::var_os("WNJR_CACHE_DEBUG").is_some();
    if debug {
        std::eprintln!("wnjr-cache: saving {}", identity.path.display());
    }
    let declarations = (*identity.declarations).clone();
    image.abi = abi.clone();
    image.consts = consts
        .iter()
        .enumerate()
        .map(|(index, record)| record.cache_record(MachineConstId(index as u32)))
        .collect();
    let addresses: collections::Vec<_> =
        consts.iter().map(|record| record.as_ptr() as u64).collect();
    if !image.finalize(executable, function_info_offset, &addresses) {
        return;
    }
    let file = CacheFile {
        key: identity.key.clone(),
        memory_facts,
        module: declarations,
        image,
    };
    cache::save(&identity.path, &file);
}

fn valid_declarations(file: &CacheFile) -> bool {
    if file.image.abi.functions.len() != file.module.functions.len()
        || file.image.functions.len() != file.module.functions.len()
    {
        return false;
    }
    for (index, function) in file.module.functions.iter().enumerate() {
        if function.spec().is_some() != file.image.functions[index].is_some() {
            return false;
        }
    }
    true
}
