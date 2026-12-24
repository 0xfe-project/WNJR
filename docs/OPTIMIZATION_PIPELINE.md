# Static optimization pipeline

`codegen-core` owns `OptimizationLevel`, `PassSchedule`, and the shared SSA / MachineIR optimization pipeline used by both NJVM Native64 (JIT + AOT) and WNJR Wasm (JIT + Artifact).

## Implemented shared passes (`PassSchedule::passes`)

| Level | Shared SSA passes | MachineIR & Register Allocation |
|---|---|---|
| O0 | Baseline inline-const absorption only (no branch fold, no CSE/CFG/LICM/inlining) | Legacy/lightweight allocation, O0 low-memory / zero background threads |
| O1 | Constant folding + branch folding, copy propagation (integer algebraic identities), local CSE, CFG simplification & jump threading, pure scalar DCE | Shared MachineIR peepholes + `regalloc2` Fastalloc |
| O2 | All O1 passes + natural-loop LICM (pure scalar invariants) + small leaf SSA inlining | Shared MachineIR peepholes + `regalloc2` Ion |
| O3 | Currently executes the same implemented pass set as O2 | Shared MachineIR peepholes + `regalloc2` Ion |

## Frontend-semantic pre-lowering transforms (retained in frontends)

- **NJVM frontend (`njvm-ir/src/opt`, `njvm/src/lib.rs`)**: computed-goto lowering, `setjmp`/`longjmp` libc expansion, and NJVM-IR expression-tree/local-slot cleanup prior to shared SSA lowering.
- **WNJR Wasm frontend (`wnjr-core/src/vm/jit/wasm/inline.rs`, `codegen-core/src/middle/{cleanup,counter_forward}.rs`)**: Wasm structured-control-flow semantic inlining (gated by `Pass::Inlining` at O1+ and O0 budget constraints), Wasm stack-cache canonicalization, and bounded-counter store-to-load forwarding.

## Unimplemented roadmap passes (`PassSchedule::planned` only, not in `supports()`)

- Micro-SROA on shared SSA
- Profile-guided optimization (PGO) consumption / hot block layout / guarded devirtualization
- Loop unrolling
- Automatic SIMD vectorization

Passes must preserve traps, memory operations, calls, atomic orderings, floating-point NaNs/signed zero, and observable control flow. Transformations that cannot prove those conditions leave the input unchanged.
