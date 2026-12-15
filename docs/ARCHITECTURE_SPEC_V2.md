# WNJR / NJVM v2 架构与核心接口规格（冻结版）

> **状态**：已冻结（Single Source of Truth）  
> **适用范围**：T1–T15（Linux 后端、NJVM v2、wcc、JIT/AOT）与 A1–A4（Apple Darwin ARM64 / iOS 静态 AOT）  
> **关联现状**：本规格基于仓库当前工作区（`wnjr-core` / `njvm-link` / `njvm-io` / `njvm-cc`）制定，用于指导并行重构与实现，消除跨 crate 隐式耦合与字段歧义。

---

## 1. 核心架构定调（Frozen Decisions）

1. **`wcc` 双数据模型**：`--target=wasm` 采用 32 位指针数据模型（**ILP32**）；`--target=njvm` 与 `--target=native`（含显式原生交叉三元组）采用 64 位原生平台指针数据模型（**LP64**）。
2. **`njvm` 与 `wnjr` 平级解耦**：`njvm` 与 `wnjr-core` 为平级兄弟 crate，互不依赖、互不污染；两者共享底层编译后端 `codegen_core`。当前 `wnjr-core/Cargo.toml` 中未使用的 `njvm-link` 依赖必须在重构中移除。
3. **底层四层拆分**：
   - `codegen_core`：纯编译后端（`no_std + alloc`），产出原始段字节与抽象重定位；严禁包含任何可执行内存管理、信号处理或运行时执行逻辑。
   - `jit_core`：运行时执行与重定位层，依赖 `codegen_core`；承载 `CodeBuffer`、可执行内存分配（含 W^X / `MAP_JIT`）、运行时重定位修补、guard-page / trap 信号处理、磁盘机器码缓存与动态符号解析。
   - `aot_core`：静态目标文件（ELF `.o` / Mach-O `.o`）生成层，**仅依赖 `codegen_core`，严禁依赖 `jit_core`**。
   - `aot_rt`：极简静态运行库（产出 `libaot_rt.a`），零 JIT、零编译器、零 `mmap/mprotect` 可执行内存、零 `SIGSEGV` guard-page 依赖。
4. **NJVM v2 IR 扩展**：补齐 `TargetLayout` 模块头、`Type::V128` 与 SIMD128 算子集、平台无关 `CallC`（含声明式 `AbiType::Struct` 按值传参/返回与变参 `fixed_args`）、`ExternGlobal` 外部数据符号引用，以及可选的 Linux-only `Op::Syscall`（Apple 与 Wasm 目标在校验期与代码生成期双拒绝）。
5. **跨平台原生 ABI 与重定位契约**：统一覆盖 **Linux x86_64 (SysV ELF)**、**Linux ARM64 (AAPCS64 ELF)** 与 **Apple Darwin/iOS ARM64 (Mach-O)**，明确 `x18` 严格保留、Mach-O 下划线符号前缀 `_`、Apple 变参全栈传递、无 `SIGSEGV` guard-page 依赖的静态 AOT 约束。

---

## 2. Crate 依赖 DAG 与边界约束

### 2.1 目标 Workspace Crate 清单

| Crate 名（Cargo package） | Rust 模块名 | 层级 | 核心职责 | 允许的内部依赖 | 严禁依赖 |
|---|---|---|---|---|---|
| `njvm-ir` | `njvm_ir` | L0 (IR) | NJVM v2 数据结构、校验器、前置降级（`computed_goto`、`setjmp`），`no_std + alloc` | 无（仅 `serde` / `tracked_alloc`） | `codegen-core`, `jit-core`, `aot-core`, `wnjr-core`, `wasm-encoder` |
| `njvm-io` | `njvm_io` | L0 (IO) | NJVM v2 MessagePack 信封编解码与文本 dump | `njvm-ir` | `codegen-core`, `jit-core`, `wnjr-core` |
| `codegen-core` | `codegen_core` | L1 (Backend) | `TargetSpec`、`middle/` (SSA-IR)、`machine/` (MachineIR/peephole)、`arch/` (x86_64/arm64/riscv64)、C ABI 分类器、段字节与抽象重定位 | 无（仅 `serde` / `tracked_alloc`） | `jit-core`, `aot-core`, `wnjr-core`, `njvm-ir`, `libc` 执行期 API |
| `jit-core` | `jit_core` | L2 (JIT) | `CodeBuffer`、可执行内存、运行时重定位与 veneer、guard-page / 信号处理、`disk_cache`、动态符号解析（`dlsym`） | `codegen-core` | `aot-core`, `wnjr-core`, `njvm-ir` |
| `aot-core` | `aot_core` | L2 (AOT) | 将 `CompiledObject` 封装为标准 ELF64 `.o` 与 Mach-O ARM64 `.o` | `codegen-core` | **`jit-core`（硬约束）**, `wnjr-core`, `njvm-ir` |
| `aot-rt` | `aot_rt` | L2 (RT) | 静态链接极简运行库 `libaot_rt.a`（trap/bounds-check 桩） | 无 | `codegen-core`, `jit-core`, `aot-core`, `wnjr-core`, `njvm-ir` |
| `wnjr-core` | `wnjr_core` | L3 (Wasm) | Wasm 解析/校验、`wasm -> SIR -> codegen_core` 前端、Wasm Store/Instance/Memory/GC | `codegen-core`, `jit-core`（可选 feature: `aot-core`） | **`njvm-ir`, `njvm-link`, `njvm`（严禁污染）** |
| `njvm` | `njvm` | L3 (Native) | `njvm-ir v2 -> codegen_core` 直通前端、宿主 libc JIT 运行器（feature `jit`）、原生 AOT 驱动（feature `aot`） | `njvm-ir`, `njvm-io`, `codegen-core`, 可选 `jit-core` / `aot-core` | **`wnjr-core`, `wnjr-wasi`（严禁污染）** |
| `njvm-link` | `njvm_link` | L3 (Wasm32 Emit) | NJVM v2 -> Wasm32 降级与编码（`erase`、`stackify`、`encode`） | `njvm-ir`, `wasm-encoder` | `codegen-core`, `jit-core`, `aot-core`, `wnjr-core`（仅 `dev-dependencies` 可用于差分测试） |
| `njvm-cli` | `njvm_cli` | L4 (CLI) | 命令行入口：`run`（原生 JIT 或 Wasm）、`emit-wasm`、`emit-obj` | `njvm`, `njvm-link`, `njvm-io`（按子命令 feature 门控） | — |

> **说明**：`njvm-ir` 在 T3 可作为独立 crate 拆出并由 `njvm-link` 重新导出（`pub use njvm_ir::*;`），以保持现有下游引用平滑过渡，同时确保 `njvm` 与 `njvm-io` 不需要依赖 `wasm-encoder`。

### 2.2 依赖有向无环图（DAG）

```mermaid
graph TD
    njvm_ir["njvm-ir (L0, no_std)"]
    njvm_io["njvm-io (L0, MessagePack v2)"]
    codegen_core["codegen-core (L1, 纯编译后端)"]
    jit_core["jit-core (L2, 运行时/可执行内存)"]
    aot_core["aot-core (L2, ELF/Mach-O .o)"]
    aot_rt["aot-rt (L2, libaot_rt.a)"]
    wnjr_core["wnjr-core (L3, Wasm 引擎)"]
    njvm["njvm (L3, NJVM 原生引擎)"]
    njvm_link["njvm-link (L3, Wasm32 编码)"]

    njvm_io --> njvm_ir
    jit_core --> codegen_core
    aot_core --> codegen_core

    wnjr_core --> codegen_core
    wnjr_core --> jit_core

    njvm --> njvm_ir
    njvm --> njvm_io
    njvm --> codegen_core
    njvm -. feature:jit .-> jit_core
    njvm -. feature:aot .-> aot_core

    njvm_link --> njvm_ir
```

### 2.3 自动化依赖守卫（CI 校验规则）

以下断言作为后续所有重构任务的强制验收条件：

- `cargo tree -p codegen-core` 不得出现 `jit-core`、`aot-core`、`wnjr-core`、`njvm-ir`、`njvm-link`、`wasm-encoder`。
- `cargo tree -p aot-core` 不得出现 `jit-core`、`wnjr-core`、`njvm-ir`。
- `cargo tree -p wnjr-core` 不得出现 `njvm-ir`、`njvm-link`、`njvm-io`、`njvm`。
- `cargo tree -p njvm` 不得出现 `wnjr-core`、`wnjr-wasi`。
- `cargo tree -p aot-rt` 仅允许 `core` / 极简 C ABI 胶水，不得出现 `codegen-core` 或 `jit-core`。

---

## 3. `codegen_core` 目标模型、段布局与抽象重定位契约

### 3.1 运行时目标配置（消除 `#[cfg(target_arch)]` 交叉编译限制）

`codegen_core` 必须把当前 `wnjr-core/src/vm/jit/` 中按宿主架构条件编译的后端逻辑参数化为运行时 `TargetSpec`，从而支持在 Linux x86_64 宿主上直接交叉生成 Linux ARM64 与 Apple Darwin ARM64 机器码。

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TargetArch {
    X86_64,
    AArch64,
    Riscv64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TargetOs {
    Linux,
    Darwin,
    Ios,
    Wasi,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecMode {
    /// Wasm 线性内存沙箱模式：使用 MEM0_BASE / MEM0_SIZE 固定寄存器与边界检查（或 guard page）。
    WasmSandbox {
        memory0_is64: bool,
        memory0_is_shared: bool,
    },
    /// 原生 64 位非沙箱模式：64 位指针直接访存，无 MEM0_BASE 偏移与线性内存边界检查。
    Native64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetSpec {
    pub arch: TargetArch,
    pub os: TargetOs,
    pub abi: TargetAbi,
    pub exec_mode: ExecMode,
    /// 生成位置无关代码（ELF PIC / Mach-O 默认 true）。
    pub pic: bool,
    /// 静态目标文件符号前缀：Linux ELF 为 ""，Apple Mach-O 为 "_"。
    pub symbol_prefix: SymbolPrefix,
    /// ARM64 平台保留寄存器 x18：Apple Darwin / iOS 必须为 true，Linux 为 false。
    pub reserve_x18: bool,
    /// 变参调用中可变参数是否强制全栈传递：Apple Darwin / iOS 为 true，Linux 为 false。
    pub variadic_on_stack: bool,
    /// 是否允许发射原生 Op::Syscall：仅 Linux Native64 为 true，Apple / Wasm 必须为 false。
    pub allow_raw_syscall: bool,
    /// 是否允许依赖 SIGSEGV guard-page 省略线性内存显式边界检查：
    /// 所有 AOT 目标、所有 Apple Darwin/iOS 目标与所有 Native64 模式必须为 false。
    pub use_guard_pages: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolPrefix {
    None,
    Underscore,
}
```

#### 预设 `TargetSpec` 真值表

| 目标预设 | `arch` | `os` | `abi` | `exec_mode` | `symbol_prefix` | `reserve_x18` | `variadic_on_stack` | `allow_raw_syscall` | `use_guard_pages` |
|---|---|---|---|---|---|---|---|---|---|
| Linux x86_64 Native JIT/AOT | `X86_64` | `Linux` | `SysV` | `Native64` | `None` | `false` | `false` | `true` | `false` |
| Linux ARM64 Native JIT/AOT | `AArch64` | `Linux` | `Aapcs64Linux` | `Native64` | `None` | `false` | `false` | `true` | `false` |
| Apple Darwin ARM64 AOT | `AArch64` | `Darwin` | `Aapcs64Darwin` | `Native64` | `Underscore` | `true` | `true` | `false` | `false` |
| Apple iOS ARM64 AOT | `AArch64` | `Ios` | `Aapcs64Darwin` | `Native64` | `Underscore` | `true` | `true` | `false` | `false` |
| Wasm JIT (Linux/macOS) | Host | Host | Host | `WasmSandbox` | `None` | macOS ARM64: `true` | macOS ARM64: `true` | `false` | 配置决定（JIT 可开） |
| Wasm AOT (Linux/Apple) | Target | Target | Target | `WasmSandbox` | ELF:`None` / Mach-O:`Underscore` | Apple:`true` | Apple:`true` | `false` | **`false`（强制显式边界检查）** |

### 3.2 寄存器计划不变式（Register Plan Invariants）

1. **ARM64 `x18` 硬保留**：当 `TargetSpec::reserve_x18 == true` 时，`x18` 严禁出现在 `gp_dynamic`、`gp_scratch`、`gp_dynamic_caller_saved` 或任何固定寄存器角色中；`codegen_core` 必须提供单元测试验证所有 Darwin/iOS ARM64 编码输出从不读写 `x18`。
2. **`Native64` 固定寄存器释放**：在 `ExecMode::Native64` 下，无需为 Wasm 线性内存固定 `MEM0_BASE`（x86_64 `R12` / ARM64 `x21`）与 `MEM0_SIZE`（ARM64 `x22`）；`MachineAddr` 直接使用 64 位基址寄存器 + 偏移寻址，不叠加 `MEM0_BASE`，不生成线性内存越界检查。
3. **ARM64 `V8..V15` 高 64 位保护**：AAPCS64 与 Darwin ARM64 仅保证被调方保存 `V8..V15` 的低 64 位（`D8..D15`）。凡跨越 `CallC` 存活的 `V128` 值，调用方必须在栈上保存完整 128 位（`Q` 寄存器）。

### 3.3 编译产出物：段（Section）与符号（Symbol）结构

`codegen_core` 不直接向可执行内存写入，也不包含任何 `CodeBuffer` 指针；其唯一输出是与宿主地址空间无关的 `CompiledObject`：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SectionId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SymbolId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternSymbolId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SectionKind {
    /// 可执行代码段：ELF `.text` / Mach-O `__TEXT,__text`
    Text,
    /// 只读常量段（含常量池与只读数据）：ELF `.rodata` / Mach-O `__TEXT,__const`
    Rodata,
    /// 可读写已初始化数据段：ELF `.data` / Mach-O `__DATA,__data`
    Data,
    /// 零初始化数据段（不占文件实体字节，仅记录 size）：ELF `.bss` / Mach-O `__DATA,__bss`
    Bss,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionData {
    pub id: SectionId,
    pub kind: SectionKind,
    /// 逻辑段名（如 ".text"、".rodata"、".data"、".bss"；aot_core 按格式映射为目标段名）。
    pub name: String,
    /// 对齐字节数（必须为 2 的幂，>= 1；Text 至少 16，含 V128 常量池的 Rodata 至少 16）。
    pub align: u32,
    /// SectionKind::Bss 时 bytes 为空，有效长度由 bss_size 给出。
    pub bytes: Vec<u8>,
    pub bss_size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolLinkage {
    Local,
    Global,
    Weak,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolKind {
    Function,
    Data,
    ConstPool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolDef {
    pub id: SymbolId,
    /// 逻辑无前缀符号名（例如 "main"、"foo"）。Mach-O 的 "_" 前缀由 aot_core 统一添加。
    pub name: String,
    pub section: SectionId,
    pub offset: u64,
    pub size: u64,
    pub linkage: SymbolLinkage,
    pub kind: SymbolKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RuntimeHelperKind {
    RaiseTrap,
    BoundsTrap,
    RuntimeCallEntry,
    PreservedEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExternSymbolKind {
    Function,
    Data,
    RuntimeHelper(RuntimeHelperKind),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternSymbol {
    pub id: ExternSymbolId,
    /// 逻辑无前缀外部符号名（如 "printf"、"stdout"、"__stdoutp"、"__aot_trap"）。
    pub name: String,
    pub kind: ExternSymbolKind,
}

/// 仅在 Wasm JIT guard-page 模式下填充；AOT / Native64 / Apple 目标下必须为空。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrapSite {
    pub section: SectionId,
    pub faulting_offset: u64,
    pub handler_offset: u64,
    pub trap_code: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledObject {
    pub target: TargetSpec,
    pub sections: Vec<SectionData>,
    pub symbols: Vec<SymbolDef>,
    pub extern_symbols: Vec<ExternSymbol>,
    pub relocations: Vec<Relocation>,
    pub trap_sites: Vec<TrapSite>,
}
```

### 3.4 抽象重定位契约（Abstract Relocations）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RelocTarget {
    LocalSymbol(SymbolId),
    ExternSymbol(ExternSymbolId),
    SectionOffset { section: SectionId, offset: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RelocKind {
    /// 64 位绝对地址写入（用于 .data / 跳转表 / 函数指针表）。
    Abs64,
    /// x86_64 32 位 PC 相对直接调用/跳转（call rel32 / jmp rel32）。addend 通常为 -4。
    X64CallRel32,
    /// x86_64 32 位 RIP 相对本地数据/常量池寻址（lea/mov [rip + disp32]）。addend 通常为 -4。
    X64PcRel32,
    /// x86_64 32 位 RIP 相对 GOT 槽加载（mov reg, [rip + sym@GOTPCREL]），用于 ExternGlobal / PIC 外部符号。
    X64GotPcRel32,
    /// ARM64 26 位 PC 相对分支调用/跳转（BL / B，范围 ±128 MiB）。
    Arm64Call26,
    /// ARM64 ADRP：21 位 PC 相对页地址（本地符号/段）。
    Arm64AdrpPage21,
    /// ARM64 ADD：12 位页内偏移（本地符号/段）。
    Arm64AddPageOff12,
    /// ARM64 缩放 LDR/STR：12 位页内偏移；shift ∈ {0, 1, 2, 3, 4} 对应 1/2/4/8/16 字节访问。
    Arm64LdStPageOff12 { shift: u8 },
    /// ARM64 ADRP：21 位 PC 相对 GOT 页地址（外部符号 / ExternGlobal）。
    Arm64GotAdrpPage21,
    /// ARM64 LDR Xd, [Xn, #off]：12 位缩放 GOT 页内偏移（加载 8 字节外部符号地址）。
    Arm64GotLdPageOff12,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Relocation {
    pub section: SectionId,
    /// 目标段内待修补字节偏移。
    pub offset: u64,
    pub kind: RelocKind,
    pub target: RelocTarget,
    /// 显式有符号加数（ELF 写入 r_addend；Mach-O 在非零时发射前置 ARM64_RELOC_ADDEND）。
    pub addend: i64,
}
```

#### 重定位跨后端映射真值表（`aot_core` 与 `jit_core` 唯一规范）

| `RelocKind` | Linux ELF x86_64 | Linux ELF ARM64 | Apple Mach-O ARM64 | `jit_core` 内存修补规则 |
|---|---|---|---|---|
| `Abs64` | `R_X86_64_64` | `R_AARCH64_ABS64` | `ARM64_RELOC_UNSIGNED` (len=3, pcrel=0) | 直接写入 8 字节 `target_addr + addend` |
| `X64CallRel32` | `R_X86_64_PLT32` | N/A | N/A | `target - site + addend` 写入 4 字节；越界 ±2 GiB 时经 JIT veneer |
| `X64PcRel32` | `R_X86_64_PC32` | N/A | N/A | `target - site + addend` 写入 4 字节（`addend = -4` 时等价 `target - next_rip`） |
| `X64GotPcRel32` | `R_X86_64_REX_GOTPCRELX` | N/A | N/A | 在 JIT GOT 表分配 8 字节槽写入 `target_addr`，回填 `got_slot - site + addend` |
| `Arm64Call26` | N/A | `R_AARCH64_CALL26` (BL) / `JUMP26` (B) | `ARM64_RELOC_BRANCH26` (len=2, pcrel=1) | 修补 imm26 = `(target - site) >> 2`；越界 ±128 MiB 时回退至 JIT veneer |
| `Arm64AdrpPage21` | N/A | `R_AARCH64_ADR_PREL_PG_HI21` | `ARM64_RELOC_PAGE21` (+ 非零 `ARM64_RELOC_ADDEND`) | `((target + addend) & !0xFFF) - (site & !0xFFF)` 写入 immhi/immlo |
| `Arm64AddPageOff12` | N/A | `R_AARCH64_ADD_ABS_LO12_NC` | `ARM64_RELOC_PAGEOFF12` (+ 非零 `ARM64_RELOC_ADDEND`) | `(target + addend) & 0xFFF` 写入 imm12 |
| `Arm64LdStPageOff12 { shift }` | N/A | `R_AARCH64_LDST{8,16,32,64,128}_ABS_LO12_NC` | `ARM64_RELOC_PAGEOFF12` (+ 非零 `ARM64_RELOC_ADDEND`) | `((target + addend) & 0xFFF) >> shift` 写入 imm12（校验低 `shift` 位为 0） |
| `Arm64GotAdrpPage21` | N/A | `R_AARCH64_ADR_GOT_PAGE` | `ARM64_RELOC_GOT_LOAD_PAGE21` | JIT GOT 槽地址页差写入 `ADRP` |
| `Arm64GotLdPageOff12` | N/A | `R_AARCH64_LD64_GOT_LO12_NC` | `ARM64_RELOC_GOT_LOAD_PAGEOFF12` | `(got_slot & 0xFFF) >> 3` 写入 `LDR` imm12 |

#### 符号前缀规则

- **`codegen_core` 与 `njvm-ir`**：一律使用**逻辑无前缀名称**（如 `"main"`、`"printf"`、`"__stdoutp"`）。
- **`aot_core`**：
  - ELF（Linux）：原样输出逻辑名称。
  - Mach-O（Darwin/iOS）：为所有 C/全局符号自动添加前导 `_`（如 `"main"` -> `"_main"`，`"printf"` -> `"_printf"`，`"__stdoutp"` -> `"___stdoutp"`）。局部匿名常量池符号使用 `L...` 私有标签。
- **`jit_core`**：调用 `dlsym(RTLD_DEFAULT, name)` 时直接传入逻辑无前缀名称（POSIX 与 Apple `dlsym` 均接收不带前导 `_` 的 C 符号名）。

---

## 4. NJVM v2 IR 与线格式规格

### 4.1 线格式信封（`njvm-io`）

- 保留现有 MessagePack 外部标签编码规则（struct 为字段名 map，无字段 enum 变体为字符串，带字段 enum 变体为单键 map `{ "Variant": payload }`，浮点常量使用原始 IEEE-754 位整数）。
- 信封版本号升级为 `FORMAT_VERSION: u32 = 2`：
  ```text
  { "version": 2, "module": <Module map> }
  ```
- `njvm-io::decode_module` / `read_module` 校验 `version == 2`，不匹配则返回 `Error::UnsupportedVersion { found, expected: 2 }`。

### 4.2 模块头：`TargetLayout`

`Module` 新增必需字段 `target_layout: TargetLayout`（Rust 侧提供 `#[serde(default = "TargetLayout::wasm32")]` 以便构造测试，但前端写入器必须显式写出）：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Endian {
    Little,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TargetKind {
    Wasm32,
    LinuxX86_64,
    LinuxArm64,
    DarwinArm64,
    IosArm64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetLayout {
    pub target: TargetKind,
    /// 指针字节宽：Wasm32 = 4；Native 64-bit = 8。
    pub ptr_bytes: u8,
    /// 指针自然对齐：Wasm32 = 4；Native 64-bit = 8。
    pub ptr_align: u8,
    /// C `long` 字节宽：ILP32 (Wasm32) = 4；LP64 (Native) = 8。
    pub long_bytes: u8,
    pub endian: Endian,
}
```

### 4.3 类型系统（`Type` / `MemType` / `ConstVal`）

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Type {
    I8, U8, I16, U16, I32, U32, I64, U64,
    F32, F64,
    /// 指针类型：Wasm32 目标下为 32 位；Native64 目标下为 64 位。
    Ptr,
    /// 128 位 SIMD 向量类型。
    V128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemType {
    I8, U8, I16, U16, I32, I64, F32, F64,
    /// 目标指针宽度访存（Wasm32 下为 4 字节，Native64 下为 8 字节）。
    Ptr,
    /// 128 位向量访存（16 字节）。
    V128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConstVal {
    I32(i32),
    I64(i64),
    /// Raw IEEE-754 bits
    F32(u32),
    /// Raw IEEE-754 bits
    F64(u64),
    /// 16 字节小端向量字面量
    V128([u8; 16]),
}
```

**`Type::Ptr` 校验规则**：
- 当 `target_layout.ptr_bytes == 4` 时：`Expr::Const { ty: Type::Ptr, val }` 要求 `val` 为 `ConstVal::I32(_)`；允许 `Ptr <-> I32/U32` 零成本转换。
- 当 `target_layout.ptr_bytes == 8` 时：`Expr::Const { ty: Type::Ptr, val }` 要求 `val` 为 `ConstVal::I64(_)`；允许 `Ptr <-> I64/U64` 零成本转换。
- `Expr::Load` / `Op::Store` 的 `ptr` 操作数必须为 `Type::Ptr`（或 Wasm32 兼容模式下 `I32`）。
- `Expr::Const { ty: Type::V128, val }` 要求 `val` 为 `ConstVal::V128(_)`。

### 4.4 SIMD128 算子集

对齐 Wasm SIMD128 语义与 `codegen_core` 现有向量指令能力，保证 `njvm -> codegen_core` 与 `njvm-link -> wasm32` 双路径 1:1 映射：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdLaneShape {
    I8x16,
    I16x8,
    I32x4,
    I64x2,
    F32x4,
    F64x2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdUnaryOp {
    V128Not,
    V128AnyTrue, // -> I32
    AllTrue(SimdLaneShape), // I8x16..I64x2 -> I32
    Bitmask(SimdLaneShape), // I8x16..I64x2 -> I32
    Abs(SimdLaneShape),
    Neg(SimdLaneShape),
    Sqrt(SimdLaneShape),    // F32x4 / F64x2
    Ceil(SimdLaneShape),    // F32x4 / F64x2
    Floor(SimdLaneShape),   // F32x4 / F64x2
    Trunc(SimdLaneShape),   // F32x4 / F64x2
    Nearest(SimdLaneShape), // F32x4 / F64x2
    PopcntI8x16,
    ExtendLowS(SimdLaneShape),  // I16x8 / I32x4 / I64x2
    ExtendHighS(SimdLaneShape),
    ExtendLowU(SimdLaneShape),
    ExtendHighU(SimdLaneShape),
    TruncSatF32x4S,
    TruncSatF32x4U,
    ConvertI32x4S,
    ConvertI32x4U,
    DemoteF64x2Zero,
    PromoteLowF32x4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdBinaryOp {
    V128And, V128AndNot, V128Or, V128Xor,
    Add(SimdLaneShape),
    Sub(SimdLaneShape),
    Mul(SimdLaneShape), // I16x8 / I32x4 / I64x2 / F32x4 / F64x2
    Div(SimdLaneShape), // F32x4 / F64x2
    MinS(SimdLaneShape), MinU(SimdLaneShape),
    MaxS(SimdLaneShape), MaxU(SimdLaneShape),
    MinF(SimdLaneShape), MaxF(SimdLaneShape),
    PMin(SimdLaneShape), PMax(SimdLaneShape),
    AddSatS(SimdLaneShape), AddSatU(SimdLaneShape), // I8x16 / I16x8
    SubSatS(SimdLaneShape), SubSatU(SimdLaneShape), // I8x16 / I16x8
    Eq(SimdLaneShape), Ne(SimdLaneShape),
    LtS(SimdLaneShape), LtU(SimdLaneShape), LtF(SimdLaneShape),
    LeS(SimdLaneShape), LeU(SimdLaneShape), LeF(SimdLaneShape),
    GtS(SimdLaneShape), GtU(SimdLaneShape), GtF(SimdLaneShape),
    GeS(SimdLaneShape), GeU(SimdLaneShape), GeF(SimdLaneShape),
    SwizzleI8x16,
    NarrowI8x16S, NarrowI8x16U, NarrowI16x8S, NarrowI16x8U,
    DotI32x4I16x8S,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdTernaryOp {
    V128Bitselect, // (v1, v2, mask) -> V128
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdShiftOp {
    Shl(SimdLaneShape),  // I8x16..I64x2, rhs is I32
    ShrS(SimdLaneShape),
    ShrU(SimdLaneShape),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SimdLoadKind {
    Load8x8S, Load8x8U, Load16x4S, Load16x4U, Load32x2S, Load32x2U,
    Load8Splat, Load16Splat, Load32Splat, Load64Splat,
    Load32Zero, Load64Zero,
}
```

新增 `Expr` 变体：
- `Expr::SimdUnary { op: SimdUnaryOp, val: Box<Expr> }`
- `Expr::SimdBinary { op: SimdBinaryOp, lhs: Box<Expr>, rhs: Box<Expr> }`
- `Expr::SimdTernary { op: SimdTernaryOp, a: Box<Expr>, b: Box<Expr>, c: Box<Expr> }`
- `Expr::SimdShift { op: SimdShiftOp, vec: Box<Expr>, shift: Box<Expr> }`
- `Expr::SimdSplat { shape: SimdLaneShape, val: Box<Expr> }`
- `Expr::SimdExtractLane { shape: SimdLaneShape, signed: bool, lane: u8, vec: Box<Expr> }`
- `Expr::SimdReplaceLane { shape: SimdLaneShape, lane: u8, vec: Box<Expr>, val: Box<Expr> }`
- `Expr::SimdShuffle { lanes: [u8; 16], lhs: Box<Expr>, rhs: Box<Expr> }`
- `Expr::SimdLoadExt { kind: SimdLoadKind, ptr: Box<Expr>, offset: u32, align: u32 }`
- `Expr::SimdLoadLane { width_bits: u8, lane: u8, ptr: Box<Expr>, vec: Box<Expr>, offset: u32, align: u32 }`（`width_bits ∈ {8, 16, 32, 64}`）

新增 `Op` 变体：
- `Op::SimdStoreLane { width_bits: u8, lane: u8, ptr: Expr, vec: Expr, offset: u32, align: u32 }`

### 4.5 外部数据符号（`ExternGlobal`）

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternGlobal {
    /// 逻辑无前缀外部数据符号名（如 Linux "stdout" / "environ"，Darwin "__stdoutp"）。
    pub name: String,
    /// 符号处存放的值类型（如 FILE* 为 Type::Ptr，不透明结构体可为 Type::I8 并由 size/align 描述）。
    pub ty: Type,
    pub mutable: bool,
    /// 外部对象字节大小（0 表示不透明或未定长数组）。
    pub size: u32,
    /// 外部对象对齐字节数（2 的幂，>= 1）。
    pub align: u32,
}
```

- `Module` 新增字段：`pub extern_globals: Vec<ExternGlobal>`。
- `Expr` 新增变体：`Expr::ExternGlobalAddr(u32)` -> 产出 `Type::Ptr`，返回 `extern_globals[idx]` 的运行时地址。
- 读取外部全局变量（如 `stdout`）：`Expr::Load { ty: MemType::Ptr, ptr: Box::new(Expr::ExternGlobalAddr(idx)), offset: 0, align: ptr_align }`；写入则使用 `Op::Store`（要求 `extern_globals[idx].mutable == true`，否则校验报错）。

### 4.6 平台无关 C 调用（`CallC`）与声明式结构体布局

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AbiStructId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AbiType {
    Void,
    I8, U8, I16, U16, I32, U32, I64, U64,
    F32, F64,
    Ptr,
    V128,
    /// 按值传递/返回的结构体或联合体，索引 Module::abi_structs。
    Struct(AbiStructId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AbiField {
    /// 字段在结构体内的字节偏移（联合体各成员均为 offset = 0）。
    pub offset: u32,
    /// 字段 ABI 类型（数组按元素展开为连续偏移字段或嵌套 AbiStructLayout）。
    pub ty: AbiType,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AbiStructLayout {
    /// sizeof(struct) 总字节数（含尾部填充）。
    pub size: u32,
    /// alignof(struct) 对齐字节数（2 的幂，>= 1）。
    pub align: u32,
    /// 字段列表（按 offset 非递减排列）。
    pub fields: Vec<AbiField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CallCSig {
    /// 本次调用的实际参数类型列表（包含固定参数与已执行 C 默认参数提升的变参）。
    pub params: Vec<AbiType>,
    /// 返回值类型（无返回值为 AbiType::Void）。
    pub ret: AbiType,
    /// 非变参调用为 None；
    /// 变参调用为 Some(k)，表示前 k 个参数为命名固定参数，index >= k 为可变参数（校验要求 k <= params.len()）。
    pub fixed_args: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExternFunc {
    /// 逻辑无前缀外部函数名（如 "printf"、"malloc"、"div"）。
    pub name: String,
    /// 索引 Module::call_c_sigs。
    pub sig: u32,
}
```

`Module` 新增字段：
- `pub abi_structs: Vec<AbiStructLayout>`
- `pub call_c_sigs: Vec<CallCSig>`
- `pub extern_funcs: Vec<ExternFunc>`

新增 `Op` / `Expr` 变体：
- `Op::CallC { func_idx: u32, sig_override: Option<u32>, args: Vec<Expr>, sret_dst: Option<Expr>, ret_local: Option<u32> }`
  - 说明：`func_idx` 索引 `Module::extern_funcs`。对于变参函数（如 `printf`），每次调用点实参类型可能不同，通过 `sig_override: Some(sig_idx)` 指定本次调用点的完整 `CallCSig`（包含 `fixed_args` 与本次实际传入的变参类型）；非变参调用传 `None` 使用 `extern_funcs[func_idx].sig`。
- `Op::CallCIndirect { sig_idx: u32, callee: Expr, args: Vec<Expr>, sret_dst: Option<Expr>, ret_local: Option<u32> }`
- `Expr::CallC { func_idx: u32, sig_override: Option<u32>, args: Vec<Expr> }`（仅允许非 `Void` 且非 `AbiType::Struct` 返回值）
- `Expr::CallCIndirect { sig_idx: u32, callee: Box<Expr>, args: Vec<Expr> }`（仅允许非 `Void` 且非 `AbiType::Struct` 返回值）

**按值结构体传递/返回协议（IR 层统一语义）**：
1. 当参数 `i` 的 `AbiType` 为 `AbiType::Struct(sid)` 时，IR 侧 `args[i]` 的类型**必须为 `Type::Ptr`**，指向调用方准备好的源结构体缓冲区（至少 `abi_structs[sid].size` 字节、对齐 `abi_structs[sid].align`）。`codegen_core` 负责按目标 ABI 从该指针读取并装入寄存器或栈。
2. 当 `sig.ret` 为 `AbiType::Struct(sid)` 时，`Op::CallC` / `Op::CallCIndirect` 的 `sret_dst` **必须为 `Some(ptr_expr)`**（类型 `Type::Ptr`，指向调用方目标缓冲区），且 `ret_local` 必须为 `None`。`codegen_core` 负责在返回时通过隐式 `sret` 指针或寄存器写回 `*sret_dst`。
3. 当 `sig.ret` 为标量 / `Ptr` / `V128` 时，`sret_dst` 必须为 `None`；`ret_local` 若为 `Some(l)`，局部变量 `l` 的类型必须与 `sig.ret` 一致。
4. 当 `sig.ret == AbiType::Void` 时，`sret_dst` 与 `ret_local` 均必须为 `None`。

### 4.7 可选 Linux-only `Op::Syscall`

```rust
Op::Syscall {
    /// 系统调用号（类型必须为 Type::I64）。
    nr: Expr,
    /// 0..=6 个系统调用参数（每个参数类型必须为 I64 / U64 / Ptr）。
    args: Vec<Expr>,
    /// 可选返回值目标局部（类型必须为 I64）。
    dest: Option<u32>,
}
```

- **校验硬约束**：
  - 仅当 `module.target_layout.target` 为 `TargetKind::LinuxX86_64` 或 `TargetKind::LinuxArm64` 时合法。
  - 当目标为 `Wasm32`、`DarwinArm64` 或 `IosArm64` 时，校验器**必须**返回 `VerifyErrorKind::DisallowedSyscall { target }`。
  - `args.len() > 6` 返回 `VerifyErrorKind::SyscallArgCount { got }`。
- **Linux 降级规则**：
  - Linux x86_64：`rax = nr`，`args[0..6] -> rdi, rsi, rdx, r10, r8, r9`，发射 `syscall`（标记 `rcx`、`r11` clobber），返回值自 `rax` 写入 `dest`。
  - Linux ARM64：`x8 = nr`，`args[0..6] -> x0..x5`，发射 `svc #0`，返回值自 `x0` 写入 `dest`。

### 4.8 NJVM v2 校验器新增错误枚举（`VerifyErrorKind`）

在现有 `njvm-link/src/verify.rs` 的 `VerifyErrorKind` 基础上补齐以下变体：

- `InvalidTargetLayout { reason: &'static str }`（`ptr_bytes` / `ptr_align` / `long_bytes` 与 `TargetKind` 不一致）
- `DisallowedSyscall { target: TargetKind }`
- `SyscallArgCount { got: usize }`
- `ExternFuncOutOfRange { idx: u32, count: u32 }`
- `ExternGlobalOutOfRange { idx: u32, count: u32 }`
- `CallCSigOutOfRange { idx: u32, count: u32 }`
- `AbiStructOutOfRange { id: AbiStructId, count: u32 }`
- `AbiStructCycle { id: AbiStructId }`（声明式结构体自引用环检测）
- `AbiStructInvalidLayout { id: AbiStructId }`（`align` 非 2 的幂，或字段越界 `offset + field_size > size`）
- `CallCFixedArgsOutOfRange { fixed_args: u32, param_count: u32 }`
- `CallCSretMismatch`（`Struct` 返回缺少 `sret_dst`，或非 `Struct` 返回提供了 `sret_dst`）
- `CallCArgMismatch { arg_index: u32, expected: AbiType, got: Type }`
- `SimdLaneOutOfRange { lane: u8, max_lanes: u8 }`
- `SimdTypeMismatch { expected: Type, got: Type }`
- `Wasm32TargetRequired`（`njvm-link` Wasm32 编码器入口校验：遇到 `ptr_bytes != 4` 模块直接拒绝）

---

## 5. `CallC` 跨平台结构体与变参 ABI 降级协议

`codegen_core::c_abi` 根据 `TargetSpec::abi` 与 `CallCSig` + `AbiStructLayout` 执行确定性分类，产出平台无关的调用计划（`CAbiCallPlan`），再由 `x86_64` / `arm64` 后端发射。

### 5.1 平台 ABI 规则矩阵

| 维度 | Linux x86_64 (`SysV`) | Linux ARM64 (`Aapcs64Linux`) | Apple Darwin/iOS ARM64 (`Aapcs64Darwin`) | Wasm32 (`njvm-link`) |
|---|---|---|---|---|
| 整数/指针参数寄存器 | `RDI, RSI, RDX, RCX, R8, R9` (6) | `X0..X7` (8) | `X0..X7` (8) | Wasm 参数栈 |
| 浮点/SIMD 参数寄存器 | `XMM0..XMM7` (8) | `V0..V7` (8) | `V0..V7` (8) | Wasm 参数栈 |
| 标量/指针返回值 | `RAX` / `XMM0` | `X0` / `V0` | `X0` / `V0` | Wasm 返回值 |
| 结构体 `<= 16B` 分类 | 按 8 字节块（eightbyte）合并为 `INTEGER` / `SSE` / `MEMORY`（SysV §3.2.3） | 先判 HFA/HVA（1–4 个 `F32`/`F64`/`V128` -> `V0..V7`）；否则 1–2 个 GP 寄存器（16B 对齐结构体偶寄存器对齐） | 同 AAPCS64（但变参路径除外，见下） | 线性内存 `i32` 指针 |
| 结构体 `> 16B` 传参 | `MEMORY`：整块拷贝至栈上（8B 对齐） | 调用方拷贝至临时栈槽，以指针形式占 1 个 GP 寄存器（或栈槽） | 同 AAPCS64 | 线性内存 `i32` 指针 |
| 结构体返回 | `<= 16B` 且非 `MEMORY` -> `RAX`/`RDX`/`XMM0`/`XMM1`；否则隐藏 `sret` 指针占 `RDI`（并原样返回 `RAX`） | HFA/HVA -> `V0..V3`；非 HFA `<= 16B` -> `X0`/`X1`；其余由调用方传缓冲区指针至 `X8`（不占用 `X0`） | 同 AAPCS64 | 隐式首参 `i32` `sret` 指针 |
| 变参（`fixed_args: Some(k)`） | 与固定参数同寄存器规则，且调用前必须设 `AL = 已用 XMM 参数数 (0..=8)` | 与固定参数同寄存器规则（`X0..X7` / `V0..V7`） | **`index >= k` 全部强制走栈**（每槽 8 字节对齐，`V128`/16B 对齐类型按 16 字节对齐），绝不装入 `X0..X7` / `V0..V7` | 线性内存 `va_buf` 尾参 |
| 非变参溢出栈槽布局 | 每参数 8 字节对齐（`V128` 16 字节） | 每参数 8 字节对齐（`V128` 16 字节） | 标量按自然对齐紧凑打包（`char` 1B、`short` 2B、`int` 4B、`ptr` 8B） | — |
| 调用点栈对齐 | `CALL` 前 `RSP % 16 == 0` | `BL`/`BLR` 时 `SP % 16 == 0` | `BL`/`BLR` 时 `SP % 16 == 0` | — |
| 平台保留寄存器 | 无特殊 | 无特殊 | **`x18` 严禁触碰** | — |

### 5.2 结构体分类边界细则

1. **SysV AMD64 Eightbyte 合并规则**：
   - `size == 0` -> `NO_CLASS`（不消耗寄存器与栈）。
   - 任一字段未自然对齐或 `size > 16` -> 整个结构体为 `MEMORY`。
   - 否则按 `[0..8)` 与 `[8..16)` 两个 eightbyte 独立分类，字段类别合并优先级：`MEMORY > INTEGER > SSE > NO_CLASS`。
   - 寄存器分配采用 **All-or-Nothing**：若剩余 GP/XMM 寄存器不足以容纳该结构体的全部 eightbyte，则整个结构体回退至栈传递，不得部分寄存器部分栈。
2. **AAPCS64 / Darwin ARM64 HFA 与 HVA 判定规则**：
   - 递归展平所有 `AbiField`，所有叶子字段类型必须完全相同且属于 `{F32, F64, V128}`，总叶子数 `n ∈ 1..=4`，且 `size == n * sizeof(leaf)`（无内部或尾部填充空洞）。
   - 满足条件则为 HFA/HVA，占 `n` 个连续 `V` 寄存器（All-or-Nothing；若 `V` 寄存器不足则整块走栈，并将 `NSRN` 置 8）。
3. **`C` 默认参数提升（Default Argument Promotions）责任边界**：
   - 前端（`wcc`）在发射变参 `CallCSig` 时，必须已按 C11 §6.5.2.2 将变参中的 `I8/U8/I16/U16` 提升为 `I32/U32`、将 `F32` 提升为 `F64`。
   - `codegen_core` 在校验阶段遇到变参位置出现 `F32` 或 sub-int 时，在调试断言/校验中报错而非静默截断。

---

## 6. `wcc`（`njvm-cc`）双数据模型与目标配置契约

### 6.1 CLI 目标参数规范

`wcc` 新增 `--target=<spec>` 选项：

| CLI 参数 | 解析后的 `TargetKind` | 数据模型 | 默认 libc 策略 | 产物语义 |
|---|---|---|---|---|
| 省略或 `--target=wasm` / `wasm32` / `wasm32-wasi` | `Wasm32` | **ILP32** | 内嵌 `njvm-cc-libc`（`link_libc = true`） | NJVM v2 `.mp`（32 位指针，供 `njvm-link` 转 Wasm32） |
| `--target=njvm` | 宿主原生 64 位目标 | **LP64** | **跳过内嵌 libc**（`link_libc = false`），使用轻量平台头文件，外部符号走 `CallC` / `ExternGlobal` | NJVM v2 `.mp`（64 位指针，供 `njvm` JIT 直连宿主 libc） |
| `--target=native` | 宿主原生 64 位目标 | **LP64** | 同 `--target=njvm` | NJVM v2 `.mp` 或经 `aot_core` + `libaot_rt.a` + 系统链接器产出独立原生可执行文件 |
| `--target=linux-x86_64` | `LinuxX86_64` | **LP64** | 轻量 `linux-x86_64` 头文件，`link_libc = false` | 交叉目标 NJVM v2 `.mp` / ELF64 `.o` |
| `--target=linux-arm64` | `LinuxArm64` | **LP64** | 轻量 `linux-arm64` 头文件，`link_libc = false` | 交叉目标 NJVM v2 `.mp` / ELF64 `.o` |
| `--target=darwin-arm64` | `DarwinArm64` | **LP64** | 轻量 `darwin-arm64` 头文件，`link_libc = false` | 交叉目标 NJVM v2 `.mp` / Mach-O ARM64 `.o` |
| `--target=ios-arm64` | `IosArm64` | **LP64** | 轻量 `darwin-arm64` 头文件，`link_libc = false` | 交叉目标 NJVM v2 `.mp` / Mach-O ARM64 `.o` |

### 6.2 `TargetConfig` C 结构体契约（`njvm-cc`）

> **现状差异说明**：当前 `njvm-cc/type.c` 与 `preprocess.c` 将 `ty_long` 与 `pointer_to()` 硬编码为 8 字节（历史原因：Wasm GC tag 借用高 32 位），且 `ty_ldouble` 尺寸为 16 而 `__SIZEOF_LONG_DOUBLE__` 宏为 8。T8 必须将其重构为完全由 `TargetConfig` 驱动，消除硬编码与自相矛盾。

```c
typedef enum {
  TGT_WASM32,
  TGT_LINUX_X86_64,
  TGT_LINUX_ARM64,
  TGT_DARWIN_ARM64,
  TGT_IOS_ARM64,
} TargetKind;

typedef struct {
  TargetKind kind;
  const char *ir_target_name; // "Wasm32" | "LinuxX86_64" | "LinuxArm64" | "DarwinArm64" | "IosArm64"
  int ptr_size;               // 4 (ILP32) | 8 (LP64)
  int ptr_align;              // 4 | 8
  int long_size;              // 4 (ILP32) | 8 (LP64)
  int long_align;             // 4 | 8
  int ldouble_size;           // 8 (Wasm32 / Darwin ARM64) | 16 (Linux x86_64 / Linux ARM64)
  int ldouble_align;          // 8 | 16
  bool link_embedded_libc;    // true 仅当 TGT_WASM32
  const char *sys_include_subdir; // "wasi" | "linux-x86_64" | "linux-arm64" | "darwin-arm64"
  const char *user_label_prefix;  // "" (Wasm/Linux) | "_" (Darwin/iOS)
} TargetConfig;
```

### 6.3 标量类型尺寸/对齐与预定义宏真值表

| 类型 / 宏 | `--target=wasm` (ILP32) | `linux-x86_64` (LP64) | `linux-arm64` (LP64) | `darwin-arm64` / `ios-arm64` (LP64) |
|---|---|---|---|---|
| `char` / `short` / `int` / `long long` | 1 / 2 / 4 / 8 | 1 / 2 / 4 / 8 | 1 / 2 / 4 / 8 | 1 / 2 / 4 / 8 |
| `long` (`sizeof` / `alignof`) | **4 / 4** | **8 / 8** | **8 / 8** | **8 / 8** |
| `void *` (`sizeof` / `alignof`) | **4 / 4** | **8 / 8** | **8 / 8** | **8 / 8** |
| `float` / `double` / `long double` | 4 / 8 / 8 | 4 / 8 / 16 | 4 / 8 / 16 | 4 / 8 / 8 |
| 数据模型宏 | `__ILP32__=1`（不定义 `__LP64__`） | `_LP64=1`, `__LP64__=1` | `_LP64=1`, `__LP64__=1` | `_LP64=1`, `__LP64__=1` |
| `__SIZEOF_POINTER__` / `__SIZEOF_LONG__` | `4` / `4` | `8` / `8` | `8` / `8` | `8` / `8` |
| `__SIZEOF_SIZE_T__` / `__SIZEOF_PTRDIFF_T__` | `4` / `4` | `8` / `8` | `8` / `8` | `8` / `8` |
| `__SIZE_TYPE__` / `__PTRDIFF_TYPE__` | `unsigned long` / `long` | `unsigned long` / `long` | `unsigned long` / `long` | `unsigned long` / `long` |
| `__LONG_MAX__` | `2147483647L` | `9223372036854775807L` | `9223372036854775807L` | `9223372036854775807L` |
| 平台识别宏 | `__wasm__`, `__wasm32__`, `__wasi__`, `__wasip1__`, `HAVE_MMAP=0` | `__x86_64__`, `__linux__`, `__unix__`, `__ELF__` | `__aarch64__`, `__linux__`, `__unix__`, `__ELF__` | `__aarch64__`, `__arm64__`, `__APPLE__`, `__MACH__`（及 `TARGET_OS_OSX` / `TARGET_OS_IPHONE`） |
| `__USER_LABEL_PREFIX__` | `""` | `""` | `""` | `"_"` |

### 6.4 平台轻量 libc 头文件契约（T10 / A3）

原生目标下，`wcc` 默认优先搜索内置轻量标准 C 头文件目录（避免直接解析宿主 `/usr/include` 或 Apple SDK 中的 GNU/Clang 专有扩展）：

- **Linux (`linux-x86_64` / `linux-arm64`)**：
  - `errno` 定义为 `(*__errno_location())`。
  - `stdin` / `stdout` / `stderr` 声明为 `extern FILE *stdin;` 等（生成 `ExternGlobal`）。
  - `struct stat` 按 Linux x86_64 与 Linux aarch64 内核/glibc ABI 分别定义精确字节布局。
- **Apple Darwin ARM64 (`darwin-arm64` / `ios-arm64`)**：
  - `errno` 定义为 `(*__error())`。
  - `stdin` / `stdout` / `stderr` 映射为 `extern FILE *__stdinp;` / `__stdoutp` / `__stderrp`（生成 `ExternGlobal`，由 `aot_core` 导出为 Mach-O `___stdinp` 等）。
  - `struct stat` 对齐 Apple Darwin 64-bit inode 布局（`stat64` 等价布局）。
  - `va_list` 定义为 `char *`（Apple ARM64 栈传变参布局）。

---

## 7. 极简静态运行库 `aot_rt` 与 App Store 合规契约

### 7.1 `libaot_rt.a` 导出符号最小集合

`aot_rt` 仅提供 AOT 生成代码所需的极简 C ABI 辅助函数，绝不包含任何编译器或 JIT 运行时：

```c
// 通用不可达/trap 终止桩（调用标准 abort() / _exit(134)，Darwin 上严禁使用内联 svc）
void __aot_trap(uint32_t trap_code) __attribute__((noreturn));

// Wasm AOT 显式边界检查失败桩（替代 SIGSEGV guard-page）
void __aot_bounds_trap(uint64_t addr, uint64_t access_len, uint64_t mem_limit) __attribute__((noreturn));

// 整数除零 / 溢出 trap 桩
void __aot_div_trap(uint32_t kind) __attribute__((noreturn));
```

### 7.2 静态 AOT 符号审计红线（T13 / T14 / A4）

最终链接产出的静态可执行文件与 `libaot_rt.a` 经 `nm` / `readelf` / `otool` 审计，必须满足：

1. **零 JIT / 编译器符号**：不含任何 `jit_core::*`、`codegen_core::*`、`wnjr_core::*` 符号。
2. **零动态可执行内存符号**：不含 `mmap`（`PROT_EXEC` / `MAP_JIT`）、`mprotect`、`mach_vm_protect`、`pthread_jit_write_protect_np`。
3. **零 Guard-Page 信号处理符号**：不含 `sigaction`、`sigaltstack` 或 Mach exception handler 注册。
4. **Apple 平台零私有 Syscall**：Mach-O `__TEXT,__text` 反汇编中不得出现直接 `svc` 指令（全部系统调用经 `libSystem` C ABI 函数完成）。

---

## 8. 下游任务契约追踪矩阵（T1–T15 & A1–A4）

| 任务编号 | 依赖本规格章节 | 核心交付对齐点 |
|---|---|---|
| **T1 (#11)** `codegen_core` 抽离 | §2.1, §2.2, §3.1–§3.4 | 剥离 Wasm/JIT 运行时依赖；引入 `TargetSpec`、`CompiledObject`、`SectionData`、`Relocation` |
| **T2 (#12)** `jit_core` 抽离 | §2.1, §2.2, §3.4 | 迁移 `CodeBuffer` / 重定位修补 / guard-page / `disk_cache`；`wnjr-core` 移除 `njvm-link` |
| **T3 (#13)** `njvm-ir` v2 升级 | §4.1–§4.8 | `FORMAT_VERSION = 2`、`TargetLayout`、`Type::V128`、SIMD128、`CallC`、`ExternGlobal`、`Op::Syscall` 与校验器 |
| **T4 (#14)** `njvm-link` 适配 | §4.3–§4.8, §5.1 | Wasm32 编码支持 `V128` 与 `CallC` 降级为 import；拒绝 `ptr_bytes != 4` 与 `Op::Syscall` |
| **T5 (#15)** `codegen_core` Linux C ABI | §3.1, §3.2, §5.1, §5.2 | `ExecMode::Native64`、`ExternGlobal` GOT 寻址、SysV AMD64 & Linux AAPCS64 `CallC` 分类与降级 |
| **T6 (#16)** `njvm -> codegen_core` 前端 | §2.1, §4.4–§4.7 | 扁平 CFG 直通 SSA-IR，绕过 stackify/Wasm |
| **T7 (#17)** `njvm` JIT 运行器 | §2.1, §3.4 | 接入 `jit_core`，`dlsym` 逻辑无前缀解析宿主 libc 函数与 `ExternGlobal` |
| **T8 (#18)** `wcc` 双数据模型 | §6.1–§6.3 | `TargetConfig` 参数化 `--target=wasm` (ILP32) vs `--target=njvm/native` (LP64) |
| **T9 (#19)** `wcc` NJVM v2 发射 | §4.1–§4.6, §6.1 | 原生目标跳过内嵌 musl；发射 `TargetLayout`、`CallC`（含 `AbiStructLayout` / `fixed_args`）与 `ExternGlobal` |
| **T10 (#20)** `wcc` Linux 轻量头文件 | §6.4 | `linux-x86_64` / `linux-arm64` 标准头文件与 ABI 布局 |
| **T12 (#22)** `aot_core` ELF `.o` | §2.1, §2.3, §3.3, §3.4 | 仅依赖 `codegen_core`（零 `jit_core`），按 §3.4 映射表生成 ELF64 `.o` |
| **T13 (#23)** `aot_rt` 静态运行库 | §7.1, §7.2 | 产出 `libaot_rt.a`，通过零 JIT/零 guard-page 符号审计 |
| **T14 (#24)** Linux 原生可执行闭环 | §2.2, §6.1, §7.2 | `wcc --target=native` -> `aot_core` + `libaot_rt.a` + `ld` |
| **A1 (#26)** Darwin ARM64 ABI | §3.1, §3.2, §5.1, §5.2 | `x18` 保留、全栈变参、HFA/sret、拒绝 `Op::Syscall` |
| **A2 (#27)** `aot_core` Mach-O ARM64 `.o` | §3.3, §3.4 | 自动添加 `_` 符号前缀，按 §3.4 映射 Mach-O 重定位与 `__TEXT`/`__DATA` 段 |
| **A3 (#28)** `wcc` Darwin 轻量头文件 | §6.3, §6.4 | `__error()`、`__stdinp/__stdoutp/__stderrp`、Darwin `struct stat` 与 `va_list` |
| **A4 (#29)** Apple 实机联调与合规审计 | §7.2 | `ld64` 链接实机运行 + `otool`/`nm` 合规审计 |
