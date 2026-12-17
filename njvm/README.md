# NJVM Native64 frontend

`njvm::compile(target, &module)` takes an in-memory NJVM v2 module and returns a
`codegen_core::CompiledObject`. The Linux x86-64 and AArch64 targets require
matching native layouts. The crate does not map or execute memory. A linker or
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
