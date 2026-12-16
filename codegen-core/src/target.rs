//! Runtime target specification (T0 §3.1).
//!
//! Parameterizes ISA, OS, ABI, execution mode, and platform invariants at runtime
//! so `codegen_core` can cross-compile to any supported target without `#[cfg(target_arch)]`.

use crate::backend::BackendConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TargetArch {
    X86_64,
    AArch64,
    Riscv64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TargetOs {
    Linux,
    Darwin,
    Ios,
    Wasi,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TargetAbi {
    /// Linux x86_64 System V AMD64 ABI
    SysV,
    /// Linux AArch64 AAPCS64
    Aapcs64Linux,
    /// Apple macOS / iOS AArch64 ABI (x18 reserved, stack variadics, sub-word stack args)
    Aapcs64Darwin,
    /// Wasm32 sandbox ABI
    Wasm32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ExecMode {
    /// Wasm linear memory sandbox mode: fixed MEM0_BASE/MEM0_SIZE and bounds checks (or guard pages).
    WasmSandbox {
        memory0_is64: bool,
        memory0_is_shared: bool,
    },
    /// Native 64-bit non-sandbox mode: direct 64-bit pointer memory access.
    Native64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SymbolPrefix {
    None,
    Underscore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TargetSpec {
    pub arch: TargetArch,
    pub os: TargetOs,
    pub abi: TargetAbi,
    pub exec_mode: ExecMode,
    /// Position-independent code generation (ELF PIC / Mach-O default true).
    pub pic: bool,
    /// Static object symbol prefix: "" on Linux ELF, "_" on Apple Mach-O.
    pub symbol_prefix: SymbolPrefix,
    /// ARM64 x18 platform register reservation: true on Apple Darwin / iOS, false on Linux.
    pub reserve_x18: bool,
    /// Force variadic args onto stack: true on Apple Darwin / iOS, false on Linux.
    pub variadic_on_stack: bool,
    /// Allow raw Op::Syscall: true only on Linux Native64; false on Apple / Wasm.
    pub allow_raw_syscall: bool,
    /// Allow omitting linear memory bounds checks via SIGSEGV guard pages.
    /// Must be false for all AOT targets, all Apple Darwin/iOS targets, and all Native64 targets.
    pub use_guard_pages: bool,
}

impl TargetSpec {
    pub const fn linux_x86_64_native() -> Self {
        Self {
            arch: TargetArch::X86_64,
            os: TargetOs::Linux,
            abi: TargetAbi::SysV,
            exec_mode: ExecMode::Native64,
            pic: true,
            symbol_prefix: SymbolPrefix::None,
            reserve_x18: false,
            variadic_on_stack: false,
            allow_raw_syscall: true,
            use_guard_pages: false,
        }
    }

    pub const fn linux_arm64_native() -> Self {
        Self {
            arch: TargetArch::AArch64,
            os: TargetOs::Linux,
            abi: TargetAbi::Aapcs64Linux,
            exec_mode: ExecMode::Native64,
            pic: true,
            symbol_prefix: SymbolPrefix::None,
            reserve_x18: false,
            variadic_on_stack: false,
            allow_raw_syscall: true,
            use_guard_pages: false,
        }
    }

    pub const fn darwin_arm64_aot() -> Self {
        Self {
            arch: TargetArch::AArch64,
            os: TargetOs::Darwin,
            abi: TargetAbi::Aapcs64Darwin,
            exec_mode: ExecMode::Native64,
            pic: true,
            symbol_prefix: SymbolPrefix::Underscore,
            reserve_x18: true,
            variadic_on_stack: true,
            allow_raw_syscall: false,
            use_guard_pages: false,
        }
    }

    pub const fn ios_arm64_aot() -> Self {
        Self {
            arch: TargetArch::AArch64,
            os: TargetOs::Ios,
            abi: TargetAbi::Aapcs64Darwin,
            exec_mode: ExecMode::Native64,
            pic: true,
            symbol_prefix: SymbolPrefix::Underscore,
            reserve_x18: true,
            variadic_on_stack: true,
            allow_raw_syscall: false,
            use_guard_pages: false,
        }
    }

    pub const fn linux_riscv64_wasm_aot(memory0_is64: bool, memory0_is_shared: bool) -> Self {
        Self {
            arch: TargetArch::Riscv64,
            os: TargetOs::Linux,
            abi: TargetAbi::SysV,
            exec_mode: ExecMode::WasmSandbox {
                memory0_is64,
                memory0_is_shared,
            },
            pic: true,
            symbol_prefix: SymbolPrefix::None,
            reserve_x18: false,
            variadic_on_stack: false,
            allow_raw_syscall: false,
            use_guard_pages: false,
        }
    }

    pub const fn wasm_aot(
        arch: TargetArch,
        os: TargetOs,
        memory0_is64: bool,
        memory0_is_shared: bool,
    ) -> Self {
        let is_apple = matches!(os, TargetOs::Darwin | TargetOs::Ios);
        let abi = match (arch, is_apple) {
            (TargetArch::AArch64, true) => TargetAbi::Aapcs64Darwin,
            (TargetArch::AArch64, false) => TargetAbi::Aapcs64Linux,
            _ => TargetAbi::SysV,
        };
        Self {
            arch,
            os,
            abi,
            exec_mode: ExecMode::WasmSandbox {
                memory0_is64,
                memory0_is_shared,
            },
            pic: true,
            symbol_prefix: if is_apple { SymbolPrefix::Underscore } else { SymbolPrefix::None },
            reserve_x18: is_apple,
            variadic_on_stack: is_apple,
            allow_raw_syscall: false,
            use_guard_pages: false,
        }
    }

    pub const fn wasm_jit(
        arch: TargetArch,
        os: TargetOs,
        memory0_is64: bool,
        memory0_is_shared: bool,
        use_guard_pages: bool,
    ) -> Self {
        let mut spec = Self::wasm_aot(arch, os, memory0_is64, memory0_is_shared);
        spec.symbol_prefix = SymbolPrefix::None;
        spec.use_guard_pages = use_guard_pages && !matches!(os, TargetOs::Darwin | TargetOs::Ios);
        spec
    }

    #[inline]
    pub const fn supports_simd(&self) -> bool {
        matches!(self.arch, TargetArch::X86_64 | TargetArch::AArch64)
    }

    #[inline]
    pub const fn memory0_is64(&self) -> Option<bool> {
        match self.exec_mode {
            ExecMode::WasmSandbox { memory0_is64, .. } => Some(memory0_is64),
            ExecMode::Native64 => None,
        }
    }

    #[inline]
    pub const fn memory0_is_shared(&self) -> Option<bool> {
        match self.exec_mode {
            ExecMode::WasmSandbox { memory0_is_shared, .. } => Some(memory0_is_shared),
            ExecMode::Native64 => None,
        }
    }

    #[inline]
    pub const fn backend_config(&self) -> BackendConfig {
        match self.arch {
            TargetArch::X86_64 => crate::arch::x86_64::abi::compile_backend_config(),
            TargetArch::AArch64 => crate::arch::arm64::abi::compile_backend_config(),
            TargetArch::Riscv64 => crate::arch::riscv64::abi::compile_backend_config(),
        }
    }

    #[inline]
    pub const fn arch_name(&self) -> &'static str {
        match self.arch {
            TargetArch::X86_64 => "x86_64",
            TargetArch::AArch64 => "arm64",
            TargetArch::Riscv64 => "riscv64",
        }
    }
}
