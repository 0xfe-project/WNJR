#!/bin/bash
set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
cc="$root/njvm-cc/wcc"
runner="$root/target/debug/njvm-cli"
work=${TMPDIR:-/tmp}/njvm-cc-gc
rm -rf "$work"
mkdir -p "$work" || exit 1

make -C "$root/njvm-cc" >/dev/null || exit 1
if ! cargo build --offline -q --manifest-path "$root/Cargo.toml" -p njvm-cli --bin njvm-cli 2>"$work/cargo.err"; then
    cat "$work/cargo.err"
    exit 1
fi

if [ "$#" -gt 0 ]; then
    cases="$*"
else
    cases=""
    for src in "$here"/*.c; do cases="$cases $(basename "$src" .c)"; done
fi

pass=0
fail=0
for name in $cases; do
    src="$here/$name.c"
    if [[ "$name" == roots-thread || "$name" == thread-* ]]; then
        libc_srcs=$(cd "$root/njvm-cc-libc" && find . -name '*.c' | LC_ALL=C sort | sed 's|^\./||' \
            | grep -v 'src/__init_tls.c' | grep -v 'src/malloc.c' \
            | grep -v 'src/crt1-command.c' | grep -v 'src/__main_void.c' \
            | sed "s|^|$root/njvm-cc-libc/|")
        WNJR_CACHE=0 "$cc" -DGC_TEST -D_REENTRANT --import-memory --shared-memory \
            -o "$work/$name.mp" "$src" "$here/../pthread/wasi_threads_stubs.c" $libc_srcs \
            >"$work/$name.compile" 2>&1
    else
        WNJR_CACHE=0 "$cc" -DGC_TEST -o "$work/$name.mp" "$src" >"$work/$name.compile" 2>&1
    fi
    if [ "$?" -ne 0 ]; then
        echo "[FAIL] $name: compile"
        head -5 "$work/$name.compile"
        fail=$((fail + 1))
        continue
    fi
    echo main >"$work/$name.calls"
    "$runner" run "$work/$name.mp" --batch "$work/$name.calls" >"$work/$name.out" 2>"$work/$name.err"
    rc=$?
    if [ "$rc" -eq 0 ] && [ "$(tail -1 "$work/$name.out")" = "main -> 0" ]; then
        echo "[pass] $name"
        pass=$((pass + 1))
    else
        echo "[FAIL] $name: exit $rc"
        head -10 "$work/$name.out"
        head -5 "$work/$name.err"
        fail=$((fail + 1))
    fi
done


echo "gc: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
