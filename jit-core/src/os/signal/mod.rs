//! Per-(arch x os) signal handler implementations.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod arm64_macos;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) use arm64_macos::install_platform_handler;

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
mod arm64_linux;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(crate) use arm64_linux::install_platform_handler;

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
mod x64_macos;
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub(crate) use x64_macos::install_platform_handler;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod x64_linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) use x64_linux::install_platform_handler;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod x64_windows;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) use x64_windows::install_platform_handler;
