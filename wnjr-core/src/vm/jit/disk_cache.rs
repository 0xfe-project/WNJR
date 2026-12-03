//! Linux x86_64 native-code disk cache, format V1.
//!
//! Cache files contain executable code and are trusted only after the complete
//! Wasm, current executable, target and compilation configuration all match.
//! SHA-256 detects damaged files; it is not an authentication mechanism.

use crate::collections;
use crate::config::Config;
use crate::error::WasmError;
use crate::module::Module;
use crate::vm::jit::arch::common::types::{DirectCallPatch, DirectCallPatchSite, HostSymbol};
use crate::vm::jit::backend::BackendConfig;
use crate::vm::jit::entities::ModuleInst;
use crate::vm::jit::machine::machine_ir::{MachineConstData, MachineConstId, MachineModuleAbi};
use crate::vm::jit::runtime::code::{
    AlignedConstData, CompiledNativeModule, EffectiveMemoryFacts, NativeRootEntry,
    PrecompiledModule,
};
use crate::vm::jit::runtime::code_buf::CodeBuffer;
use bincode::Options;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use tracked_alloc::sync::Arc;
use tracked_alloc::{format, string::String};

const FORMAT_VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"WNJRNAT1";
const HEADER_LEN: usize = 48;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_FILES: usize = 128;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub(crate) struct CacheIdentity {
    path: PathBuf,
    key: CacheKey,
    pub(crate) declarations: std::boxed::Box<Module>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct CacheKey {
    format_version: u32,
    wasm_hash: [u8; 32],
    executable_hash: [u8; 32],
    target: String,
    backend: BackendConfig,
    config: Config,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    key: CacheKey,
    memory_facts: EffectiveMemoryFacts,
    module: Module,
    image: NativeCacheImage,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct NativeCacheImage {
    text: collections::Vec<u8>,
    function_info_offset: usize,
    functions: collections::Vec<Option<CachedFunction>>,
    local_ptrs: collections::Vec<CachedLocalPtr>,
    direct_calls: collections::Vec<CachedDirectCall>,
    const_ptrs: collections::Vec<CachedConstPtr>,
    host_ptrs: collections::Vec<CachedHostPtr>,
    consts: collections::Vec<MachineConstData>,
    abi: MachineModuleAbi,
    #[serde(skip)]
    old_const_addresses: collections::Vec<(usize, u64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedFunction {
    entry_offset: usize,
    internal_entry_offset: usize,
    trap_offset: usize,
    text_len: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct CachedLocalPtr {
    literal_offset: usize,
    target_offset: usize,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct CachedDirectCall {
    rel32_offset: usize,
    callee: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct CachedConstPtr {
    literal_offset: usize,
    const_id: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct CachedHostPtr {
    literal_offset: usize,
    symbol: HostSymbol,
}

impl NativeCacheImage {
    pub(crate) fn finish_functions(&mut self, len: usize) {
        self.functions.resize(len, None);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture_function(
        &mut self,
        func_idx: usize,
        function_base: usize,
        text_len: usize,
        internal_entry_offset: usize,
        body_local_error_offset: usize,
        local_ptrs: &[crate::vm::jit::arch::common::types::LocalPtrPatch],
        direct_calls: &[DirectCallPatch],
        const_ptrs: &[crate::vm::jit::arch::common::types::ConstPoolPatch],
        host_ptrs: &[crate::vm::jit::arch::common::types::HostSymbolPatch],
    ) {
        if self.functions.len() <= func_idx {
            self.functions.resize(func_idx + 1, None);
        }
        self.functions[func_idx] = Some(CachedFunction {
            entry_offset: function_base,
            internal_entry_offset: function_base + internal_entry_offset,
            trap_offset: function_base + body_local_error_offset,
            text_len,
        });
        self.local_ptrs.extend(local_ptrs.iter().map(|patch| CachedLocalPtr {
            literal_offset: function_base + patch.literal_offset,
            target_offset: function_base + patch.target_offset,
        }));
        for patch in direct_calls {
            let DirectCallPatchSite::X64Rel32 { rel32_offset } = patch.site;
            self.direct_calls.push(CachedDirectCall {
                rel32_offset: function_base + rel32_offset,
                callee: patch.callee.0,
            });
        }
        for patch in const_ptrs {
            let patch_index = self.const_ptrs.len();
            self.const_ptrs.push(CachedConstPtr {
                literal_offset: function_base + patch.literal_offset,
                const_id: patch.const_id.0,
            });
            self.old_const_addresses
                .push((patch_index, patch.old_address));
        }
        self.host_ptrs.extend(host_ptrs.iter().map(|patch| CachedHostPtr {
            literal_offset: function_base + patch.literal_offset,
            symbol: patch.symbol,
        }));
    }

    fn load(
        &self,
        backend: BackendConfig,
        config: &Config,
    ) -> Result<PrecompiledModule, WasmError> {
        if self
            .function_info_offset
            .checked_add(self.functions.len() * 24)
            .is_none_or(|end| end > self.text.len())
            || self.functions.iter().flatten().any(|function| {
                function.entry_offset > self.text.len()
                    || function.internal_entry_offset >= self.text.len()
                    || function.trap_offset >= self.text.len()
                    || function
                        .entry_offset
                        .checked_add(function.text_len)
                        .is_none_or(|end| end > self.text.len())
            })
            || self.local_ptrs.iter().any(|patch| {
                !word_fits(patch.literal_offset, self.text.len())
                    || patch.target_offset >= self.text.len()
            })
            || self.direct_calls.iter().any(|patch| {
                !dword_fits(patch.rel32_offset, self.text.len())
                    || patch.callee as usize >= self.functions.len()
            })
            || self.const_ptrs.iter().any(|patch| {
                !word_fits(patch.literal_offset, self.text.len())
                    || patch.const_id as usize >= self.consts.len()
            })
            || self
                .host_ptrs
                .iter()
                .any(|patch| !word_fits(patch.literal_offset, self.text.len()))
        {
            return Err(WasmError::internal(
                "native disk cache offset is out of range",
            ));
        }

        let mut executable = CodeBuffer::new(config).map_err(WasmError::internal)?;
        executable.begin_write();
        executable.emit_bytes(&self.text);
        if executable.exhausted() {
            return Err(crate::vm::jit::code_arena_exhausted());
        }
        let base = executable.as_ptr() as usize;
        for patch in &self.local_ptrs {
            executable.patch_u64(patch.literal_offset, (base + patch.target_offset) as u64);
        }
        for patch in &self.direct_calls {
            let callee = self.functions[patch.callee as usize]
                .as_ref()
                .ok_or_else(|| WasmError::internal("disk cache direct callee is imported"))?;
            let next = base + patch.rel32_offset + 4;
            let target = base + callee.internal_entry_offset;
            let displacement = target as i64 - next as i64;
            let rel32 = i32::try_from(displacement)
                .map_err(|_| WasmError::internal("disk cache direct call exceeds rel32"))?;
            executable.patch_u32(patch.rel32_offset, rel32 as u32);
        }
        let mut aligned_consts = collections::Vec::with_capacity(self.consts.len());
        for record in &self.consts {
            aligned_consts.push(AlignedConstData::new(record)?);
        }
        for patch in &self.const_ptrs {
            let ptr = aligned_consts[patch.const_id as usize].as_ptr() as u64;
            executable.patch_u64(patch.literal_offset, ptr);
        }
        for patch in &self.host_ptrs {
            executable.patch_u64(patch.literal_offset, host_symbol_address(patch.symbol));
        }
        for (index, runtime) in self.abi.functions.iter().enumerate() {
            let info = self.function_info_offset + index * 24;
            let entry = self.functions[index]
                .as_ref()
                .map(|function| (base + function.internal_entry_offset) as u64)
                .unwrap_or(0);
            executable.patch_u64(info, entry);
            executable.patch_u64(info + 8, u64::from(runtime.total_frame_slots) * 8);
            executable.patch_u64(info + 16, u64::from(runtime.frame_prefix_slots));
        }
        executable.finish_write(0, self.text.len());

        let compiled = Arc::new(
            CompiledNativeModule::from_streamed(backend, self.abi.clone(), aligned_consts)
                .with_code_buffer(executable),
        );
        compiled.publish_local_call_infos(unsafe { compiled.code_ptr(self.function_info_offset) });
        let mut entries = collections::Vec::with_capacity(self.functions.len());
        let mut ranges = collections::Vec::new();
        for function in &self.functions {
            if let Some(function) = function {
                let entry = unsafe {
                    core::mem::transmute::<*const u8, NativeRootEntry>(compiled
                        .code_ptr(function.entry_offset))
                };
                entries.push(Some(entry));
                ranges.push((
                    entry as usize,
                    entry as usize + function.text_len,
                    base + function.trap_offset,
                ));
            } else {
                entries.push(None);
            }
        }
        crate::vm::jit::runtime::trap_signal::register_jit_ranges(&ranges);
        Ok(PrecompiledModule {
            compiled,
            entries,
            memory_facts: EffectiveMemoryFacts {
                use_guard_pages: false,
                memory0_shared: None,
            },
        })
    }
}

fn word_fits(offset: usize, len: usize) -> bool {
    offset.checked_add(8).is_some_and(|end| end <= len)
}

fn dword_fits(offset: usize, len: usize) -> bool {
    offset.checked_add(4).is_some_and(|end| end <= len)
}

fn host_symbol_address(symbol: HostSymbol) -> u64 {
    match symbol {
        HostSymbol::RaiseTrap => {
            crate::vm::jit::runtime::trap::raise_trap as *const () as usize as u64
        }
        HostSymbol::RuntimeCallEntry => {
            crate::vm::jit::runtime::runtime_call::call_runtime_entry_ptr() as usize as u64
        }
        HostSymbol::PreservedEntry => {
            crate::vm::jit::runtime::preserved::preserved_entry as *const () as usize as u64
        }
    }
}

pub(crate) fn module(name: &str, wasm: &[u8], config: &Config) -> Result<Module, WasmError> {
    let Some((key, path)) = cache_key(wasm, config)? else {
        return Module::new(name, wasm);
    };
    if let Some(bytes) = fs::read(&path)
        .ok()
        .filter(|bytes| bytes.len() as u64 <= MAX_FILE_BYTES)
    {
        if let Ok(mut cached) = decode(&bytes, &key) {
            if let Ok(mut precompiled) = cached.image.load(key.backend, config) {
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

fn cache_key(wasm: &[u8], config: &Config) -> Result<Option<(CacheKey, PathBuf)>, WasmError> {
    if std::env::var_os("WNJR_CACHE").is_some_and(|value| value == "0") {
        return Ok(None);
    }
    let Some(directory) = cache_directory() else {
        return Ok(None);
    };
    let Some(executable) = std::env::current_exe()
        .ok()
        .and_then(|path| fs::read(path).ok())
    else {
        return Ok(None);
    };
    let key = CacheKey {
        format_version: FORMAT_VERSION,
        wasm_hash: sha256(wasm),
        executable_hash: sha256(&executable),
        target: format!("{}-{}-sysv", std::env::consts::ARCH, std::env::consts::OS),
        backend: crate::vm::jit::arch::backend_config(),
        config: *config,
    };
    let path = directory.join(format!("{}.wnjr", hex(&sha256(&encode(&key)?))));
    Ok(Some((key, path)))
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
    image.text = executable.as_slice().to_vec();
    image.function_info_offset = function_info_offset;
    image.abi = abi.clone();
    image.consts = consts
        .iter()
        .enumerate()
        .map(|(index, record)| record.cache_record(MachineConstId(index as u32)))
        .collect();
    let old_const_addresses = core::mem::take(&mut image.old_const_addresses);
    for (patch_index, old_address) in old_const_addresses {
        let Some(const_index) = consts
            .iter()
            .position(|record| record.as_ptr() as u64 == old_address)
        else {
            if debug {
                std::eprintln!("wnjr-cache: unresolved const address {old_address:#x}");
            }
            return;
        };
        let Some(patch) = image.const_ptrs.get_mut(patch_index) else {
            return;
        };
        patch.const_id = const_index as u32;
    }
    if debug {
        std::eprintln!(
            "wnjr-cache: relocs local={} direct={} const={} host={}",
            image.local_ptrs.len(),
            image.direct_calls.len(),
            image.const_ptrs.len(),
            image.host_ptrs.len(),
        );
    }
    let file = CacheFile {
        key: identity.key.clone(),
        memory_facts,
        module: declarations,
        image,
    };
    let Ok(payload) = encode(&file) else {
        return;
    };
    if payload.len() as u64 > MAX_FILE_BYTES {
        return;
    }
    let checksum = sha256(&payload);
    let mut bytes = collections::Vec::with_capacity(HEADER_LEN + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&checksum);
    bytes.extend_from_slice(&payload);
    if let Err(error) = write_atomic(&identity.path, &bytes) {
        if debug {
            std::eprintln!("wnjr-cache: write failed: {error}");
        }
    } else if debug {
        std::eprintln!("wnjr-cache: wrote {} bytes", bytes.len());
    }
    if let Some(parent) = identity.path.parent() {
        cleanup(parent);
    }
}

fn cache_directory() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WNJR_CACHE_DIR") {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    if let Some(path) = std::env::var_os("XDG_CACHE_HOME") {
        if !path.is_empty() {
            return Some(PathBuf::from(path).join("wnjr/native-v1"));
        }
    }
    std::env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".cache/wnjr/native-v1"))
}

fn encode<T: Serialize>(value: &T) -> Result<collections::Vec<u8>, WasmError> {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .serialize(value)
        .map_err(|_| WasmError::internal("native disk cache encoding failed"))
}

fn decode(bytes: &[u8], expected: &CacheKey) -> Result<CacheFile, ()> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != MAGIC {
        return Err(());
    }
    let len = u64::from_le_bytes(bytes[8..16].try_into().map_err(|_| ())?);
    if len as usize != bytes.len() - HEADER_LEN || sha256(&bytes[HEADER_LEN..]) != bytes[16..48] {
        return Err(());
    }
    let file: CacheFile = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_FILE_BYTES)
        .reject_trailing_bytes()
        .deserialize(&bytes[HEADER_LEN..])
        .map_err(|_| ())?;
    if &file.key != expected
        || file.image.abi.functions.len() != file.module.functions.len()
        || file.image.functions.len() != file.module.functions.len()
    {
        return Err(());
    }
    for (index, function) in file.module.functions.iter().enumerate() {
        if function.spec().is_some() != file.image.functions[index].is_some() {
            return Err(());
        }
    }
    Ok(file)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("cache has no parent"))?;
    fs::create_dir_all(directory)?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = directory.join(format!(".tmp-{}-{serial}", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn cleanup(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut files: collections::Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "wnjr"))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((entry.path(), metadata.len(), modified))
        })
        .collect();
    files.sort_by_key(|entry| entry.2);
    let mut total: u64 = files.iter().map(|entry| entry.1).sum();
    let mut count = files.len();
    for (path, len, _) in files {
        if total <= MAX_CACHE_BYTES && count <= MAX_CACHE_FILES {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(len);
            count -= 1;
        }
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8; 32]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for byte in bytes {
        result.push(DIGITS[(byte >> 4) as usize] as char);
        result.push(DIGITS[(byte & 15) as usize] as char);
    }
    result
}
