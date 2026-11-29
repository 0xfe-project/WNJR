#!/bin/bash
# The cache hands back what preprocessing would have produced.
#
# A hit is only useful if the module built from it is the module a cold run
# builds. Three things have to hold, and each has failed at least once:
#
#   1. the entry says what the unit becomes, not a lossy rendering of it --
#      adjacent string literals were written out joined, which spelled only the
#      first of them and silently dropped the rest;
#   2. the key notices a -D that changes what the unit becomes;
#   3. the key notices a header whose content changed, not only its date.
#
#   test/cache.sh

set -u

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cc="$root/njvm-cc/wcc"
work=${TMPDIR:-/tmp}/njvm-cc-cache-test
cache=${XDG_CACHE_HOME:-$HOME/.cache}/wcc

make -C "$root/njvm-cc" >/dev/null || { echo "FAIL: cannot build njvm-cc"; exit 1; }

pass=0; fail=0
ok()   { pass=$((pass+1)); echo "[pass] $1"; }
bad()  { fail=$((fail+1)); echo "[FAIL] $1"; }

# Each case runs in its own directory with the cache emptied, so the "cold" build
# is really cold and the "warm" one really hits.
run_case() {
  name=$1; src=$2; shift 2
  dir="$work/$name"
  mkdir -p "$dir" && rm -rf "$cache"
  ( cd "$dir" && cp "$src" main.c && "$cc" "$@" -o cold.mp main.c ) > "$dir/cold.log" 2>&1     || { bad "$name: the cold build failed"; sed 's/^/        /' "$dir/cold.log" | head -3; return; }
  ( cd "$dir" && "$cc" "$@" -o warm.mp main.c ) > "$dir/warm.log" 2>&1     || { bad "$name: the warm build failed"; sed 's/^/        /' "$dir/warm.log" | head -3; return; }
  if cmp -s "$dir/cold.mp" "$dir/warm.mp"; then
    ok "$name: a hit builds the same module a cold run does"
  else
    bad "$name: a hit built a different module ($(stat -c%s "$dir/cold.mp") vs $(stat -c%s "$dir/warm.mp") bytes)"
  fi
}

rm -rf "$work"; mkdir -p "$work" || exit 1

# 1. Adjacent string literals. Preprocessing merges them into one token whose
#    text is only the first literal, so an entry written from the merged token
#    loses the rest -- and the loss is invisible to a comparison of spelling.
mkdir -p "$work/src"
cat > "$work/src/literals.c" <<'EOF'
#include <stdio.h>
#include <string.h>
static const char names[] = "alnum\0" "alpha\0" "blank\0" "xdigit";
int main(void) {
  int n = 0;
  for (const char *p = names; *p; p += strlen(p) + 1)
    n++;
  printf("%zu %d %s\n", sizeof(names), n, names + 20);
  return 0;
}
EOF
run_case literals "$work/src/literals.c"

# 2. A -D that changes what the unit becomes. The two builds must not share an
#    entry: the cache is blind to the macro if the key forgets the command line.
cat > "$work/src/define.c" <<'EOF'
#include <stdio.h>
#ifndef SCALE
#error "SCALE must be defined"
#endif
int main(void) { printf("%d\n", SCALE * 3); return 0; }
EOF
dir="$work/define"
mkdir -p "$dir" && rm -rf "$cache"
( cd "$dir" && cp "$work/src/define.c" main.c   && "$cc" -DSCALE=2 -o a.mp main.c && "$cc" -DSCALE=7 -o b.mp main.c ) > "$dir/log" 2>&1   || { bad "define: the build failed"; sed 's/^/        /' "$dir/log" | head -3; }
if [ -s "$dir/a.mp" ] && [ -s "$dir/b.mp" ]; then
  if cmp -s "$dir/a.mp" "$dir/b.mp"; then
    bad "define: -DSCALE=2 and -DSCALE=7 shared one cache entry"
  else
    ok "define: a different -D takes a different entry"
  fi
fi

# 3. A header whose content changed. The date alone cannot be trusted: two edits
#    in the same second are the ordinary case while a test suite runs, so the
#    entry carries the header's content hash as well.
dir="$work/header"
mkdir -p "$dir" && rm -rf "$cache"
cat > "$dir/config.h" <<'EOF'
#define GREETING "first"
EOF
cat > "$dir/main.c" <<'EOF'
#include <stdio.h>
#include "config.h"
int main(void) { printf("%s\\n", GREETING); return 0; }
EOF
( cd "$dir" && "$cc" -o before.mp main.c ) > "$dir/log" 2>&1   || { bad "header: the first build failed"; sed 's/^/        /' "$dir/log" | head -3; }
printf '#define GREETING "second"
' > "$dir/config.h"
( cd "$dir" && "$cc" -o after.mp main.c ) > "$dir/log2" 2>&1   || { bad "header: the second build failed"; sed 's/^/        /' "$dir/log2" | head -3; }
if [ -s "$dir/before.mp" ] && [ -s "$dir/after.mp" ]; then
  if cmp -s "$dir/before.mp" "$dir/after.mp"; then
    bad "header: an edited header did not invalidate the entry"
  else
    ok "header: an edited header takes a new entry"
  fi
fi

rm -rf "$cache"
echo "cache: $pass passed, $fail failed"
[ "$fail" -eq 0 ]
