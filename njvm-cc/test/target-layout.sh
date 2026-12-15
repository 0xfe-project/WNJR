#!/bin/bash
# Target data model parameterization tests: ILP32 (--target=wasm) vs
# LP64 (--target=njvm, --target=native, linux-x86_64, linux-arm64, darwin-arm64, ios-arm64).
set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cc="$root/njvm-cc/wcc"
runner="$root/target/debug/njvm-cli"
work=${TMPDIR:-/tmp}/njvm-cc-target-layout
rm -rf "$work"
mkdir -p "$work" || exit 1

make -C "$root/njvm-cc" wcc >/dev/null || { echo "FAIL: cannot build wcc"; exit 1; }

pass=0
fail=0
ok()  { echo "[PASS] $1"; pass=$((pass + 1)); }
bad() { echo "[FAIL] $1"; fail=$((fail + 1)); }

cat > "$work/layout.c" <<'EOF'
#include <stddef.h>

struct S1 { char a; long b; char c; };
struct S2 { char a; void *p; int x; };
struct S3 { char a; long long b; char c; };
struct S4 { char a; long double ld; };
struct S5 { int tag; struct S2 inner; char tail; };
union U1 { char c; long l; void *p; };
struct __attribute__((packed)) P1 { char a; void *p; long l; };

_Static_assert(sizeof(char) == 1 && _Alignof(char) == 1, "char");
_Static_assert(sizeof(short) == 2 && _Alignof(short) == 2, "short");
_Static_assert(sizeof(int) == 4 && _Alignof(int) == 4, "int");
_Static_assert(sizeof(long long) == 8 && _Alignof(long long) == 8, "long long");
_Static_assert(sizeof(float) == 4 && _Alignof(float) == 4, "float");
_Static_assert(sizeof(double) == 8 && _Alignof(double) == 8, "double");

#if defined(EXPECT_ILP32)
#ifndef __ILP32__
#error "__ILP32__ must be defined"
#endif
#if defined(_LP64) || defined(__LP64__)
#error "_LP64 / __LP64__ must not be defined on ILP32"
#endif
#if !defined(__wasm__) || !defined(__wasm32__) || !defined(__wasi__) || !defined(__wasip1__)
#error "wasm/wasi platform macros missing"
#endif
#if HAVE_MMAP != 0
#error "HAVE_MMAP must be 0 on wasm"
#endif
#if defined(__linux__) || defined(__x86_64__) || defined(__aarch64__) || defined(__APPLE__)
#error "native platform macros must not be defined on wasm"
#endif

_Static_assert(__SIZEOF_POINTER__ == 4, "__SIZEOF_POINTER__");
_Static_assert(__SIZEOF_LONG__ == 4, "__SIZEOF_LONG__");
_Static_assert(__SIZEOF_SIZE_T__ == 4, "__SIZEOF_SIZE_T__");
_Static_assert(__SIZEOF_PTRDIFF_T__ == 4, "__SIZEOF_PTRDIFF_T__");
_Static_assert(__SIZEOF_LONG_DOUBLE__ == 8, "__SIZEOF_LONG_DOUBLE__");
_Static_assert(__LONG_MAX__ == 2147483647L, "__LONG_MAX__");

_Static_assert(sizeof(void *) == 4 && _Alignof(void *) == 4, "void *");
_Static_assert(sizeof(int *) == 4 && _Alignof(int *) == 4, "int *");
_Static_assert(sizeof(void (*)(void)) == 4 && _Alignof(void (*)(void)) == 4, "fnptr");
_Static_assert(sizeof(long) == 4 && _Alignof(long) == 4, "long");
_Static_assert(sizeof(unsigned long) == 4 && _Alignof(unsigned long) == 4, "ulong");
_Static_assert(sizeof(size_t) == 4 && _Alignof(size_t) == 4, "size_t");
_Static_assert(sizeof(ptrdiff_t) == 4 && _Alignof(ptrdiff_t) == 4, "ptrdiff_t");
_Static_assert(sizeof(long double) == 8 && _Alignof(long double) == 8, "long double");

_Static_assert(offsetof(struct S1, b) == 4 && offsetof(struct S1, c) == 8, "S1 offsets");
_Static_assert(sizeof(struct S1) == 12 && _Alignof(struct S1) == 4, "S1 size/align");
_Static_assert(offsetof(struct S2, p) == 4 && offsetof(struct S2, x) == 8, "S2 offsets");
_Static_assert(sizeof(struct S2) == 12 && _Alignof(struct S2) == 4, "S2 size/align");
_Static_assert(offsetof(struct S3, b) == 8 && offsetof(struct S3, c) == 16, "S3 offsets");
_Static_assert(sizeof(struct S3) == 24 && _Alignof(struct S3) == 8, "S3 size/align");
_Static_assert(offsetof(struct S4, ld) == 8 && sizeof(struct S4) == 16 && _Alignof(struct S4) == 8, "S4");
_Static_assert(offsetof(struct S5, inner) == 4 && offsetof(struct S5, tail) == 16, "S5 offsets");
_Static_assert(sizeof(struct S5) == 20 && _Alignof(struct S5) == 4, "S5 size/align");
_Static_assert(sizeof(union U1) == 4 && _Alignof(union U1) == 4, "U1");
_Static_assert(offsetof(struct P1, p) == 1 && offsetof(struct P1, l) == 5 && sizeof(struct P1) == 9, "P1");

#elif defined(EXPECT_LP64)
#if !defined(_LP64) || !defined(__LP64__)
#error "_LP64 / __LP64__ must be defined on LP64"
#endif
#if defined(__ILP32__)
#error "__ILP32__ must not be defined on LP64"
#endif
#if defined(__wasm__) || defined(__wasm32__) || defined(__wasi__)
#error "wasm/wasi macros must not be defined on LP64 native"
#endif

_Static_assert(__SIZEOF_POINTER__ == 8, "__SIZEOF_POINTER__");
_Static_assert(__SIZEOF_LONG__ == 8, "__SIZEOF_LONG__");
_Static_assert(__SIZEOF_SIZE_T__ == 8, "__SIZEOF_SIZE_T__");
_Static_assert(__SIZEOF_PTRDIFF_T__ == 8, "__SIZEOF_PTRDIFF_T__");
_Static_assert(__LONG_MAX__ == 9223372036854775807L, "__LONG_MAX__");

_Static_assert(sizeof(void *) == 8 && _Alignof(void *) == 8, "void *");
_Static_assert(sizeof(int *) == 8 && _Alignof(int *) == 8, "int *");
_Static_assert(sizeof(void (*)(void)) == 8 && _Alignof(void (*)(void)) == 8, "fnptr");
_Static_assert(sizeof(long) == 8 && _Alignof(long) == 8, "long");
_Static_assert(sizeof(unsigned long) == 8 && _Alignof(unsigned long) == 8, "ulong");
_Static_assert(sizeof(size_t) == 8 && _Alignof(size_t) == 8, "size_t");
_Static_assert(sizeof(ptrdiff_t) == 8 && _Alignof(ptrdiff_t) == 8, "ptrdiff_t");

_Static_assert(offsetof(struct S1, b) == 8 && offsetof(struct S1, c) == 16, "S1 offsets");
_Static_assert(sizeof(struct S1) == 24 && _Alignof(struct S1) == 8, "S1 size/align");
_Static_assert(offsetof(struct S2, p) == 8 && offsetof(struct S2, x) == 16, "S2 offsets");
_Static_assert(sizeof(struct S2) == 24 && _Alignof(struct S2) == 8, "S2 size/align");
_Static_assert(offsetof(struct S3, b) == 8 && offsetof(struct S3, c) == 16, "S3 offsets");
_Static_assert(sizeof(struct S3) == 24 && _Alignof(struct S3) == 8, "S3 size/align");
_Static_assert(offsetof(struct S5, inner) == 8 && offsetof(struct S5, tail) == 32, "S5 offsets");
_Static_assert(sizeof(struct S5) == 40 && _Alignof(struct S5) == 8, "S5 size/align");
_Static_assert(sizeof(union U1) == 8 && _Alignof(union U1) == 8, "U1");
_Static_assert(offsetof(struct P1, p) == 1 && offsetof(struct P1, l) == 9 && sizeof(struct P1) == 17, "P1");

#if defined(EXPECT_LDOUBLE_16)
_Static_assert(__SIZEOF_LONG_DOUBLE__ == 16, "__SIZEOF_LONG_DOUBLE__ 16");
_Static_assert(sizeof(long double) == 16 && _Alignof(long double) == 16, "ldouble 16");
_Static_assert(offsetof(struct S4, ld) == 16 && sizeof(struct S4) == 32 && _Alignof(struct S4) == 16, "S4 16");
#elif defined(EXPECT_LDOUBLE_8)
_Static_assert(__SIZEOF_LONG_DOUBLE__ == 8, "__SIZEOF_LONG_DOUBLE__ 8");
_Static_assert(sizeof(long double) == 8 && _Alignof(long double) == 8, "ldouble 8");
_Static_assert(offsetof(struct S4, ld) == 8 && sizeof(struct S4) == 16 && _Alignof(struct S4) == 8, "S4 8");
#endif

#if defined(EXPECT_LINUX_X86_64)
#if !defined(__x86_64__) || !defined(__linux__) || !defined(__unix__) || !defined(__ELF__)
#error "linux-x86_64 platform macros missing"
#endif
#elif defined(EXPECT_LINUX_ARM64)
#if !defined(__aarch64__) || !defined(__linux__) || !defined(__unix__) || !defined(__ELF__)
#error "linux-arm64 platform macros missing"
#endif
#elif defined(EXPECT_DARWIN_ARM64)
#if !defined(__aarch64__) || !defined(__arm64__) || !defined(__APPLE__) || !defined(__MACH__)
#error "darwin-arm64 platform macros missing"
#endif
#if TARGET_OS_OSX != 1 || TARGET_OS_IPHONE != 0
#error "darwin-arm64 TARGET_OS macros wrong"
#endif
#elif defined(EXPECT_IOS_ARM64)
#if !defined(__aarch64__) || !defined(__arm64__) || !defined(__APPLE__) || !defined(__MACH__)
#error "ios-arm64 platform macros missing"
#endif
#if TARGET_OS_OSX != 0 || TARGET_OS_IPHONE != 1
#error "ios-arm64 TARGET_OS macros wrong"
#endif
#endif
#endif

int check_runtime(void) {
  int fails = 0;
#ifdef EXPECT_ILP32
  if (sizeof(void *) != 4) fails += 1;
  if (sizeof(long) != 4) fails += 2;
  if (sizeof(long long) != 8) fails += 4;
  if (sizeof(struct S1) != 12) fails += 8;
  if (offsetof(struct S1, b) != 4) fails += 16;
  if (offsetof(struct S2, p) != 4) fails += 32;
  if (sizeof(struct S2) != 12) fails += 64;
  if (sizeof(struct S5) != 20) fails += 128;
#endif
  return fails;
}
EOF

run_static() {
  local label="$1"; shift
  if "$cc" --dump-ast "$@" "$work/layout.c" > /dev/null 2>"$work/err.log"; then
    ok "$label"
  else
    bad "$label"
    head -5 "$work/err.log" | sed 's/^/  /'
  fi
}

run_static "default target (ILP32)" -DEXPECT_ILP32
run_static "--target=wasm (ILP32)" --target=wasm -DEXPECT_ILP32
run_static "--target wasm (space form, ILP32)" --target wasm -DEXPECT_ILP32
run_static "--target=wasm32 (ILP32)" --target=wasm32 -DEXPECT_ILP32
run_static "--target=wasm32-wasi (ILP32)" --target=wasm32-wasi -DEXPECT_ILP32

run_static "--target=njvm (LP64)" --target=njvm -DEXPECT_LP64
run_static "--target=native (LP64)" --target=native -DEXPECT_LP64
run_static "--target=linux-x86_64 (LP64)" --target=linux-x86_64 -DEXPECT_LP64 -DEXPECT_LDOUBLE_16 -DEXPECT_LINUX_X86_64
run_static "--target=linux-arm64 (LP64)" --target=linux-arm64 -DEXPECT_LP64 -DEXPECT_LDOUBLE_16 -DEXPECT_LINUX_ARM64
run_static "--target=darwin-arm64 (LP64)" --target=darwin-arm64 -DEXPECT_LP64 -DEXPECT_LDOUBLE_8 -DEXPECT_DARWIN_ARM64
run_static "--target=ios-arm64 (LP64)" --target=ios-arm64 -DEXPECT_LP64 -DEXPECT_LDOUBLE_8 -DEXPECT_IOS_ARM64

cat > "$work/prefix.c" <<'EOF'
#define S2(x) #x
#define S(x) S2(x)
const char *p = S(__USER_LABEL_PREFIX__);
EOF
if "$cc" -E --target=linux-x86_64 "$work/prefix.c" | grep -q '""'; then
  ok "linux-x86_64 __USER_LABEL_PREFIX__ is empty"
else
  bad "linux-x86_64 __USER_LABEL_PREFIX__"
fi
if "$cc" -E --target=darwin-arm64 "$work/prefix.c" | grep -q '"_"'; then
  ok "darwin-arm64 __USER_LABEL_PREFIX__ is _"
else
  bad "darwin-arm64 __USER_LABEL_PREFIX__"
fi

if "$cc" --target=bogus -E "$work/prefix.c" >/dev/null 2>&1; then
  bad "--target=bogus should fail"
else
  ok "--target=bogus rejected"
fi

if [ -x "$runner" ]; then
  if "$cc" --target=wasm -DEXPECT_ILP32 -o "$work/layout.mp" "$work/layout.c" 2>"$work/err.log"; then
    echo "check_runtime" > "$work/layout.calls"
    out=$("$runner" run "$work/layout.mp" --batch "$work/layout.calls" 2>"$work/err.log")
    if [ "$out" = "check_runtime -> 0" ]; then
      ok "--target=wasm runtime execution via njvm-cli"
    else
      bad "--target=wasm runtime execution: got '$out'"
    fi
  else
    bad "--target=wasm compile failed"
    head -5 "$work/err.log" | sed 's/^/  /'
  fi
fi

echo ""
echo "target-layout: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
