# The NJVM optimizer at O0..O3, against gcc and clang

The same C file built every way and timed as a whole process:

- **AOT** — `wcc --target=native` at `NJVM_OPT_LEVEL=n`: C to NJVM-IR, the NJVM optimizer at level n, the x86-64 emitter, linked into an ELF executable.
- **WNJR** — `wcc` to NJVM-IR, then `njvm-cli run`; the module is decoded and compiled inside the timed process. One column, not four: that path hands the module to WNJR's engine and never reads `NJVM_OPT_LEVEL`.
- **gcc / clang** — the same source by a reference compiler.

Every column has to print the same checksum, and the run stops when one does not: a faster wrong answer measures nothing.

Machine: 12th Gen Intel(R) Core(TM) i5-12600KF, x64, linux 6.6.87.2-microsoft-standard-WSL2, 63 GiB. 3 runs each after 1 discarded warm-up run(s), 2026-12-18 10:17 UTC. Commit b8be53e.

Times are the **fastest** run of each: everything that disturbs a timing adds time and nothing subtracts it. The median and every sample are at the bottom so the spread stays visible.

## What each level runs

| level | passes |
|---|---|
| O0 | none: the module is exactly what the frontend wrote |
| O1 | control-flow cleanup (jump threading, unreachable blocks, transfers to the next block), constant folding, block-local value numbering and dead store removal |
| O2 | O1, plus reusing already-computed expressions instead of recomputing them, loop-invariant code motion, and inlining of leaf functions of at most twelve statements |
| O3 | the same passes as O2: nothing is gated above O2, because unrolling, profile-guided layout and auto-vectorization are not implemented |

Read the O1 and O2 rows of the timing tables with that in mind: the work O2 adds turned out to be smaller than the run-to-run spread on these five programs, and both backends show it.

## Wall clock per process (ms)

| benchmark | checksum | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 1 | 1.0 | 0.9 | 1.0 | 1.0 | 0.9 | 0.9 | 0.9 | 1.0 | 138.2 |
| matmul | 10276522263000 | 294.2 | 262.5 | 129.8 | 265.0 | 2537.0 | 2326.0 | 2369.6 | 2341.8 | 451.8 |
| pi | 452413269 | 305.5 | 222.6 | 211.2 | 219.3 | 6380.2 | 4850.4 | 4868.3 | 4922.3 | 542.9 |
| mergesort | 4579674966457524707 | 122.1 | 82.4 | 82.0 | 60.8 | 979.0 | 926.7 | 946.4 | 937.6 | 282.1 |
| nqueens | 365596 | 224.6 | 140.6 | 134.9 | 140.9 | 758.5 | 710.3 | 727.9 | 717.4 | 322.3 |

## Work only (total minus the same column's startup)

The startup row is what a program that computes nothing costs in that column. For WNJR it also covers decoding and compiling the module, which happens inside the process.

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| matmul | 293.1 | 261.6 | 128.8 | 264.0 | 2536.1 | 2325.1 | 2368.7 | 2340.8 | 313.6 |
| pi | 304.5 | 221.7 | 210.3 | 218.3 | 6379.3 | 4849.5 | 4867.5 | 4921.3 | 404.7 |
| mergesort | 121.1 | 81.5 | 81.0 | 59.8 | 978.1 | 925.9 | 945.5 | 936.6 | 144.0 |
| nqueens | 223.6 | 139.7 | 134.0 | 139.9 | 757.7 | 709.5 | 727.0 | 716.4 | 184.1 |

## Work relative to gcc -O2

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| matmul | 2.28× | 2.03× | 1.00× | 2.05× | 19.69× | 18.05× | 18.39× | 18.17× | 2.43× |
| pi | 1.45× | 1.05× | 1.00× | 1.04× | 30.34× | 23.07× | 23.15× | 23.41× | 1.92× |
| mergesort | 1.50× | 1.01× | 1.00× | 0.74× | 12.08× | 11.43× | 11.67× | 11.56× | 1.78× |
| nqueens | 1.67× | 1.04× | 1.00× | 1.04× | 5.66× | 5.30× | 5.43× | 5.35× | 1.37× |

## What each level costs to compile, and what it weighs

AOT: one `wcc --target=native` run per level, and the executable it wrote. WNJR: the module is built once per benchmark and holds the benchmark plus the whole libc, so its size and build column are the whole libc, not the benchmark.

Compile time on this machine moves by a factor of two between runs of the same build (WSL2 scheduling and page cache), even though the times below are each the fastest of three; the size column is the one to read, the milliseconds only for scale.

| benchmark | AOT O0 compile ms | AOT O1 compile ms | AOT O2 compile ms | AOT O3 compile ms | AOT O0 bytes | AOT O1 bytes | AOT O2 bytes | AOT O3 bytes | module bytes | module build ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 98.4 | 123.6 | 95.7 | 77.8 | 20248 | 20248 | 20248 | 20248 | 5418300 | 369.9 |
| matmul | 96.1 | 153.8 | 226.8 | 153.3 | 6328096 | 6328096 | 6328096 | 6328096 | 5430247 | 391.5 |
| pi | 78.6 | 104.2 | 77.1 | 87.4 | 24344 | 24344 | 24344 | 24344 | 5421182 | 392.5 |
| mergesort | 98.0 | 112.7 | 108.3 | 96.1 | 8049096 | 8049096 | 8049096 | 8049096 | 5437760 | 400.4 |
| nqueens | 80.1 | 137.0 | 102.0 | 118.8 | 28544 | 24448 | 24448 | 24448 | 5423323 | 379.0 |

## Peak resident set of one run (KiB)

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 57608 |
| matmul | 7808 | 7808 | 7552 | 7808 | 7808 | 7808 | 7808 | 7808 | 63568 |
| pi | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 51164 |
| mergesort | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 65148 |
| nqueens | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 1664 | 58164 |

## Every sample (ms)

| benchmark | column | samples | median |
|---|---|---|---:|
| startup | gcc-O0 | 1.1, 1.1, 1.0 | 1.1 |
| startup | gcc-O1 | 1.5, 0.9, 0.9 | 0.9 |
| startup | gcc-O2 | 1.0, 1.0, 1.0 | 1.0 |
| startup | clang-O1 | 1.0, 1.0, 1.0 | 1.0 |
| startup | AOT O0 | 1.0, 0.9, 0.9 | 0.9 |
| startup | AOT O1 | 1.1, 0.9, 0.9 | 0.9 |
| startup | AOT O2 | 1.0, 0.9, 0.9 | 0.9 |
| startup | AOT O3 | 1.1, 1.0, 1.0 | 1.0 |
| startup | WNJR | 145.3, 138.6, 138.2 | 138.6 |
| matmul | gcc-O0 | 294.2, 300.3, 296.0 | 296.0 |
| matmul | gcc-O1 | 270.5, 271.5, 262.5 | 270.5 |
| matmul | gcc-O2 | 137.1, 129.8, 135.7 | 135.7 |
| matmul | clang-O1 | 278.2, 272.3, 265.0 | 272.3 |
| matmul | AOT O0 | 2537.0, 2548.8, 2548.4 | 2548.4 |
| matmul | AOT O1 | 2326.0, 2343.3, 2328.2 | 2328.2 |
| matmul | AOT O2 | 2369.6, 2448.3, 2398.4 | 2398.4 |
| matmul | AOT O3 | 2380.5, 2364.1, 2341.8 | 2364.1 |
| matmul | WNJR | 451.8, 456.2, 454.3 | 454.3 |
| pi | gcc-O0 | 305.5, 306.4, 307.6 | 306.4 |
| pi | gcc-O1 | 223.0, 222.6, 224.7 | 223.0 |
| pi | gcc-O2 | 218.2, 212.2, 211.2 | 212.2 |
| pi | clang-O1 | 219.3, 225.6, 229.2 | 225.6 |
| pi | AOT O0 | 6497.4, 6380.2, 6447.4 | 6447.4 |
| pi | AOT O1 | 4890.3, 4909.2, 4850.4 | 4890.3 |
| pi | AOT O2 | 4885.7, 4868.3, 5001.2 | 4885.7 |
| pi | AOT O3 | 4922.3, 4951.0, 4979.3 | 4951.0 |
| pi | WNJR | 550.1, 551.8, 542.9 | 550.1 |
| mergesort | gcc-O0 | 124.2, 124.9, 122.1 | 124.2 |
| mergesort | gcc-O1 | 82.4, 85.1, 84.1 | 84.1 |
| mergesort | gcc-O2 | 83.2, 82.8, 82.0 | 82.8 |
| mergesort | clang-O1 | 61.8, 61.4, 60.8 | 61.4 |
| mergesort | AOT O0 | 979.0, 995.6, 979.0 | 979.0 |
| mergesort | AOT O1 | 927.5, 926.7, 929.3 | 927.5 |
| mergesort | AOT O2 | 957.5, 966.9, 946.4 | 957.5 |
| mergesort | AOT O3 | 938.3, 941.6, 937.6 | 938.3 |
| mergesort | WNJR | 283.5, 283.8, 282.1 | 283.5 |
| nqueens | gcc-O0 | 228.3, 228.2, 224.6 | 228.2 |
| nqueens | gcc-O1 | 141.6, 142.5, 140.6 | 141.6 |
| nqueens | gcc-O2 | 136.8, 135.9, 134.9 | 135.9 |
| nqueens | clang-O1 | 143.4, 142.5, 140.9 | 142.5 |
| nqueens | AOT O0 | 759.0, 758.5, 771.4 | 759.0 |
| nqueens | AOT O1 | 731.3, 710.3, 716.2 | 716.2 |
| nqueens | AOT O2 | 744.8, 729.9, 727.9 | 729.9 |
| nqueens | AOT O3 | 720.8, 717.4, 720.6 | 720.6 |
| nqueens | WNJR | 322.3, 329.2, 322.4 | 322.4 |

## What this does and does not say

- It says what each optimization level does to the time these five programs take, in both backends, on this machine.
- It does not say the optimizer's passes are the only difference between the levels: level n is the whole pipeline up to n, including everything the frontend already did.
- gcc and clang have a register allocator and a scheduler; the x86-64 emitter keeps every value in a frame slot between statements. The ratio columns measure that difference as much as the passes.
