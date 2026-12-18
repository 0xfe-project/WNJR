# The NJVM optimizer at O0..O3, against gcc and clang

The same C file built every way and timed as a whole process:

- **AOT** — `wcc --target=native` at `NJVM_OPT_LEVEL=n`: C to NJVM-IR, the NJVM optimizer at level n, the x86-64 emitter, linked into an ELF executable.
- **WNJR** — `wcc` to NJVM-IR, then `njvm-cli run`; the module is decoded and compiled inside the timed process. One column, not four: that path hands the module to WNJR's engine and never reads `NJVM_OPT_LEVEL`.
- **gcc / clang** — the same source by a reference compiler.

Every column has to print the same checksum, and the run stops when one does not: a faster wrong answer measures nothing.

Machine: 12th Gen Intel(R) Core(TM) i5-12600KF, x64, linux 6.6.87.2-microsoft-standard-WSL2, 63 GiB. 3 runs each after 1 discarded warm-up run(s), 2026-12-18 09:59 UTC. Commit 0f98bf1.

Times are the **fastest** run of each: everything that disturbs a timing adds time and nothing subtracts it. The median and every sample are at the bottom so the spread stays visible.

## Wall clock per process (ms)

| benchmark | checksum | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 1 | 0.8 | 0.9 | 0.9 | 0.9 | 0.8 | 0.9 | 0.9 | 0.8 | 130.5 |
| matmul | 10276522263000 | 287.7 | 266.7 | 130.2 | 262.4 | 2526.7 | 2370.6 | 2323.5 | 2321.6 | 436.4 |
| pi | 452413269 | 309.0 | 226.1 | 212.6 | 206.0 | 6467.1 | 4876.0 | 4863.9 | 4899.9 | 542.9 |
| mergesort | 4579674966457524707 | 127.8 | 85.7 | 84.1 | 59.1 | 952.8 | 927.5 | 917.1 | 923.8 | 273.3 |
| nqueens | 365596 | 227.7 | 142.2 | 136.4 | 140.9 | 767.0 | 716.8 | 716.3 | 713.1 | 322.4 |

## Work only (total minus the same column's startup)

The startup row is what a program that computes nothing costs in that column. For WNJR it also covers decoding and compiling the module, which happens inside the process.

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| matmul | 286.8 | 265.8 | 129.3 | 261.6 | 2525.9 | 2369.7 | 2322.6 | 2320.8 | 306.0 |
| pi | 308.2 | 225.2 | 211.7 | 205.1 | 6466.2 | 4875.1 | 4863.0 | 4899.1 | 412.4 |
| mergesort | 127.0 | 84.9 | 83.2 | 58.2 | 951.9 | 926.6 | 916.1 | 923.0 | 142.8 |
| nqueens | 226.8 | 141.3 | 135.5 | 140.1 | 766.1 | 715.9 | 715.4 | 712.3 | 192.0 |

## Work relative to gcc -O2

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| matmul | 2.22× | 2.06× | 1.00× | 2.02× | 19.53× | 18.32× | 17.96× | 17.94× | 2.37× |
| pi | 1.46× | 1.06× | 1.00× | 0.97× | 30.54× | 23.03× | 22.97× | 23.14× | 1.95× |
| mergesort | 1.53× | 1.02× | 1.00× | 0.70× | 11.44× | 11.13× | 11.01× | 11.09× | 1.72× |
| nqueens | 1.67× | 1.04× | 1.00× | 1.03× | 5.65× | 5.28× | 5.28× | 5.26× | 1.42× |

## What each level costs to compile, and what it weighs

AOT: one `wcc --target=native` run per level, and the executable it wrote. WNJR: the module is built once per benchmark and holds the benchmark plus the whole libc, so its size and build column are the whole libc, not the benchmark.

| benchmark | AOT O0 compile ms | AOT O1 compile ms | AOT O2 compile ms | AOT O3 compile ms | AOT O0 bytes | AOT O1 bytes | AOT O2 bytes | AOT O3 bytes | module bytes | module build ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 82.0 | 83.4 | 116.2 | 116.9 | 20248 | 20248 | 20248 | 20248 | 5418300 | 423.7 |
| matmul | 120.5 | 176.8 | 96.3 | 221.2 | 6328096 | 6328096 | 6328096 | 6328096 | 5430247 | 396.3 |
| pi | 119.5 | 147.9 | 106.0 | 78.3 | 24344 | 24344 | 24344 | 24344 | 5421182 | 391.2 |
| mergesort | 192.2 | 96.4 | 183.1 | 141.2 | 8049096 | 8049096 | 8049096 | 8049096 | 5437760 | 391.3 |
| nqueens | 139.1 | 82.5 | 79.4 | 82.8 | 28544 | 24448 | 24448 | 24448 | 5423323 | 393.2 |

## Peak resident set of one run (KiB)

| benchmark | gcc-O0 | gcc-O1 | gcc-O2 | clang-O1 | AOT O0 | AOT O1 | AOT O2 | AOT O3 | WNJR |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| startup | 1664 | 1664 | 1536 | 1664 | 1664 | 1664 | 1664 | 1664 | 57604 |
| matmul | 7808 | 7808 | 7808 | 7808 | 7808 | 7808 | 7808 | 7808 | 63696 |
| pi | 1664 | 1664 | 1664 | 1664 | 1664 | 1536 | 1536 | 1536 | 51532 |
| mergesort | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 9472 | 65544 |
| nqueens | 1664 | 1664 | 1664 | 1664 | 1536 | 1664 | 1664 | 1664 | 57904 |

## Every sample (ms)

| benchmark | column | samples | median |
|---|---|---|---:|
| startup | gcc-O0 | 1.0, 1.0, 0.8 | 1.0 |
| startup | gcc-O1 | 4.5, 1.0, 0.9 | 1.0 |
| startup | gcc-O2 | 0.9, 0.9, 1.1 | 0.9 |
| startup | clang-O1 | 0.9, 0.9, 0.9 | 0.9 |
| startup | AOT O0 | 0.9, 0.8, 0.9 | 0.9 |
| startup | AOT O1 | 1.0, 0.9, 0.9 | 0.9 |
| startup | AOT O2 | 1.0, 0.9, 0.9 | 0.9 |
| startup | AOT O3 | 1.0, 0.9, 0.8 | 0.9 |
| startup | WNJR | 131.5, 130.5, 130.9 | 130.9 |
| matmul | gcc-O0 | 287.7, 287.8, 288.3 | 287.8 |
| matmul | gcc-O1 | 285.8, 266.7, 281.4 | 281.4 |
| matmul | gcc-O2 | 142.3, 132.4, 130.2 | 132.4 |
| matmul | clang-O1 | 262.4, 270.4, 265.5 | 265.5 |
| matmul | AOT O0 | 2873.2, 2542.3, 2526.7 | 2542.3 |
| matmul | AOT O1 | 2370.6, 2400.0, 2448.9 | 2400.0 |
| matmul | AOT O2 | 2333.5, 2323.5, 2336.2 | 2333.5 |
| matmul | AOT O3 | 2321.6, 2327.9, 2350.0 | 2327.9 |
| matmul | WNJR | 474.8, 436.4, 447.3 | 447.3 |
| pi | gcc-O0 | 315.7, 312.6, 309.0 | 312.6 |
| pi | gcc-O1 | 226.6, 226.1, 226.9 | 226.6 |
| pi | gcc-O2 | 214.7, 212.6, 214.4 | 214.4 |
| pi | clang-O1 | 206.0, 225.0, 229.2 | 225.0 |
| pi | AOT O0 | 6467.1, 6564.2, 6656.7 | 6564.2 |
| pi | AOT O1 | 4893.2, 4876.0, 4894.1 | 4893.2 |
| pi | AOT O2 | 4933.5, 4863.9, 4874.2 | 4874.2 |
| pi | AOT O3 | 4899.9, 4901.6, 4941.5 | 4901.6 |
| pi | WNJR | 549.9, 551.2, 542.9 | 549.9 |
| mergesort | gcc-O0 | 128.8, 127.8, 130.5 | 128.8 |
| mergesort | gcc-O1 | 85.7, 86.7, 87.2 | 86.7 |
| mergesort | gcc-O2 | 85.8, 85.3, 84.1 | 85.3 |
| mergesort | clang-O1 | 61.4, 59.1, 59.3 | 59.3 |
| mergesort | AOT O0 | 957.9, 969.5, 952.8 | 957.9 |
| mergesort | AOT O1 | 952.1, 927.5, 930.4 | 930.4 |
| mergesort | AOT O2 | 917.1, 934.2, 943.3 | 934.2 |
| mergesort | AOT O3 | 947.6, 925.1, 923.8 | 925.1 |
| mergesort | WNJR | 273.3, 275.4, 276.6 | 275.4 |
| nqueens | gcc-O0 | 229.3, 227.7, 231.2 | 229.3 |
| nqueens | gcc-O1 | 143.9, 142.2, 145.3 | 143.9 |
| nqueens | gcc-O2 | 136.4, 137.0, 137.9 | 137.0 |
| nqueens | clang-O1 | 140.9, 142.0, 141.5 | 141.5 |
| nqueens | AOT O0 | 779.0, 779.5, 767.0 | 779.0 |
| nqueens | AOT O1 | 716.8, 723.6, 730.6 | 723.6 |
| nqueens | AOT O2 | 716.3, 725.6, 722.0 | 722.0 |
| nqueens | AOT O3 | 713.1, 715.1, 734.6 | 715.1 |
| nqueens | WNJR | 325.7, 322.4, 327.2 | 325.7 |

## What this does and does not say

- It says what each optimization level does to the time these five programs take, in both backends, on this machine.
- It does not say the optimizer's passes are the only difference between the levels: level n is the whole pipeline up to n, including everything the frontend already did.
- gcc and clang have a register allocator and a scheduler; the x86-64 emitter keeps every value in a frame slot between statements. The ratio columns measure that difference as much as the passes.
