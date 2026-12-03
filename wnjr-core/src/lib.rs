#![no_std]
#![doc = include_str!("../README.md")]
#![warn(unreachable_pub)]

extern crate alloc;

#[cfg(any(not(target_os = "none"), test))]
extern crate std;

#[cfg(all(test, debug_assertions))]
#[global_allocator]
static TEST_ALLOCATOR: tracked_alloc::TrackingAllocator<std::alloc::System> =
    tracked_alloc::TrackingAllocator::new(std::alloc::System);

pub(crate) mod collections;
// At least one execution engine has to be compiled in; a crate that can parse
// and validate Wasm but not run it is not a useful build. Whether the engine
// you asked for can exist on this ISA is a separate question, answered in
// build.rs (`require_supported_isa`) before any of this compiles.

mod config;
pub(crate) mod constants;
mod error;
pub(crate) mod module;
pub(crate) mod op_decoder;
pub(crate) mod opcodes;
pub(crate) mod utils;
mod value;
pub mod value_type;
pub(crate) mod vm;

// Public re-exports for ergonomic API
//
// The IR and its passes live in njvm-link, which is the half of this crate that
// runs no code: a machine that only converts a module does not need the engine.
// They stay reachable from here under the old path, because every reader of this
// crate that only wants the IR should not have to know it moved.
pub use njvm_link as njvm;
pub use config::{Config, ConfigError};
pub use constants::WASM_PAGE_SIZE;
pub use error::WasmError;
pub use module::type_defs::FunctionType;
pub use module::{ImportDecl, ImportKind, MemoryImportDecl, Module};
pub use utils::limits::Limits;
pub use vm::engine::{Engine, Tier};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub use vm::entities::SharedMemHandle;
pub use vm::entities::{Caller, HostFn};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub use vm::handle::MemHandle;
pub use vm::jit::runtime::guard_pages::GrowListener;
pub use vm::imports::{Extern, ExternKind, Import};
pub use vm::instance::{Func, Instance, InstanceInstantiationError, RuntimeWorld};
// Diagnostics expose owned data, never instance bodies or instruction enums.
#[cfg(all())]
pub use vm::jit::arch::active_native_backend_name;
// Compile statistics belong to the JIT *engine*, so they carry its name.
// "Native" is this tree's word for the ISA, which is a different axis --
// see `Engine` versus `active_native_backend_name`.
pub use value::{RefValue, Value};
#[cfg(all())]
pub use vm::jit::build::{jit_stats_snapshot, JitStatsSnapshot};
pub use vm::link::{InstanceId, WorldAccess};
pub use vm::memory::{MemoryView, MemoryViewMut};
pub use vm::tag::TagIdentity;

#[inline]
pub const fn target_has_simd() -> bool {
    cfg!(any(target_arch = "aarch64", target_arch = "x86_64"))
}
