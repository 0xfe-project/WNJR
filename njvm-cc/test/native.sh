#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

check() {
  local name=$1 expected=$2 output=$3 status=0 exe="$work/$1"
  ./wcc --target=native "test/native/$name.c" -o "$exe"
  (cd "$work" && "./$name" hello) >"$work/out" || status=$?
  printf '%s' "$output" >"$work/expected"
  diff -u "$work/expected" "$work/out"
  if ((status != expected)); then echo "$name: exit $status, expected $expected"; exit 1; fi
  nm -aC "$exe" >"$work/nm"
  readelf -Ws -d "$exe" >"$work/elf"
  grep -q ' T aot_main$' "$work/nm"
  grep -q ' T main$' "$work/nm"
  if grep -Ei 'jit|wnjr|njvm|wcc|codegen|aot[_-]core|llvm|cranelift|rustc|rust_begin|wasm|compil(er|e_module)' "$work/nm" "$work/elf"; then
    echo "$name: compiler/JIT symbol or dependency"; exit 1
  fi
  echo "$name: exit $status, stdout and ELF audit passed"
}
check libc 0 $'hello:5:2\n'
check pair 76 ''
check abi 32 $'127.0.0.1\n'
check simd 100 ''
objdump -d "$work/simd" >"$work/disasm"
grep -E 'paddd|add[[:space:]]+v[0-9]+[.]4s' "$work/disasm"
./wcc --target=native --emit-njvm test/native/libc.c -o "$work/ir"
./wcc --target=native test/native/libc.c -o "$work/libc.mp"
cmp "$work/ir" "$work/libc.mp"
