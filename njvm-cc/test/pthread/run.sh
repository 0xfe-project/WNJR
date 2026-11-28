#!/bin/sh
# pthread / wasi-threads end-to-end test.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
libc=$root/njvm-cc-libc
wcc=$root/njvm-cc/wcc
cli=$root/target/debug/njvm-cli
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
srcs=$(cd "$libc" && find . -name '*.c' | LC_ALL=C sort | sed 's|^\./||' \
  | grep -v 'libc-top-half/musl/src/env/__init_tls.c' \
  | grep -v 'dlmalloc/src/malloc.c' \
  | grep -v 'libc-bottom-half/crt/crt1-command.c' \
  | grep -v 'libc-bottom-half/sources/__main_void.c' \
  | sed "s|^|$libc/|")
fail=0
for tfile in simple_thread multi_thread pthread_tests; do
  "$wcc" -D_REENTRANT -I"$libc/libc-top-half/musl/src/thread" --import-memory --shared-memory \
    -o "$tmp/$tfile.msgpack" "$here/wasi_threads_stubs.c" $srcs "$here/$tfile.c" \
    2>"$tmp/$tfile.err" || { echo "[FAIL] $tfile: compile"; cat "$tmp/$tfile.err"; fail=1; continue; }
  while read -r name want; do
    grep -qw "$name" "$here/$tfile.c" || continue
    printf '%s\n' "$name" > "$tmp/calls.txt"
    got=$(timeout 30 "$cli" run "$tmp/$tfile.msgpack" --batch "$tmp/calls.txt" 2>/dev/null \
          | sed -n "s/^$name -> //p")
    if [ "$got" = "$want" ]; then
      printf '[PASS] %-30s = %s\n' "$name" "$got"
    else
      printf '[FAIL] %-30s want=%s got=%s\n' "$name" "$want" "$got"
      fail=1
    fi
  done < "$here/expect.txt"
done
exit $fail
