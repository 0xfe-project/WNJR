#!/bin/bash
# Minimal Linux libc header suite tests (linux-x86_64 / linux-arm64 / njvm / native).
set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cc="$root/njvm-cc/wcc"
work=${TMPDIR:-/tmp}/njvm-cc-linux-headers
rm -rf "$work"
mkdir -p "$work" || exit 1

make -C "$root/njvm-cc" wcc >/dev/null || { echo "FAIL: cannot build wcc"; exit 1; }

pass=0
fail=0
ok()  { echo "[PASS] $1"; pass=$((pass + 1)); }
bad() { echo "[FAIL] $1"; fail=$((fail + 1)); }

cat > "$work/abi_all.c" <<'EOF'
#include <assert.h>
#include <ctype.h>
#include <errno.h>
#include <fenv.h>
#include <float.h>
#include <inttypes.h>
#include <iso646.h>
#include <limits.h>
#include <locale.h>
#include <math.h>
#include <setjmp.h>
#include <signal.h>
#include <stdalign.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdnoreturn.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <wchar.h>
#include <wctype.h>
#include <alloca.h>
#include <dirent.h>
#include <dlfcn.h>
#include <endian.h>
#include <fcntl.h>
#include <libgen.h>
#include <memory.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <unistd.h>
#include <sys/types.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <sys/uio.h>
#include <sys/select.h>
#include <sys/ioctl.h>
#include <sys/resource.h>
#include <sys/errno.h>
#include <sys/fcntl.h>
#include <sys/signal.h>
#include <sys/param.h>

#if !defined(stdin) || !defined(stdout) || !defined(stderr)
#error "stdin/stdout/stderr must be defined as macros"
#endif
#ifndef errno
#error "errno must be defined as a macro"
#endif

_Static_assert(sizeof(void *) == 8, "ptr");
_Static_assert(sizeof(size_t) == 8 && sizeof(ssize_t) == 8, "size_t/ssize_t");
_Static_assert(sizeof(ptrdiff_t) == 8 && sizeof(off_t) == 8, "ptrdiff_t/off_t");
_Static_assert(sizeof(time_t) == 8 && sizeof(clock_t) == 8, "time_t/clock_t");
_Static_assert(sizeof(pid_t) == 4 && sizeof(uid_t) == 4 && sizeof(gid_t) == 4, "ids");
_Static_assert(sizeof(dev_t) == 8 && sizeof(ino_t) == 8 && sizeof(mode_t) == 4, "dev/ino/mode");
_Static_assert(sizeof(blkcnt_t) == 8, "blkcnt_t");
_Static_assert(sizeof(struct timespec) == 16 && sizeof(struct timeval) == 16, "timespec/timeval");
_Static_assert(sizeof(struct tm) == 56, "struct tm");
_Static_assert(sizeof(struct dirent) == 280, "struct dirent");
_Static_assert(sizeof(sigset_t) == 128, "sigset_t");
_Static_assert(sizeof(fpos_t) == 16 && sizeof(mbstate_t) == 8, "fpos/mbstate");
_Static_assert(sizeof(wchar_t) == 4 && sizeof(wint_t) == 4, "wchar/wint");
_Static_assert(sizeof(pthread_t) == 8 && sizeof(pthread_cond_t) == 48, "pthread_t/cond");

#if defined(__x86_64__)
_Static_assert(sizeof(nlink_t) == 8 && sizeof(blksize_t) == 8, "x64 nlink/blksize");
_Static_assert(sizeof(struct stat) == 144 && _Alignof(struct stat) == 8, "x64 stat size");
_Static_assert(offsetof(struct stat, st_dev) == 0, "x64 st_dev");
_Static_assert(offsetof(struct stat, st_ino) == 8, "x64 st_ino");
_Static_assert(offsetof(struct stat, st_nlink) == 16, "x64 st_nlink");
_Static_assert(offsetof(struct stat, st_mode) == 24, "x64 st_mode");
_Static_assert(offsetof(struct stat, st_uid) == 28, "x64 st_uid");
_Static_assert(offsetof(struct stat, st_gid) == 32, "x64 st_gid");
_Static_assert(offsetof(struct stat, st_rdev) == 40, "x64 st_rdev");
_Static_assert(offsetof(struct stat, st_size) == 48, "x64 st_size");
_Static_assert(offsetof(struct stat, st_blksize) == 56, "x64 st_blksize");
_Static_assert(offsetof(struct stat, st_blocks) == 64, "x64 st_blocks");
_Static_assert(offsetof(struct stat, st_atim) == 72, "x64 st_atim");
_Static_assert(offsetof(struct stat, st_mtim) == 88, "x64 st_mtim");
_Static_assert(offsetof(struct stat, st_ctim) == 104, "x64 st_ctim");
_Static_assert(sizeof(va_list) == 24 && _Alignof(va_list) == 8, "x64 va_list");
_Static_assert(sizeof(jmp_buf) == 200 && _Alignof(jmp_buf) == 8, "x64 jmp_buf");
_Static_assert(sizeof(pthread_mutex_t) == 40 && sizeof(pthread_attr_t) == 56, "x64 pthread");
_Static_assert(O_DIRECTORY == 0200000 && O_NOFOLLOW == 0400000 && O_DIRECT == 040000, "x64 O_*");
#elif defined(__aarch64__)
_Static_assert(sizeof(nlink_t) == 4 && sizeof(blksize_t) == 4, "arm64 nlink/blksize");
_Static_assert(sizeof(struct stat) == 128 && _Alignof(struct stat) == 8, "arm64 stat size");
_Static_assert(offsetof(struct stat, st_dev) == 0, "arm64 st_dev");
_Static_assert(offsetof(struct stat, st_ino) == 8, "arm64 st_ino");
_Static_assert(offsetof(struct stat, st_mode) == 16, "arm64 st_mode");
_Static_assert(offsetof(struct stat, st_nlink) == 20, "arm64 st_nlink");
_Static_assert(offsetof(struct stat, st_uid) == 24, "arm64 st_uid");
_Static_assert(offsetof(struct stat, st_gid) == 28, "arm64 st_gid");
_Static_assert(offsetof(struct stat, st_rdev) == 32, "arm64 st_rdev");
_Static_assert(offsetof(struct stat, st_size) == 48, "arm64 st_size");
_Static_assert(offsetof(struct stat, st_blksize) == 56, "arm64 st_blksize");
_Static_assert(offsetof(struct stat, st_blocks) == 64, "arm64 st_blocks");
_Static_assert(offsetof(struct stat, st_atim) == 72, "arm64 st_atim");
_Static_assert(offsetof(struct stat, st_mtim) == 88, "arm64 st_mtim");
_Static_assert(offsetof(struct stat, st_ctim) == 104, "arm64 st_ctim");
_Static_assert(sizeof(va_list) == 32 && _Alignof(va_list) == 8, "arm64 va_list");
_Static_assert(sizeof(jmp_buf) == 312 && _Alignof(jmp_buf) == 8, "arm64 jmp_buf");
_Static_assert(sizeof(pthread_mutex_t) == 48 && sizeof(pthread_attr_t) == 64, "arm64 pthread");
_Static_assert(O_DIRECTORY == 040000 && O_NOFOLLOW == 0100000 && O_DIRECT == 0200000, "arm64 O_*");
#else
#error "unexpected architecture"
#endif

int use_all(int n, ...) {
  va_list ap, cp;
  va_start(ap, n);
  va_copy(cp, ap);
  int v = va_arg(ap, int);
  va_end(ap);
  va_end(cp);
  errno = ENOENT;
  struct stat st;
  if (stat("/tmp", &st) == 0 && S_ISDIR(st.st_mode)) {
    fprintf(stdout, "size=%ld err=%d v=%d\n", (long)st.st_size, errno, v);
  }
  double d = sin(M_PI / 2.0) + sqrt(4.0);
  if (isnan(d) || isinf(d)) return -1;
  return (int)d + (stdin != NULL) + (stderr != NULL);
}
EOF

for tgt in njvm native linux-x86_64 linux-arm64; do
  if "$cc" --target="$tgt" --dump-ast "$work/abi_all.c" >/dev/null 2>"$work/err.log"; then
    ok "ABI & full header parse (--target=$tgt)"
  else
    bad "ABI & full header parse (--target=$tgt)"
    head -5 "$work/err.log" | sed 's/^/  /'
  fi

  if "$cc" --target="$tgt" --deps "$work/abi_all.c" >"$work/deps_$tgt.txt" 2>"$work/err.log" && ! grep -q '^/usr/' "$work/deps_$tgt.txt"; then
    ok "zero /usr/include leakage (--target=$tgt)"
  else
    bad "/usr/include leakage (--target=$tgt)"
    grep '^/usr/' "$work/deps_$tgt.txt" | head -5 | sed 's/^/  /'
  fi
done

# Verify errno expands to (*__errno_location())
cat > "$work/errno_check.c" <<'EOF'
#include <errno.h>
int get_e(void) { return errno; }
EOF
if "$cc" -E --target=njvm "$work/errno_check.c" | grep -q '__errno_location'; then
  ok "errno expands to __errno_location()"
else
  bad "errno expansion"
fi

# Verify standalone embedded headers (binary moved away from source tree)
cp "$cc" "$work/wcc_standalone"
for tgt in njvm linux-arm64; do
  if "$work/wcc_standalone" --target="$tgt" --dump-ast "$work/abi_all.c" >/dev/null 2>"$work/err.log" \
     && "$work/wcc_standalone" --target="$tgt" --deps "$work/abi_all.c" >"$work/sdeps_$tgt.txt" \
     && ! grep -q '^/usr/' "$work/sdeps_$tgt.txt"; then
    ok "standalone embedded headers (--target=$tgt)"
  else
    bad "standalone embedded headers (--target=$tgt)"
    head -5 "$work/err.log" | sed 's/^/  /'
  fi
done

# Parse benchmarks, portable libc-io tests, and wcc's own sources under --target=njvm and --target=linux-arm64
for tgt in njvm linux-arm64; do
  suite_fail=0
  suite_count=0
  for f in "$root"/njvm-cc/bench/*.c "$root"/njvm-cc/test/libc-io/*.c; do
    base=$(basename "$f")
    [ "$base" = "abi.c" ] && continue  # wasm32 ILP32-specific test
    suite_count=$((suite_count + 1))
    if ! "$cc" --target="$tgt" --dump-ast "$f" >/dev/null 2>"$work/err.log" \
       || "$cc" --target="$tgt" --deps "$f" 2>/dev/null | grep -q '^/usr/'; then
      bad "parse $base (--target=$tgt)"
      head -3 "$work/err.log" | sed 's/^/  /'
      suite_fail=$((suite_fail + 1))
    fi
  done
  if [ "$suite_fail" -eq 0 ]; then
    ok "bench/*.c + libc-io/*.c ($suite_count programs, --target=$tgt)"
  fi
done

echo ""
echo "linux-headers: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
