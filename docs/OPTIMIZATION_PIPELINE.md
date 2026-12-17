# Static optimization pipeline

`codegen-core` owns the optimization policy and shared SSA entry point. `OptimizationLevel::O0` leaves the current path unchanged. O1 schedules constant folding, copy propagation, and local CSE. O2 adds Micro-SROA, LICM, inlining, and jump threading. O3 adds loop unrolling and automatic SIMD, plus optional PGO metadata.

The `PassSchedule` and `PgoProfile` APIs are backend-neutral. WNJR JIT uses the shared SSA schedule; NJVM AOT uses the same policy before native emission. Profile counters are advisory and cannot enable a pass below the selected level.

Passes must preserve traps, memory operations, calls, floating-point NaNs/signed zero, and observable control flow. Transformations that cannot prove those conditions leave the input unchanged.
