# Optimization levels on Linux x86-64

The full JIT now folds known branches and eliminates repeated safe expressions at O1–O3. Native AOT folds literal branches. Regional regalloc2 handles eligible integer sequences in WNJR and staged ABI arguments in NJVM. Tier counters and hot block ordering are standalone APIs.

## Measurements: passed for the arithmetic probe

main d736b35 vs integrated 0640e0c (#50 bca8cff, #51 85664c5, #52 00af036). J = WNJR JIT, A = NJVM AOT. All 110 samples matched checksum 23550109408. Compare within each mode only.

Row | Enabled changes over existing pipeline | Allocator | Compile µs | Peak KiB | Code B | Run ms | M calls/s
---|---|---|---:|---:|---:|---:|---:
Jbaseline | none | existing | 178.413 | 5376 | 153 | 120.6 | 8.292
J0 | none | existing | 190.84 | 5504 | 153 | 121.912 | 8.203
J1 | branch fold + local CSE | Fastalloc eligible regions; fallback | 199.901 | 5760 | 153 | 146.858 | 6.809
J2 | branch fold + local CSE | Ion eligible regions; fallback | 232.476 | 5760 | 153 | 147.128 | 6.797
J3 | branch fold + local CSE | Ion eligible regions; fallback | 215.128 | 5888 | 153 | 147.446 | 6.782
Abaseline | none | existing | 51.948 | 2816 | 303 | 2.063 | 484.641
A0 | none | existing | 56.866 | 2944 | 303 | 2.041 | 489.937
A1 | literal branch fold | Fastalloc call args only; no calls here | 48.801 | 2944 | 303 | 2.054 | 486.867
A2 | literal branch fold | Ion call args only; no calls here | 43.715 | 3072 | 303 | 2.08 | 480.821
A3 | literal branch fold | Ion call args only; no calls here | 32.849 | 2944 | 303 | 2.069 | 483.251

The input computes (x+7)² as two identical additions and a multiply. No branches or internal calls occur. Enabled passes need not transform this input. Regional allocation can retain original instructions; individual hits were not traced. O2 and O3 have no distinct new transformations here. No general speedup claim.

Intel i5-12600KF, Linux x86_64 CPU 2, rustc 1.100.0 release, GCC 16.2.1 -O2. One warmup round then 11 rotating serial rounds with fresh processes, warm OS file cache, no compiled module reuse. Median per column; no outliers removed. Each sample checks calc(9,7)=256 then sums 1,000,000 calls with x=i&255. M calls/s = 1000/run ms. Host load and frequency uncontrolled.

J time covers Instance::from_module after parsing, full budget and parallel compilation off. Runtime includes Instance::invoke. Code = jit_stats_snapshot bytes_emitted. A time covers compile on prepared NJVM IR, excluding file output and linking. Code = first text section; C calls the same level's prelinked, relocation-free text directly. Peak = Linux VmHWM of probe through measurement, including J execution, excluding separate C process for A. Combined release probe file size 5679952 → 6067872 bytes, including harness and both compilers; standalone compiler footprint needs evidence.

## Acceptance

- Passed: O0 selects existing paths; JIT level tests preserve true/false results, traps, repeated-add result 256 and cross-call result 72. AOT tests execute folded branches and SysV ABI fixtures at all levels. AArch64 emission passed.
- Passed: allocator unit coverage for fixed registers, moves and spill/reload recovery. Needs evidence: dynamic spill/reload counts on pressure workloads, V128 overflow arguments and AArch64 execution. Two cross-run tests ignored (Unicorn/tool requirements).
- Incomplete: whole-function allocation including JIT floating point, SIMD and cross-block liveness. NJVM uses the existing path outside call argument allocation.
- Incomplete: separate copy propagation, Micro-SROA, LICM, inlining, jump threading, unrolling, automatic SIMD and AOT CSE. The schedule lists goals, not proof of execution.
- Passed: optional counters and ordering unit tests. Incomplete: lazy entry thunks, background promotion, safe reclamation, budget fallback and profile-directed layout/devirtualization. Concurrency, stale pointers, MCU and thread budgets need evidence.
- Workspace: 1308 passed, 0 failed, 2 ignored.

## Reproduce

Run at the repository root with cached Cargo dependencies, Python 3, GCC and util-linux. Use a free CPU in place of 2 if needed. Raw samples: bench/levels/samples.csv.

```sh
cargo test --workspace --no-fail-fast
root=$PWD
tmp=$(mktemp -d)
git worktree add --detach "$tmp/main" d736b35
(cd "$tmp" && python3 "$root/bench/levels/build.py" "$tmp/main" && taskset -c 2 python3 "$root/bench/levels/run.py")
git worktree remove "$tmp/main"
```
