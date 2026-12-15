#!/bin/bash
# NJVM v2 codegen & host libc decoupling tests for wcc.
set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cc="$root/njvm-cc/wcc"
dump="$root/target/debug/njvm-dump"
cli="$root/target/debug/njvm-cli"
work=${TMPDIR:-/tmp}/njvm-cc-v2-codegen
rm -rf "$work"
mkdir -p "$work" || exit 1

make -C "$root/njvm-cc" wcc >/dev/null || { echo "FAIL: cannot build wcc"; exit 1; }
if [ ! -x "$dump" ]; then
  cargo build --offline --manifest-path "$root/Cargo.toml" -p njvm-io --bin njvm-dump >/dev/null || { echo "FAIL: cannot build njvm-dump"; exit 1; }
fi

pass=0
fail=0
ok()  { echo "[PASS] $1"; pass=$((pass + 1)); }
bad() { echo "[FAIL] $1"; fail=$((fail + 1)); }

# 1. Native Linux hello.c (using minimal Linux headers): no musl bodies, NJVM v2 TargetLayout, CallC + ExternGlobal pass verifier.
cat > "$work/hello.c" <<'EOF'
#include <stdio.h>
#include <errno.h>

int main(void) {
  printf("hello world\n");
  fprintf(stdout, "n=%d f=%f err=%d\n", 42, 1.5f, errno);
  return 0;
}
EOF

for tgt in njvm native linux-x86_64 linux-arm64; do
  mp="$work/hello_$tgt.mp"
  txt="$work/hello_$tgt.txt"
  if ! "$cc" --target="$tgt" "$work/hello.c" -o "$mp" 2>"$work/err.log"; then
    bad "hello.c compile --target=$tgt"
    head -5 "$work/err.log" | sed 's/^/  /'
    continue
  fi
  if ! "$dump" "$mp" > "$txt" 2>"$work/ver.log"; then
    bad "hello.c verify --target=$tgt"
    cat "$work/ver.log" | sed 's/^/  /'
    continue
  fi
  if ! grep -q '^njvm-ir version 2$' "$txt"; then
    bad "hello.c version 2 --target=$tgt"
    continue
  fi
  export_count=$(grep -c '^  export ' "$txt")
  if [ "$export_count" -ne 1 ] || ! grep -q 'export "main":' "$txt"; then
    bad "hello.c --target=$tgt expected only export main, got $export_count"
    continue
  fi
  if grep -q '__stdio_exit|__main_void|__wasm_call_ctors|__vfprintf' "$txt"; then
    bad "hello.c --target=$tgt unexpectedly contains embedded musl/wasm symbols"
    continue
  fi
  if ! grep -q 'extern_func .* "printf"' "$txt" || ! grep -q 'extern_func .* "fprintf"' "$txt" || ! grep -q 'extern_global .* "stdout"' "$txt"; then
    bad "hello.c --target=$tgt missing CallC printf/fprintf or ExternGlobal stdout"
    continue
  fi
  ok "hello.c --target=$tgt (v2 verified, only main exported, CallC + ExternGlobal, no musl)"
done

# 2. Cross-target Darwin/iOS native64 (no system headers required): verify TargetLayout, CallC, ExternGlobal.
cat > "$work/hello_apple.c" <<'EOF'
extern int printf(const char *fmt, ...);
extern void *__stdoutp;
int main(void) {
  printf("apple %p\n", __stdoutp);
  return 0;
}
EOF

for tgt in darwin-arm64 ios-arm64; do
  mp="$work/hello_$tgt.mp"
  txt="$work/hello_$tgt.txt"
  if ! "$cc" --target="$tgt" "$work/hello_apple.c" -o "$mp" 2>"$work/err.log"; then
    bad "hello_apple.c compile --target=$tgt"
    head -5 "$work/err.log" | sed 's/^/  /'
    continue
  fi
  if ! "$dump" "$mp" > "$txt" 2>"$work/ver.log"; then
    bad "hello_apple.c verify --target=$tgt"
    cat "$work/ver.log" | sed 's/^/  /'
    continue
  fi
  func_count=$(grep -c '^func ' "$txt")
  if [ "$func_count" -ne 1 ]; then
    bad "hello_apple.c --target=$tgt expected 1 function, got $func_count"
    continue
  fi
  if ! grep -q 'extern_func .* "printf"' "$txt" || ! grep -q 'extern_global .* "__stdoutp"' "$txt"; then
    bad "hello_apple.c --target=$tgt missing CallC printf or ExternGlobal __stdoutp"
    continue
  fi
  ok "hello_apple.c --target=$tgt (v2 verified, 1 func, CallC + ExternGlobal)"
done

# Verify exact TargetLayout header lines for all cross targets.
grep -q '^target: LinuxX86_64 ptr=8 align=8 long=8 endian=Little$' "$work/hello_linux-x86_64.txt"   && ok "TargetLayout LinuxX86_64" || bad "TargetLayout LinuxX86_64"
grep -q '^target: LinuxArm64 ptr=8 align=8 long=8 endian=Little$' "$work/hello_linux-arm64.txt"   && ok "TargetLayout LinuxArm64" || bad "TargetLayout LinuxArm64"
grep -q '^target: DarwinArm64 ptr=8 align=8 long=8 endian=Little$' "$work/hello_darwin-arm64.txt"   && ok "TargetLayout DarwinArm64" || bad "TargetLayout DarwinArm64"
grep -q '^target: IosArm64 ptr=8 align=8 long=8 endian=Little$' "$work/hello_ios-arm64.txt"   && ok "TargetLayout IosArm64" || bad "TargetLayout IosArm64"

# 3. Comprehensive CallC (struct by-value param/return, nested struct, array field, union, variadic, ExternGlobal r/w, ptr arithmetic, alloca, memcpy/memset).
cat > "$work/callc_abi.c" <<'EOF'
#include <stddef.h>
#include <string.h>
#include <alloca.h>

struct Inner { short a; char b; };
struct Outer { int tag; struct Inner in; double vals[2]; };
union Num { int i; double d; };

extern struct Outer transform_outer(struct Outer o, union Num n, char flag);
extern int var_sink(const char *fmt, ...);
extern int ext_counter;
extern struct Outer ext_global_struct;

static int helper(int *p, long idx) {
  return *(p + idx);
}

int test_all(int x) {
  int arr[4];
  __builtin_memset(arr, 0, sizeof(arr));
  arr[2] = x;
  int v = helper(arr, 2L);

  ext_counter = ext_counter + v;
  struct Outer o = ext_global_struct;
  o.tag = v;
  union Num u;
  u.i = 7;
  struct Outer r = transform_outer(o, u, (char)1);

  var_sink("zero");
  var_sink("two %d %f %p", (short)3, 2.25f, (void *)&r);

  char *buf = alloca(32);
  __builtin_memcpy(buf, &r, sizeof(r) < 32 ? sizeof(r) : 32);
  return r.tag + ext_counter;
}
EOF

if "$cc" --target=linux-x86_64 "$work/callc_abi.c" -o "$work/callc_abi.mp" 2>"$work/err.log"    && "$dump" "$work/callc_abi.mp" > "$work/callc_abi.txt" 2>"$work/ver.log"; then
  if grep -q 'abi_structs:' "$work/callc_abi.txt"      && grep -q 'sig 0: (struct(1), struct(2), i8) -> struct(1)' "$work/callc_abi.txt"      && grep -q 'call_c extern 0' "$work/callc_abi.txt"      && grep -q 'call_c extern 1 sig=2' "$work/callc_abi.txt"      && grep -q 'fixed=1' "$work/callc_abi.txt"      && grep -q 'extern_global .* "ext_counter"' "$work/callc_abi.txt"      && grep -q 'extern_global .* "ext_global_struct"' "$work/callc_abi.txt"; then
    ok "callc_abi.c (struct sret/param, nested/array/union, variadic sig_override, ExternGlobal, alloca/memcpy)"
  else
    bad "callc_abi.c missing expected NJVM v2 IR constructs"
    cat "$work/callc_abi.txt" | head -40 | sed 's/^/  /'
  fi
else
  bad "callc_abi.c compile or verify failed"
  cat "$work/err.log" "$work/ver.log" | sed 's/^/  /'
fi

# 4. --target=wasm preserves embedded musl linking, Wasm32 TargetLayout, and runtime execution.
cat > "$work/wasm_hello.c" <<'EOF'
#include <stdio.h>
int main(void) {
  printf("wasm-v2-ok\n");
  return 0;
}
EOF

if "$cc" --target=wasm "$work/wasm_hello.c" -o "$work/wasm_hello.mp" 2>"$work/err.log"    && "$dump" "$work/wasm_hello.mp" > "$work/wasm_hello.txt" 2>"$work/ver.log"; then
  if grep -q '^njvm-ir version 2$' "$work/wasm_hello.txt"      && grep -q '^target: Wasm32 ptr=4 align=4 long=4 endian=Little$' "$work/wasm_hello.txt"      && grep -q 'export "__stdio_exit"' "$work/wasm_hello.txt"; then
    ok "--target=wasm emits v2 Wasm32 with embedded musl"
  else
    bad "--target=wasm missing Wasm32 header or embedded musl"
  fi
else
  bad "--target=wasm compile or verify failed"
  cat "$work/err.log" "$work/ver.log" | sed 's/^/  /'
fi

if [ -x "$cli" ]; then
  out=$("$cli" run "$work/wasm_hello.mp" 2>"$work/err.log")
  if echo "$out" | grep -q 'wasm-v2-ok'; then
    ok "--target=wasm hello.c runs via njvm-cli"
  else
    bad "--target=wasm hello.c njvm-cli output mismatch: $out"
  fi
fi

echo ""
echo "njvm-v2-codegen: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
