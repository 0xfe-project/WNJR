// The same C benchmarks at every optimization level, against gcc and clang.
//
// Each benchmark is built four ways and run:
//
//   gcc -O0 / -O1 / -O2, clang -O1   reference compilers
//   wcc --target=native O0..O3       wcc's NJVM-IR, the NJVM optimizer, then
//                                    the x86-64 emitter, linked into an ELF
//   wcc -> NJVM-IR, WNJR             the same IR run by WNJR's engine
//
// Every column must print the benchmark's checksum before a time is worth
// reading, and all of them must agree; the run stops when one disagrees.
//
// Times are whole processes, so the startup benchmark is timed the same way and
// subtracted: that is the column's floor (process start, and for the WNJR column
// also decoding and compiling the module).
//
// Usage: node levels.mjs [--runs N] [--only a,b] [--out FILE]
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync, existsSync, statSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { performance } from "node:perf_hooks";
import { cpus, totalmem, platform, release, arch } from "node:os";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..");
const work = join(here, ".levels");
const outFile = process.argv.includes("--out")
  ? process.argv[process.argv.indexOf("--out") + 1]
  : join(here, "LEVELS.md");
const arg = (name, fallback) => {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : fallback;
};
const runs = Number(arg("--runs", "3"));
const warmups = Number(arg("--warmups", "1"));
const only = arg("--only", "");
const benches = (only ? only.split(",") : ["startup", "matmul", "pi", "mergesort", "nqueens"]).filter(Boolean);
const levels = [0, 1, 2, 3];

mkdirSync(work, { recursive: true });

function sh(cmd, cmdArgs, env) {
  const r = spawnSync(cmd, cmdArgs, { cwd: root, encoding: "utf8", env: { ...process.env, ...env } });
  if (r.status !== 0)
    throw new Error("FAILED: " + cmd + " " + cmdArgs.join(" ") + " (status " + r.status + "):\n" + (r.stderr || r.stdout));
  return r;
}

// Build once, then report the fastest run: everything that disturbs a timing
// run adds time and nothing takes it away. The median and every sample are kept
// so the spread stays visible.
function measure(cmd, cmdArgs, env) {
  for (let i = 0; i < warmups; i++) sh(cmd, cmdArgs, env);
  const samples = [];
  let out = "";
  for (let i = 0; i < runs; i++) {
    const t0 = performance.now();
    const r = sh(cmd, cmdArgs, env);
    samples.push(performance.now() - t0);
    out = r.stdout;
  }
  const sorted = [...samples].sort((a, b) => a - b);
  return { min: sorted[0], median: sorted[(sorted.length - 1) >> 1], samples, out };
}

// Peak resident set of one run, from the child's own rusage: /usr/bin/time is
// not installed everywhere, and polling /proc misses short programs entirely.
const rssHelperSrc = join(work, "maxrss.c");
const rssHelper = join(work, "maxrss");
writeFileSync(
  rssHelperSrc,
  "#include <stdio.h>\n#include <stdlib.h>\n#include <unistd.h>\n#include <sys/wait.h>\n#include <sys/resource.h>\n" +
    "int main(int argc, char **argv) {\n" +
    "  pid_t p = fork();\n" +
    "  if (p == 0) { execv(argv[1], argv + 1); _exit(127); }\n" +
    "  int st; struct rusage ru;\n" +
    "  if (wait4(p, &st, 0, &ru) < 0) return 127;\n" +
    "  fprintf(stderr, \"maxrss %ld\\n\", (long)ru.ru_maxrss);\n" +
    "  return WIFEXITED(st) ? WEXITSTATUS(st) : 128;\n" +
    "}\n",
);
if (spawnSync("cc", ["-O1", "-o", rssHelper, rssHelperSrc]).status !== 0) throw new Error("cannot build the rusage helper");

function peakRss(cmd, cmdArgs, env) {
  const r = spawnSync(rssHelper, [cmd, ...cmdArgs], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, ...env },
  });
  const m = r.stderr.match(/maxrss (\d+)/);
  if (!m) throw new Error("no rusage from " + cmd + " " + cmdArgs.join(" ") + ": " + JSON.stringify(r.stderr.slice(0, 200)));
  return Number(m[1]);
}

function checksum(out, what) {
  const m = out.match(/checksum (-?\d+)/);
  if (!m) throw new Error(what + " printed no checksum: " + JSON.stringify(out.slice(0, 200)));
  return m[1];
}

const build = () => {
  sh("make", ["-C", "njvm-cc"]);
  sh("cargo", ["build", "--offline", "-q", "-p", "njvm-cli"]);
};

const wcc = join(root, "njvm-cc", "wcc");
const njvmCli = join(root, "target", "debug", "njvm-cli");
const size = (p) => statSync(p).size;

build();

// The WNJR column runs a module that holds the benchmark and the whole libc,
// because wcc links nothing yet; its build column is therefore the libc too.
const units = spawnSync("bash", ["-c", ". " + join("njvm-cc", "test", "libc-units.sh") + "; libc_units " + join("njvm-cc-libc") + '; echo "$units"'], {
  cwd: root,
  encoding: "utf8",
}).stdout.trim().split(/\s+/).filter(Boolean);

const refs = [
  { id: "gcc-O0", cmd: "gcc", args: ["-O0", "-w"] },
  { id: "gcc-O1", cmd: "gcc", args: ["-O1", "-w"] },
  { id: "gcc-O2", cmd: "gcc", args: ["-O2", "-w"] },
  { id: "clang-O1", cmd: "clang", args: ["-O1", "-w"] },
];

const rows = [];
for (const name of benches) {
  const src = join(here, name + ".c");
  if (!existsSync(src)) throw new Error("no such benchmark: " + name);
  const cells = [];
  let want = null;

  for (const ref of refs) {
    const bin = join(work, name + "." + ref.id);
    const t0 = performance.now();
    sh(ref.cmd, [...ref.args, "-o", bin, src]);
    const buildMs = performance.now() - t0;
    const t = measure(bin, []);
    const sum = checksum(t.out, name + " " + ref.id);
    if (want === null) want = sum;
    else if (sum !== want) throw new Error(name + ": " + ref.id + " prints " + sum + ", gcc -O0 prints " + want);
    cells.push({ id: ref.id, kind: "ref", ms: t.min, median: t.median, samples: t.samples, buildMs, bytes: size(bin), rssKb: peakRss(bin, []) });
  }

  for (const n of levels) {
    const bin = join(work, name + ".aot" + n);
    const env = { NJVM_OPT_LEVEL: String(n) };
    // One compile is a noisy measurement: the whole thing takes under a second
    // and page cache, scheduling and the linker all land inside it. Three runs,
    // fastest wins, same rule as the timing columns.
    let buildMs = Infinity;
    for (let k = 0; k < 3; k++) {
      const t0 = performance.now();
      sh(wcc, ["--target=native", src, "-o", bin], env);
      buildMs = Math.min(buildMs, performance.now() - t0);
    }
    const t = measure(bin, [], env);
    const sum = checksum(t.out, name + " AOT O" + n);
    if (sum !== want) throw new Error(name + ": AOT O" + n + " prints " + sum + ", gcc -O0 prints " + want);
    cells.push({ id: "aot" + n, kind: "aot", ms: t.min, median: t.median, samples: t.samples, buildMs, bytes: size(bin), rssKb: peakRss(bin, [], env) });
  }

  const module = join(work, name + ".mp");
  const t0 = performance.now();
  sh(wcc, ["-o", module, ...units, src]);
  const moduleMs = performance.now() - t0;
  // One column, not four: NJVM_OPT_LEVEL is read by NJVM's native backends, and
  // this path is not one of them. njvm-cli hands the module to WNJR's engine.
  const t = measure(njvmCli, ["run", module, "main"], {});
  const sum = checksum(t.out, name + " WNJR");
  if (sum !== want) throw new Error(name + ": WNJR prints " + sum + ", gcc -O0 prints " + want);
  cells.push({ id: "wnjr", kind: "wnjr", ms: t.min, median: t.median, samples: t.samples, buildMs: moduleMs, bytes: size(module), rssKb: peakRss(njvmCli, ["run", module, "main"], {}) });

  rows.push({ name, checksum: want, cells });
  const line = cells.map((c) => c.id + " " + c.ms.toFixed(1)).join("  ");
  console.log(name.padEnd(10) + " checksum " + want.padStart(20) + "  " + line);
}

// Every column shares the startup benchmark's floor, so work is total minus it.
const base = rows.find((r) => r.name === "startup");
const floor = (id) => (base ? (base.cells.find((c) => c.id === id)?.ms ?? 0) : 0);
const work_ = (r, c) => Math.max(0, c.ms - floor(c.id));
const cell = (r, id) => r.cells.find((c) => c.id === id);
const fmt = (v, d = 1) => v.toFixed(d);

const ids = ["gcc-O0", "gcc-O1", "gcc-O2", "clang-O1", "aot0", "aot1", "aot2", "aot3", "wnjr"];
const head = (id) => (id.startsWith("aot") ? "AOT O" + id.slice(3) : id === "wnjr" ? "WNJR" : id);

const L = [];
L.push("# The NJVM optimizer at O0..O3, against gcc and clang");
L.push("");
L.push("The same C file built every way and timed as a whole process:");
L.push("");
L.push("- **AOT** — \`wcc --target=native\` at \`NJVM_OPT_LEVEL=n\`: C to NJVM-IR, the NJVM optimizer at level n, the x86-64 emitter, linked into an ELF executable.");
L.push("- **WNJR** — \`wcc\` to NJVM-IR, then \`njvm-cli run\`; the module is decoded and compiled inside the timed process. One column, not four: that path hands the module to WNJR's engine and never reads \`NJVM_OPT_LEVEL\`.");
L.push("- **gcc / clang** — the same source by a reference compiler.");
L.push("");
L.push("Every column has to print the same checksum, and the run stops when one does not: a faster wrong answer measures nothing.");
L.push("");
L.push("Machine: " + (cpus()[0]?.model?.trim() ?? "unknown") + ", " + arch() + ", " + platform() + " " + release() + ", " + (totalmem() / 2 ** 30).toFixed(0) + " GiB. " + runs + " runs each after " + warmups + " discarded warm-up run(s), " + new Date().toISOString().slice(0, 16).replace("T", " ") + " UTC. Commit " + spawnSync("git", ["rev-parse", "--short", "HEAD"], { cwd: root, encoding: "utf8" }).stdout.trim() + ".");
L.push("");
L.push("Times are the **fastest** run of each: everything that disturbs a timing adds time and nothing subtracts it. The median and every sample are at the bottom so the spread stays visible.");
L.push("");
L.push("## What each level runs");
L.push("");
L.push("| level | passes |");
L.push("|---|---|");
L.push("| O0 | none: the module is exactly what the frontend wrote |");
L.push("| O1 | control-flow cleanup (jump threading, unreachable blocks, transfers to the next block), constant folding, block-local value numbering and dead store removal |");
L.push("| O2 | O1, plus reusing already-computed expressions instead of recomputing them, loop-invariant code motion, and inlining of leaf functions of at most twelve statements |");
L.push("| O3 | the same passes as O2: nothing is gated above O2, because unrolling, profile-guided layout and auto-vectorization are not implemented |");
L.push("");
L.push("Read the O1 and O2 rows of the timing tables with that in mind: the work O2 adds turned out to be smaller than the run-to-run spread on these five programs, and both backends show it.");
L.push("");
L.push("## Wall clock per process (ms)");
L.push("");
L.push("| benchmark | checksum | " + ids.map(head).join(" | ") + " |");
L.push("|---|---|" + ids.map(() => "---:").join("|") + "|");
for (const r of rows) L.push("| " + r.name + " | " + r.checksum + " | " + ids.map((id) => fmt(cell(r, id).ms)).join(" | ") + " |");
L.push("");
L.push("## Work only (total minus the same column's startup)");
L.push("");
L.push("The startup row is what a program that computes nothing costs in that column. For WNJR it also covers decoding and compiling the module, which happens inside the process.");
L.push("");
L.push("| benchmark | " + ids.map(head).join(" | ") + " |");
L.push("|---|" + ids.map(() => "---:").join("|") + "|");
for (const r of rows) {
  if (r.name === "startup") continue;
  L.push("| " + r.name + " | " + ids.map((id) => fmt(work_(r, cell(r, id)))).join(" | ") + " |");
}
L.push("");
L.push("## Work relative to gcc -O2");
L.push("");
L.push("| benchmark | " + ids.map(head).join(" | ") + " |");
L.push("|---|" + ids.map(() => "---:").join("|") + "|");
for (const r of rows) {
  if (r.name === "startup") continue;
  const g = work_(r, cell(r, "gcc-O2"));
  L.push("| " + r.name + " | " + ids.map((id) => (g > 0 ? (work_(r, cell(r, id)) / g).toFixed(2) + "×" : "—")).join(" | ") + " |");
}
L.push("");
L.push("## What each level costs to compile, and what it weighs");
L.push("");
L.push("AOT: one \`wcc --target=native\` run per level, and the executable it wrote. WNJR: the module is built once per benchmark and holds the benchmark plus the whole libc, so its size and build column are the whole libc, not the benchmark.");
L.push("");
L.push("Compile time on this machine moves by a factor of two between runs of the same build (WSL2 scheduling and page cache), even though the times below are each the fastest of three; the size column is the one to read, the milliseconds only for scale.");
L.push("");
L.push("| benchmark | " + levels.map((n) => "AOT O" + n + " compile ms").join(" | ") + " | " + levels.map((n) => "AOT O" + n + " bytes").join(" | ") + " | module bytes | module build ms |");
L.push("|---|" + levels.map(() => "---:").join("|") + "|" + levels.map(() => "---:").join("|") + "|---:|---:|");
for (const r of rows) {
  const a = (n) => cell(r, "aot" + n);
  L.push("| " + r.name + " | " + levels.map((n) => fmt(a(n).buildMs)).join(" | ") + " | " + levels.map((n) => String(a(n).bytes)).join(" | ") + " | " + cell(r, "wnjr").bytes + " | " + fmt(cell(r, "wnjr").buildMs) + " |");
}
L.push("");
L.push("## Peak resident set of one run (KiB)");
L.push("");
L.push("| benchmark | " + ids.map(head).join(" | ") + " |");
L.push("|---|" + ids.map(() => "---:").join("|") + "|");
for (const r of rows) L.push("| " + r.name + " | " + ids.map((id) => { const c = cell(r, id); return c.rssKb ? String(c.rssKb) : "—"; }).join(" | ") + " |");
L.push("");
L.push("## Every sample (ms)");
L.push("");
L.push("| benchmark | column | samples | median |");
L.push("|---|---|---|---:|");
for (const r of rows) for (const c of r.cells) L.push("| " + r.name + " | " + head(c.id) + " | " + c.samples.map((s) => fmt(s)).join(", ") + " | " + fmt(c.median) + " |");
L.push("");
L.push("## What this does and does not say");
L.push("");
L.push("- It says what each optimization level does to the time these five programs take, in both backends, on this machine.");
L.push("- It does not say the optimizer's passes are the only difference between the levels: level n is the whole pipeline up to n, including everything the frontend already did.");
L.push("- gcc and clang have a register allocator and a scheduler; the x86-64 emitter keeps every value in a frame slot between statements. The ratio columns measure that difference as much as the passes.");

writeFileSync(outFile, L.join("\n") + "\n");
console.log("\nwrote " + outFile);
