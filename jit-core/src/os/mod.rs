//! OS abstraction layer for the JIT runtime.
//!
//! This module is the *only* place in the crate that talks to host OS
//! page/signal primitives (mmap, VirtualAlloc, sigaction, ...).

#[cfg(unix)]
mod posix;

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
pub(crate) mod signal;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(target_os = "none")]
mod none;
#[cfg(target_os = "none")]
pub use none::*;
