#!/usr/bin/env node
// Stage 10 Unified SSA Reproducible Benchmark Matrix
// Compares on the same host, toolchain, and fixed input cache:
//   - Pre-refactor baseline (f72baa5): AOT O0..O3, WNJR JIT (O0, pre-refactor njvm-cli ignores NJVM_OPT_LEVEL)
//   - Final unified SSA (HEAD): NJVM AOT O0..O3, NJVM JIT O0..O3, WNJR JIT O0..O3
//   - Reference compilers: gcc -O0, gcc -O1, gcc -O2, clang -O1, clang -O2
//
// Benchmarks: startup (floor) + matmul, pi, mergesort, nqueens
// Runs: 1 warmup + 5 measured runs per cell (configurable via --runs N), checksum verified on every run.
// Metrics: compile_ms, code_bytes, peak_rss_kb, wall_ms (min/median/stdev/iqr/samples),
//          startup_floor_ms, net_run_ms, throughput (runs/sec = 1000/net_run_ms).

import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync, existsSync, statSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { performance } from "node:perf_hooks";
import { cpus, totalmem, platform, release, arch } from "node:os";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..", "..");
const work = join("/tmp", "wnjr-stage10-bench");
mkdirSync(work, { recursive: true });

const arg = (name, fallback) => {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : fallback;
};
const RUNS = Number(arg("--runs", "5"));
const WARMUPS = Number(arg("--warmups", "1"));
const BASE_DIR = arg("--base-dir", "/tmp/wnjr-stage1-base");
const OUT_JSON = arg("--out-json", join(work, "results.json"));
const OUT_MD = arg("--out-md", join(work, "RESULTS.md"));

const only = arg("--only", "");
const benches = (only ? only.split(",") : ["startup", "matmul", "pi", "mergesort", "nqueens"]).filter(Boolean);
const levels = [0, 1, 2, 3];

// Build rusage peak-RSS helper
const rssSrc = join(work, "maxrss.c");
const rssBin = join(work, "maxrss");
writeFileSync(
  rssSrc,
  `#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <sys/wait.h>
#include <sys/resource.h>
int main(int argc, char **argv) {
  pid_t p = fork();
  if (p == 0) { execv(argv[1], argv + 1); _exit(127); }
  int st; struct rusage ru;
  if (wait4(p, &st, 0, &ru) < 0) return 127;
  fprintf(stderr, "maxrss %ld\\n", (long)ru.ru_maxrss);
  return WIFEXITED(st) ? WEXITSTATUS(st) : 128;
}
`
);
if (spawnSync("cc", ["-O1", "-o", rssBin, rssSrc]).status !== 0) {
  throw new Error("failed to build maxrss helper");
}

function sh(cmd, cmdArgs, env = {}, cwd = root) {
  const r = spawnSync(cmd, cmdArgs, { cwd, encoding: "utf8", env: { ...process.env, ...env } });
  if (r.status !== 0) {
    throw new Error(`FAILED: ${cmd} ${cmdArgs.join(" ")} (exit ${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r;
}

function checksum(out, label) {
  const m = out.match(/checksum (-?\d+)/);
  if (!m) throw new Error(`${label} printed no checksum: ${JSON.stringify(out.slice(0, 200))}`);
  return m[1];
}

function stats(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const n = sorted.length;
  const min = sorted[0];
  const max = sorted[n - 1];
  const median = n % 2 === 1 ? sorted[(n - 1) / 2] : (sorted[n / 2 - 1] + sorted[n / 2]) / 2;
  const mean = sorted.reduce((a, b) => a + b, 0) / n;
  const variance = sorted.reduce((a, b) => a + (b - mean) ** 2, 0) / n;
  const stdev = Math.sqrt(variance);
  const q1 = sorted[Math.floor(n * 0.25)];
  const q3 = sorted[Math.floor(n * 0.75)];
  return { min, median, max, mean, stdev, iqr: q3 - q1, samples };
}

function measure(cmd, cmdArgs, env = {}, expectedChecksum = null, label = "") {
  let out = "";
  for (let w = 0; w < WARMUPS; w++) {
    const r = sh(cmd, cmdArgs, env);
    out = r.stdout;
    if (expectedChecksum !== null) {
      const got = checksum(out, label + " warmup");
      if (got !== expectedChecksum) throw new Error(`${label}: warmup checksum ${got} != ${expectedChecksum}`);
    }
  }
  const samples = [];
  for (let i = 0; i < RUNS; i++) {
    const t0 = performance.now();
    const r = sh(cmd, cmdArgs, env);
    const dt = performance.now() - t0;
    out = r.stdout;
    if (expectedChecksum !== null) {
      const got = checksum(out, label + " run#" + i);
      if (got !== expectedChecksum) throw new Error(`${label}: run#${i} checksum ${got} != ${expectedChecksum}`);
    }
    samples.push(dt);
  }
  // Peak RSS measured once via wait4(ru_maxrss)
  const rr = spawnSync(rssBin, [cmd, ...cmdArgs], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, ...env },
  });
  const mm = rr.stderr.match(/maxrss (\d+)/);
  const rssKb = mm ? Number(mm[1]) : 0;
  return { ...stats(samples), rssKb, out };
}

function textSectionBytes(elfPath) {
  const r = spawnSync("size", ["-A", elfPath], { encoding: "utf8" });
  if (r.status === 0) {
    const m = r.stdout.match(/^\.text\s+(\d+)/m);
    if (m) return Number(m[1]);
  }
  return statSync(elfPath).size;
}

const wcc = join(root, "njvm-cc", "wcc");
const njvmJit = join(root, "target", "release", "njvm-jit");
const njvmCli = join(root, "target", "release", "njvm-cli");

const skipBase = process.argv.includes("--skip-base");
const onlyBase = process.argv.includes("--only-base");
const hasBase = !skipBase && existsSync(join(BASE_DIR, "njvm-cc", "wcc")) && existsSync(join(BASE_DIR, "target", "release", "njvm-cli"));
const baseWcc = join(BASE_DIR, "njvm-cc", "wcc");
const baseNjvmCli = join(BASE_DIR, "target", "release", "njvm-cli");

const units = spawnSync(
  "bash",
  ["-c", `. njvm-cc/test/libc-units.sh; libc_units njvm-cc-libc; echo "$units"`],
  { cwd: root, encoding: "utf8" }
).stdout.trim().split(/\s+/).filter(Boolean);

const refs = [
  { id: "gcc-O0", cmd: "gcc", args: ["-O0", "-w"] },
  { id: "gcc-O1", cmd: "gcc", args: ["-O1", "-w"] },
  { id: "gcc-O2", cmd: "gcc", args: ["-O2", "-w"] },
  { id: "clang-O1", cmd: "clang", args: ["-O1", "-w"] },
  { id: "clang-O2", cmd: "clang", args: ["-O2", "-w"] },
];

const headSha = sh("git", ["rev-parse", "--short", "HEAD"]).stdout.trim();
const baseSha = hasBase ? sh("git", ["-C", BASE_DIR, "rev-parse", "--short", "HEAD"]).stdout.trim() : "unavailable";
const rustcVer = sh("rustc", ["--version"]).stdout.trim();
const gccVer = sh("gcc", ["--version"]).stdout.split("\n")[0].trim();
const clangVer = sh("clang", ["--version"]).stdout.split("\n")[0].trim();

const allRows = {};

for (const name of benches) {
  const src = join(root, "njvm-cc", "bench", name + ".c");
  const cells = {};
  let want = null;

  // 1. Reference compilers (GCC / Clang)
  for (const ref of refs) {
    const bin = join(work, `${name}.${ref.id}`);
    const t0 = performance.now();
    sh(ref.cmd, [...ref.args, "-o", bin, src]);
    const compileMs = performance.now() - t0;
    const m = measure(bin, [], {}, want, `${name} ${ref.id}`);
    const cs = checksum(m.out, `${name} ${ref.id}`);
    if (want === null) want = cs;
    cells[ref.id] = {
      compileMs,
      fileBytes: statSync(bin).size,
      textBytes: textSectionBytes(bin),
      ...m,
      out: undefined,
    };
  }

  // 2. Fixed input IR cache for final HEAD (emit .njvm and .mp once per benchmark)
  const njvmFile = join(work, `${name}.njvm`);
  const tEmitNjvm = performance.now();
  sh(wcc, ["--target=native", "--emit-njvm", src, "-o", njvmFile]);
  const emitNjvmMs = performance.now() - tEmitNjvm;

  const mpFile = join(work, `${name}.mp`);
  const tEmitMp = performance.now();
  sh(wcc, ["-o", mpFile, ...units, src]);
  const emitMpMs = performance.now() - tEmitMp;

  // 3. Pre-refactor baseline (f72baa5): AOT O0..O3 + WNJR JIT (O0)
  if (hasBase) {
    for (const lv of levels) {
      const bin = join(work, `${name}.base-aot-O${lv}`);
      const env = { NJVM_OPT_LEVEL: String(lv) };
      const t0 = performance.now();
      sh(baseWcc, ["--target=native", src, "-o", bin], env, BASE_DIR);
      const compileMs = performance.now() - t0;
      const m = measure(bin, [], env, want, `${name} base-AOT-O${lv}`);
      cells[`base-aot-O${lv}`] = {
        compileMs,
        fileBytes: statSync(bin).size,
        textBytes: textSectionBytes(bin),
        ...m,
        out: undefined,
      };
    }
    const baseMp = join(work, `${name}.base.mp`);
    sh(baseWcc, ["-o", baseMp, ...units, src], {}, BASE_DIR);
    const m = measure(baseNjvmCli, ["run", baseMp, "main"], {}, want, `${name} base-WNJR`);
    cells["base-wnjr"] = {
      compileMs: emitMpMs,
      fileBytes: statSync(baseMp).size,
      textBytes: 0,
      ...m,
      out: undefined,
    };
  }

  if (!onlyBase) {
  // 4. Final HEAD: NJVM AOT O0..O3
  for (const lv of levels) {
    const bin = join(work, `${name}.aot-O${lv}`);
    const env = { NJVM_OPT_LEVEL: String(lv) };
    const t0 = performance.now();
    sh(wcc, ["--target=native", src, "-o", bin], env);
    const compileMs = performance.now() - t0;
    const m = measure(bin, [], env, want, `${name} AOT-O${lv}`);
    cells[`aot-O${lv}`] = {
      compileMs,
      fileBytes: statSync(bin).size,
      textBytes: textSectionBytes(bin),
      ...m,
      out: undefined,
    };
  }

  // 5. Final HEAD: NJVM JIT O0..O3 (runs fixed cached .njvm)
  for (const lv of levels) {
    const env = { NJVM_OPT_LEVEL: String(lv) };
    const m = measure(njvmJit, [njvmFile], env, want, `${name} NJVM-JIT-O${lv}`);
    cells[`njvm-jit-O${lv}`] = {
      compileMs: emitNjvmMs,
      fileBytes: statSync(njvmFile).size,
      textBytes: 0,
      ...m,
      out: undefined,
    };
  }

  // 6. Final HEAD: WNJR JIT O0..O3 (runs fixed cached .mp with NJVM_OPT_LEVEL)
  for (const lv of levels) {
    const env = { NJVM_OPT_LEVEL: String(lv) };
    const m = measure(njvmCli, ["run", mpFile, "main"], env, want, `${name} WNJR-JIT-O${lv}`);
    cells[`wnjr-jit-O${lv}`] = {
      compileMs: emitMpMs,
      fileBytes: statSync(mpFile).size,
      textBytes: 0,
      ...m,
      out: undefined,
    };
  }

  }
  allRows[name] = { checksum: want, cells };
  console.error(`completed ${name} (checksum ${want})`);
}

// Compute net run time (subtracting startup floor) and throughput (runs/sec)
const startupCells = allRows.startup?.cells ?? {};
for (const name of benches) {
  for (const [col, cell] of Object.entries(allRows[name].cells)) {
    const floor = startupCells[col]?.median ?? 0;
    cell.startupFloorMs = floor;
    cell.netMedianMs = name === "startup" ? cell.median : Math.max(0.01, cell.median - floor);
    cell.throughputRunsPerSec = name === "startup" ? 1000 / Math.max(0.01, cell.median) : 1000 / cell.netMedianMs;
  }
}

const payload = {
  meta: {
    timestamp: new Date().toISOString(),
    headSha,
    baseSha,
    cpu: cpus()[0]?.model ?? "unknown",
    platform: `${platform()} ${release()} ${arch()}`,
    ramGiB: Math.round(totalmem() / (1024 ** 3)),
    rustcVer,
    gccVer,
    clangVer,
    warmups: WARMUPS,
    runs: RUNS,
  },
  rows: allRows,
};

writeFileSync(OUT_JSON, JSON.stringify(payload, null, 2));

// Render compact Markdown summary
const cols = [
  "gcc-O0", "gcc-O1", "gcc-O2", "clang-O1", "clang-O2",
  ...(hasBase ? ["base-aot-O0", "base-aot-O2", "base-wnjr"] : []),
  "aot-O0", "aot-O1", "aot-O2", "aot-O3",
  "njvm-jit-O0", "njvm-jit-O1", "njvm-jit-O2", "njvm-jit-O3",
  "wnjr-jit-O0", "wnjr-jit-O1", "wnjr-jit-O2", "wnjr-jit-O3",
];

let md = `# Stage 10 Unified SSA Benchmark Results (${headSha} vs base ${baseSha})\n\n`;
md += `- Host: ${payload.meta.cpu}, ${payload.meta.platform}, ${payload.meta.ramGiB} GiB RAM\n`;
md += `- Toolchain: ${rustcVer} | ${gccVer} | ${clangVer}\n`;
md += `- Protocol: ${WARMUPS} warmup + ${RUNS} measured runs per cell, checksum verified every run.\n\n`;
md += `## Wall-Clock Median (ms)\n\n| bench | checksum | ${cols.join(" | ")} |\n|---|---| ${cols.map(() => "---:").join(" | ")} |\n`;
for (const name of benches) {
  const row = allRows[name];
  md += `| ${name} | ${row.checksum} | ${cols.map(c => row.cells[c] ? row.cells[c].median.toFixed(1) : "—").join(" | ")} |\n`;
}
md += `\n## Net Run Median (wall - startup floor, ms)\n\n| bench | ${cols.join(" | ")} |\n|---| ${cols.map(() => "---:").join(" | ")} |\n`;
for (const name of benches.filter(b => b !== "startup")) {
  const row = allRows[name];
  md += `| ${name} | ${cols.map(c => row.cells[c] ? row.cells[c].netMedianMs.toFixed(1) : "—").join(" | ")} |\n`;
}

writeFileSync(OUT_MD, md);
console.log(md);
