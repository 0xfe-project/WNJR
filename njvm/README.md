# NJVM Native64 frontend

`njvm::compile(target, &module)` takes an in-memory NJVM v2 module and returns a
`codegen_core::CompiledObject`. The Linux x86-64 and AArch64 targets require
matching native layouts. The library does not map or execute memory. A linker or
JIT must apply the object's relocations before calling any symbol.

* Functions use the target C ABI, including incoming stack parameters and zero
  or one scalar/vector result. Defined function indices are symbol IDs. Extra
  export aliases follow the function symbols. CallC uses the ABI classifier for
  aggregates and variadic arguments. ExternGlobalAddr uses GOT relocations.
* The frontend numbers computed-goto labels and dispatches through a checked
  BrTable. It keeps direct edges, even into multi-entry loops. Linux setjmp and
  longjmp are libc calls in the generated function. Supply a real libc jmp_buf
  with the host size, alignment and lifetime, not a Wasm stack buffer.
* The native SSA dialect uses codegen-core's SsaBlock with native instructions,
  SsaValue, SsaEdge and SsaTerminator. Expression results have block-local IDs.
  Locals reside in 16-byte frame slots across edges and calls. Branches and
  signed table offsets are fixed after function layout.

This is a flat-function subset, not a complete NJVM interpreter. It supports
integer add/sub/mul, bit operations and comparisons, basic float arithmetic,
V128 memory, splat, lane operations, shuffle, packed add/sub, selected multiply,
float divide and bitwise AND/OR/XOR. Unsupported operations return errors.
Module-defined globals, data segments, Wasm imports and tables with elements
are not lowered. The frame limit is 65,535 slots per function.

Run `cargo test -p njvm` for structural checks and the Linux x86-64 execution
test (requires a C compiler). With Python Unicorn 2 available, run
`cargo test -p njvm -- --include-ignored` for both instruction sets. The
cross-architecture test executes the relocation-free functions only.

## Run a trusted Native64 module on Linux

The optional `jit` feature builds a separate `njvm-jit` executable.
The existing `njvm` Wasm emitter is unchanged. Run from the repository root:

~~~sh
make -C njvm-cc wcc
njvm-cc/wcc --target=native hello.c -o hello.njvm
cargo run -p njvm --features jit --bin njvm-jit -- hello.njvm
cargo test -p njvm --features jit --test jit
~~~

Use the current wcc: non-shared LP64 modules use mutable global 0 for the
stack pointer and immutable global 1 for the image base. The loader copies
active data into aligned writable memory and binds those globals before
compilation. Older wcc modules with absolute image offsets need recompiling.
Flat modules without globals or data need no image. Static initializers that
embed pointers, shared memory and TLS are unsupported.

The runner requires a matching Linux x86-64 or AArch64 layout and an exported
`int main(void)` or `int main(int, char **)`. The module path becomes argv[0].
The process returns the low byte of main's result. Loader errors go to stderr
and return 1. The loader resolves external names in the host process with
`dlopen(NULL, RTLD_NOW)` and `dlsym` before entering native code.
**No sandbox:** only run trusted files, with the same precautions as native
executables. Invalid pointers or incompatible C signatures can crash the process.
