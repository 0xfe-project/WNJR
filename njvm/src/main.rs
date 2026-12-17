//! Native execution of trusted NJVM v2 files only.
use std::process::ExitCode;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod runner;
#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
mod runner {
    pub fn run() -> Result<i32, String> {
        Err("requires Linux x86-64 or AArch64".into())
    }
}
fn main() -> ExitCode {
    match runner::run() {
        Ok(n) => ExitCode::from(n as u8),
        Err(e) => {
            eprintln!("njvm-jit: {e}");
            ExitCode::FAILURE
        }
    }
}
