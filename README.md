<div align="center">
  <h1>WNJR</h1>

  <p><strong>WASM NANO JIT &amp; AOT RUNTIME
  for desktop and server platforms.
  </strong></p>

  Thanks to [SF](https://github.com/mbbill/Silverfir-nano)
  <p>
    <img alt="no_std" src="https://img.shields.io/badge/no__std-alloc%20only-2ea44f">
    <img alt="WebAssembly 3.0" src="https://img.shields.io/badge/WebAssembly-3.0-654ff0">
    <img alt="native backends" src="https://img.shields.io/badge/native%20backends-3-f97316">
    <img alt="license" src="https://img.shields.io/badge/license-Apache--2.0-blue">
  </p>

  <p>
    <a href="#performance">Benchmarks</a> |
    <a href="#webassembly-compatibility">Wasm compatibility</a> |
    <a href="#building">Building</a> |
    <a href="#validation">Validation</a> |
    <a href="docs/COMPILER_PIPELINE.md">Compiler pipeline</a>
  </p>
</div>

> **TLDR: this is the smallest with fastest WASM JIT &amp; AOT RUNTIME you can find.**

## Highlights

WNJR is a `no_std` WebAssembly 3.0 runtime for desktop and server
platforms: x86_64, ARM64, and RV64GC. One optimizing JIT/AOT pipeline, always on. There is
no interpreter and no embedded target.

1. **Fast** — register-allocated, region-optimized native code powered by [NJVM](https://github.com/0xfe-project/NJVM)'s shared SSA / `regalloc2` backend (`codegen-core`, `jit-core`). Supports both in-process JIT and precompiled `.cwasm` AOT execution.
2. **Small** — `wnjr-core` uses `alloc` only. `std` is required only by `wnjr-wasi`, `wnjr-cli`, and debug dumpers.
3. **Three backends** — x86_64, ARM64 (A64), RISC-V 64 (RV64GC), sharing one Wasm frontend, shared optimizer, and register allocator.
4. **Wasm 3.0** — GC (deferred reference counting), exception handling, SIMD and relaxed SIMD, tail calls, memory64, multi-memory, typeful references, threads, and extended constant expressions.

## Repository layout

| Crate | Description |
| --- | --- |
| `wnjr-core` | `no_std` WebAssembly 3.0 parser, validator, runtime, and JIT/AOT engine |
| `wnjr-wasi` | WASI preview1 syscall layer |
| `wnjr-cli` | Command-line runner and AOT precompiler (`wnjr-cli compile` / `--allow-precompiled`) |
| `wnjr-tests` | Official WebAssembly spec and WASI testsuite runners |

## The compiler

WNJR's WebAssembly frontend lowers Wasm bytecode into [NJVM](https://github.com/0xfe-project/NJVM)'s shared `codegen-core` SSA IR, MachineIR, `regalloc2`, and ISA emitters:

- **Streamable per-function pipeline** — transforms consume input and emit native code incrementally per function.
- **Cost-optimal residency and register allocation** — combines [`ALGORITHM4`](docs/ALGORITHM4.md) with `regalloc2` (`Fastalloc` / `Ion`) and target peepholes.
- **Precompiled AOT (`.cwasm`)** — compile once with `wnjr-cli compile` and load directly with `wnjr-cli --allow-precompiled`.

## Ecosystem

- **[NJVM](https://github.com/0xfe-project/NJVM)** — Shared SSA compiler backend (`codegen-core`, `jit-core`, `aot-core`) and NJVM-IR toolchain.
- **[WCC](https://github.com/0xfe-project/WCC)** — Self-hosting C11 compiler targeting NJVM-IR, Native ELF AOT, and WebAssembly (running on WNJR).

## WebAssembly compatibility

Validated against the official
[WebAssembly spec testsuite](https://github.com/WebAssembly/spec/tree/main/test).

| | |
|---|---|
| Wasm 1.0 / 2.0 core | yes |
| Bulk memory, reference types, `table.*` | yes |
| Multiple memories | yes |
| Imported memories, tables, globals | yes |
| Extended const expressions | yes |
| Typeful references | yes |
| Tail calls | yes |
| Exception handling | yes |
| `memory64` / `table64` | yes |
| SIMD / relaxed SIMD | ARM64 and x86_64 |
| Garbage collection | yes, deferred reference counting |
| Threads (shared memory, atomics, wait/notify) | ARM64 and x86_64; one instance per thread, sharing compiled code and the shared memory. Not on RV64. See [docs/THREADS.md](docs/THREADS.md) |
| Shared memory64 (`memory64` + `shared`) | no. memory64 and shared memory each work alone; the combination is rejected |

JIT SIMD requires ARM64 NEON or x86_64 SSSE3 and SSE4.1. Guest
exception-handling support does not imply identical host-callback behavior:
the JIT propagates host-thrown exceptions to the embedder.

The Wasm 3.0 feature groups in detail:

- **Extended constant expressions** — arithmetic in const expressions and `global.get` of previously declared immutable globals.
- **Tail calls** — `return_call`, `return_call_indirect`, and `return_call_ref`.
- **Multiple memories** — multi-memory definitions, imports, exports, and indexed memory operations.
- **64-bit address space** — `memory64`, `table64`, and the corresponding `i64`-typed memory and table instruction paths.
- **Typeful references** — typed `ref null`, `ref.func`, `call_ref`, `br_on_null`, `br_on_non_null`, refined local initialization rules, and typed table initializers.
- **Garbage collection** — deferred reference counting. Recursive types, subtyping, `struct.*`, `array.*`, `ref.test`, `ref.cast`, `br_on_cast`, `br_on_cast_fail`, `ref.i31`, `any.convert_extern`, and `extern.convert_any`.
- **Baseline SIMD** — `v128` values, loads and stores, lane ops, bitwise ops, arithmetic, comparisons, and conversions, on ARM64 and x86_64.
- **Relaxed SIMD** — relaxed swizzle, truncation, min/max, lane-select, q15mulr, dot-product, and madd/nmadd, on ARM64 and x86_64.
- **Exception handling** — tags, `throw`, `throw_ref`, and `try_table`. See [docs/EXCEPTIONS.md](docs/EXCEPTIONS.md).

## Performance

<img src="bench/charts/coremark.svg" width = "100%" />

<table>
<img src="bench/charts/benchmark_calls_interp.svg" width = "50%" />
<img src="bench/charts/benchmark_calls.svg" width = "50%" />
<img src="bench/charts/benchmark_fp_interp.svg" width = "50%" />
<img src="bench/charts/benchmark_fp.svg" width = "50%" />
<img src="bench/charts/benchmark_integer_interp.svg" width = "50%" />
<img src="bench/charts/benchmark_integer.svg" width = "50%" />
<img src="bench/charts/benchmark_lua_interp.svg" width = "50%" />
<img src="bench/charts/benchmark_lua.svg" width = "50%" />
<img src="bench/charts/benchmark_memory_interp.svg" width = "50%" />
<img src="bench/charts/benchmark_memory.svg" width = "50%" />
</table>

## Building

```bash
cargo build --release

# Run a WASI program (JIT)
cargo run --release --bin wnjr-cli -- program.wasm [args...]

# Precompile to AOT (.cwasm) and run
cargo run --release --bin wnjr-cli -- compile program.wasm -o program.cwasm
cargo run --release --bin wnjr-cli -- --allow-precompiled program.cwasm [args...]

# Spec testsuite
cargo run --release -p wnjr-tests --bin wnjr-spectest

# Benchmarks (each one self-times to ~2s)
python3 bench/wasi/run_tests.py

# Rebuild the benchmark wasm binaries from source (needs wasi-sdk clang)
make -C bench/wasi
```

Diagnostics are environment variables:
`WNJR_CALL_TRACE`, `WNJR_JIT_DEBUG`, `WNJR_JITDUMP`, `WNJR_MEMPROF`.

## Validation

```bash
cargo build --workspace
cargo test --workspace
```

## License

Apache-2.0. The full text is in [LICENSE](LICENSE).
