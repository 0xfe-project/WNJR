"""Linux: run from repo root after:
make -C njvm-cc wcc
cargo build --release -p njvm -p njvm-cli -p wnjr-cli --features njvm/jit
"""
import csv
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'target/release'
SOURCE = Path(__file__).with_name('check.c').resolve()


def sample(target, trial, out):
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        env = dict(os.environ, XDG_CACHE_HOME=str(work), WNJR_CACHE='1')

        def timed(*args):
            start = time.perf_counter_ns()
            proc = subprocess.run(args, cwd=work, env=env, capture_output=True, timeout=30)
            ms = (time.perf_counter_ns() - start) / 1e6
            if proc.returncode:
                raise RuntimeError((args, proc.returncode, proc.stdout, proc.stderr))
            return ms, proc.stdout

        for state in ('cold', 'hot'):
            cc, _ = timed(ROOT / 'njvm-cc/wcc', '--target=' + target, SOURCE, '-o', 'app.mp')
            if not any((work / 'wcc').iterdir()):
                raise RuntimeError('empty wcc cache')
            emit = 0
            if target == 'wasm':
                emit, _ = timed(BIN / 'njvm-cli', 'emit', 'app.mp', 'app.wasm')
                run, stdout = timed(BIN / 'wnjr-cli', 'app.wasm')
            else:
                run, stdout = timed(BIN / 'njvm-jit', 'app.mp')
            result = work / 'result'
            if stdout != b'12345 12 14 1.25\n' or result.read_bytes() != b'12345':
                raise RuntimeError((target, state, stdout, result))
            result.unlink()
            out.writerow([trial, target, state, cc, emit, cc + emit, run, cc + emit + run])


if __name__ == '__main__':
    writer = csv.writer(sys.stdout)
    writer.writerow('trial target cache wcc_ms emit_ms compile_ms run_ms total_ms'.split())
    for i in range(12):
        for name in (('njvm', 'wasm') if i % 2 == 0 else ('wasm', 'njvm')):
            sample(name, i + 1, writer)
