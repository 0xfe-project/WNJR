//! Linux x86_64 native-code disk cache, format V1.
//!
//! Cache files contain executable code and are trusted only after the complete
//! Wasm, current executable, target and compilation configuration all match.
//! SHA-256 detects damaged files; it is not an authentication mechanism.

use crate::{code_buf::CodeBuffer, JitError};
use bincode::Options;
use codegen_core::arch::common::types::{
    ConstPoolPatch, DirectCallPatch, DirectCallPatchSite, HostSymbol, HostSymbolPatch,
    LocalPtrPatch,
};
use codegen_core::machine::machine_ir::MachineConstData;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use tracked_alloc::vec as collections;
use tracked_alloc::{format, string::String};

const FORMAT_VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"WNJRNAT1";
const HEADER_LEN: usize = 48;
const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_FILES: usize = 128;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheKey<B, C> {
    format_version: u32,
    wasm_hash: [u8; 32],
    executable_hash: [u8; 32],
    target: String,
    pub backend: B,
    config: C,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NativeCacheImage<A> {
    text: collections::Vec<u8>,
    pub function_info_offset: usize,
    pub functions: collections::Vec<Option<CachedFunction>>,
    local_ptrs: collections::Vec<CachedLocalPtr>,
    direct_calls: collections::Vec<CachedDirectCall>,
    const_ptrs: collections::Vec<CachedConstPtr>,
    host_ptrs: collections::Vec<CachedHostPtr>,
    pub consts: collections::Vec<MachineConstData>,
    pub abi: A,
    #[serde(skip)]
    old_const_addresses: collections::Vec<(usize, u64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedFunction {
    pub entry_offset: usize,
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

impl<A> NativeCacheImage<A> {
    pub fn finish_functions(&mut self, len: usize) {
        self.functions.resize(len, None);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn capture_function(
        &mut self,
        func_idx: usize,
        function_base: usize,
        text_len: usize,
        internal_entry_offset: usize,
        body_local_error_offset: usize,
        local_ptrs: &[LocalPtrPatch],
        direct_calls: &[DirectCallPatch],
        const_ptrs: &[ConstPoolPatch],
        host_ptrs: &[HostSymbolPatch],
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
        self.local_ptrs
            .extend(local_ptrs.iter().map(|patch| CachedLocalPtr {
                literal_offset: function_base + patch.literal_offset,
                target_offset: function_base + patch.target_offset,
            }));
        for patch in direct_calls {
            let DirectCallPatchSite::X64Rel32 { rel32_offset } = patch.site else {
                unreachable!("Linux x86_64 cache requires rel32 calls")
            };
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
        self.host_ptrs
            .extend(host_ptrs.iter().map(|patch| CachedHostPtr {
                literal_offset: function_base + patch.literal_offset,
                symbol: patch.symbol,
            }));
    }

    pub fn load(
        &self,
        capacity: usize,
        frames: impl ExactSizeIterator<Item = (u64, u64)>,
        const_address: impl Fn(usize) -> u64,
        host_address: impl Fn(HostSymbol) -> Option<u64>,
    ) -> Result<CodeBuffer, JitError> {
        if frames.len() != self.functions.len() {
            return Err(JitError::new("native frame count mismatch"));
        }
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
            return Err(JitError::new("native disk cache offset is out of range"));
        }

        let mut executable = CodeBuffer::with_capacity(capacity).map_err(JitError::new)?;
        executable.begin_write();
        executable.emit_bytes(&self.text);
        if executable.exhausted() {
            return Err(JitError::new(
                "native code arena exhausted (code_arena_bytes)",
            ));
        }
        let base = executable.as_ptr() as usize;
        for patch in &self.local_ptrs {
            executable.patch_u64(patch.literal_offset, (base + patch.target_offset) as u64);
        }
        for patch in &self.direct_calls {
            let callee = self.functions[patch.callee as usize]
                .as_ref()
                .ok_or_else(|| JitError::new("disk cache direct callee is imported"))?;
            crate::reloc::patch_direct_call(
                &mut executable,
                0,
                base,
                DirectCallPatchSite::X64Rel32 {
                    rel32_offset: patch.rel32_offset,
                },
                base + callee.internal_entry_offset,
            )?;
        }
        for patch in &self.const_ptrs {
            let ptr = const_address(patch.const_id as usize);
            executable.patch_u64(patch.literal_offset, ptr);
        }
        for patch in &self.host_ptrs {
            executable.patch_u64(
                patch.literal_offset,
                host_address(patch.symbol).ok_or(JitError::new("unknown host symbol"))?,
            );
        }
        for (index, (frame_bytes, prefix_slots)) in frames.enumerate() {
            let info = self.function_info_offset + index * 24;
            let entry = self.functions[index]
                .as_ref()
                .map(|function| (base + function.internal_entry_offset) as u64)
                .unwrap_or(0);
            executable.patch_u64(info, entry);
            executable.patch_u64(info + 8, frame_bytes);
            executable.patch_u64(info + 16, prefix_slots);
        }
        executable.finish_write(0, self.text.len());

        let ranges: collections::Vec<_> = self
            .functions
            .iter()
            .flatten()
            .map(|f| {
                (
                    base + f.entry_offset,
                    base + f.entry_offset + f.text_len,
                    base + f.trap_offset,
                )
            })
            .collect();
        crate::trap_signal::register_jit_ranges(&ranges);
        Ok(executable)
    }
    pub fn finalize(
        &mut self,
        executable: &CodeBuffer,
        function_info_offset: usize,
        addresses: &[u64],
    ) -> bool {
        self.text = executable.as_slice().to_vec();
        self.function_info_offset = function_info_offset;
        let old_const_addresses = core::mem::take(&mut self.old_const_addresses);
        for (patch_index, old_address) in old_const_addresses {
            let Some(const_index) = addresses.iter().position(|record| *record == old_address)
            else {
                return false;
            };
            let Some(patch) = self.const_ptrs.get_mut(patch_index) else {
                return false;
            };
            patch.const_id = const_index as u32;
        }
        true
    }
}
fn word_fits(offset: usize, len: usize) -> bool {
    offset.checked_add(8).is_some_and(|end| end <= len)
}

fn dword_fits(offset: usize, len: usize) -> bool {
    offset.checked_add(4).is_some_and(|end| end <= len)
}

pub fn cache_key<B: Serialize, C: Serialize>(
    wasm: &[u8],
    backend: B,
    config: C,
) -> Result<Option<(CacheKey<B, C>, PathBuf)>, JitError> {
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
        backend,
        config,
    };
    let path = directory.join(format!("{}.wnjr", hex(&sha256(&encode(&key)?))));
    Ok(Some((key, path)))
}
pub fn save(path: &Path, file: &impl Serialize) {
    let debug = std::env::var_os("WNJR_CACHE_DEBUG").is_some();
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
    if let Err(error) = write_atomic(path, &bytes) {
        if debug {
            std::eprintln!("wnjr-cache: write failed: {error}");
        }
    } else if debug {
        std::eprintln!("wnjr-cache: wrote {} bytes", bytes.len());
    }
    if let Some(parent) = path.parent() {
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

fn encode<T: Serialize>(value: &T) -> Result<collections::Vec<u8>, JitError> {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .serialize(value)
        .map_err(|_| JitError::new("native disk cache encoding failed"))
}

pub fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    if fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    decode(&bytes).ok()
}
fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ()> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != MAGIC {
        return Err(());
    }
    let len = u64::from_le_bytes(bytes[8..16].try_into().map_err(|_| ())?);
    if len as usize != bytes.len() - HEADER_LEN || sha256(&bytes[HEADER_LEN..]) != bytes[16..48] {
        return Err(());
    }
    let file: T = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_FILE_BYTES)
        .reject_trailing_bytes()
        .deserialize(&bytes[HEADER_LEN..])
        .map_err(|_| ())?;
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
