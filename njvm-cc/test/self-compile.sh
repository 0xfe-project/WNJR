#!/bin/bash
# Stage B of the bootstrap: njvm-cc compiles its own translation units.
#
# Two modes, because they answer two different questions.
#
#   test/self-compile.sh <name>   one TU. A front-end question: did the parser
#                                 and the type checker accept this file? A
#                                 symbol left undefined is not this TU's fault —
#                                 it lives in another TU or in the libc — so the
#                                 run is reported as accepted when that is the
#                                 only complaint.
#   test/self-compile.sh          every TU, one line each.
#   test/self-compile.sh --link   every TU plus the whole libc in one module.
#                                 A link question: what is still missing.
#   test/self-compile.sh --run    stage C: build the compiler with itself and
#                                 run it as a program. It gets the same command
#                                 line the host wcc gets, and the two outputs
#                                 must be the same bytes. --run [case...] names
#                                 the inputs; by default every test/e2e case.
#
# The list of undefined symbols the link mode prints is the work left before
# njvm-cc can compile itself.

set -u

mode=tus
run_cases=""
case "${1:-}" in
  --link) mode=link ;;
  --run) mode=run; shift; run_cases="${*:-}" ;;
  -*) echo "usage: self-compile.sh [--link | --run [case...]] [tu...]"; exit 2 ;;
  *) [ $# -gt 0 ] && mode=one ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
libc="$root/njvm-cc-libc"
cc="$root/njvm-cc/wcc"
work=${TMPDIR:-/tmp}/njvm-cc-self
mkdir -p "$work" || exit 1

. "$here/libc-units.sh"
# njvm-cc's own directory: the TUs include "chibicc.h".

make -C "$root/njvm-cc" >/dev/null || { echo "FAIL: cannot build wcc"; exit 1; }

tus=$(echo "$root"/njvm-cc/*.c)

if [ "$mode" = link ]; then
  libc_units "$libc"
  if ./njvm-cc/wcc -o /dev/null $units $tus > "$work/link.log" 2>&1; then
    echo "link: ok"
    exit 0
  fi
  # One line per distinct complaint, with the place that asked for it.
  sed -e "s|$libc/||g" -e "s|$root/||g" "$work/link.log" | sort -u | head -60
  echo
  echo "link: $(sed -e "s|$libc/||g" -e "s|$root/||g" "$work/link.log" | sort -u | wc -l | tr -d ' ') distinct complaints"
  exit 1
fi

if [ "$mode" = run ]; then
  # Stage C: the compiler the compiler built, run as a program.
  #
  # A program is not a set of exports. It reads a command line, so it needs a
  # _start that turns the guest's argv into the argc/argv main receives:
  # crt1-command's _start calls __main_void, which reads the argument array and
  # calls __main_argc_argv. Naming main that way is what wasi-libc expects the
  # compiler to do and what wcc does not do, so -Dmain= does it here.
  cargo build --offline -q --manifest-path "$root/Cargo.toml" -p njvm-cli --bin njvm-cli \
    || { echo "FAIL: cannot build njvm-cli"; exit 1; }
  runner="$root/target/debug/njvm-cli"

  libc_units "$libc"

  # The guest's filesystem is the working directory, and the libc is found
  # relative to argv[0], so the scratch output and the input both have to be
  # named relative to the repository root.
  scratch="$root/njvm-cc/.self-run"
  rm -rf "$scratch"; mkdir -p "$scratch" || exit 1
  trap 'rm -rf "$scratch"' EXIT

  self="$work/wcc-self.mp"
  echo "building the self-compiler (this takes a while)"
  if ! "$cc" -Dmain=__main_argc_argv -o "$self" $units \
        "$libc/src/crt1-command.c" "$libc/src/__main_void.c" "$root"/njvm-cc/*.c; then
    echo "FAIL: the compiler could not build itself"
    exit 1
  fi

  if [ -n "$run_cases" ]; then
    names=""
    for c in $run_cases; do names="$names $(basename "$c" .c)"; done
  else
    names=$(for f in "$root"/njvm-cc/test/e2e/*.c; do basename "$f" .c; done)
  fi

  same=0; differ=0; skipped=0; bad=""
  for name in $names; do
    rel="njvm-cc/test/e2e/$name.c"
    src="$root/$rel"
    if [ ! -f "$src" ]; then
      echo "[FAIL] $name: no such case"; differ=$((differ+1)); bad="$bad $name"; continue
    fi
    # A case the host compiler itself rejects is not a bootstrap question.
    if ! "$cc" -o "$work/host-$name.mp" "$src" > "$work/host-$name.log" 2>&1; then
      skipped=$((skipped+1)); echo "[skip] $name: the host compiler rejects it"; continue
    fi
    if ! ( cd "$root" && "$runner" "$self" _start \
             --guest-arg njvm-cc/wcc \
             --guest-arg -o --guest-arg "njvm-cc/.self-run/$name.mp" \
             --guest-arg "$rel" ) > "$work/self-$name.log" 2>&1; then
      differ=$((differ+1)); bad="$bad $name"
      echo "[FAIL] $name: the self-compiler did not finish a run"
      head -3 "$work/self-$name.log" | sed 's/^/        /'
      continue
    fi
    if cmp -s "$work/host-$name.mp" "$scratch/$name.mp"; then
      same=$((same+1)); echo "[ok]   $name"
    else
      differ=$((differ+1)); bad="$bad $name"
      echo "[FAIL] $name: $(cmp "$work/host-$name.mp" "$scratch/$name.mp" 2>&1 | head -1)"
    fi
  done

  echo
  echo "self-run: $same identical, $differ different, $skipped skipped"
  [ -n "$bad" ] && echo "differ:$bad"
  [ $differ -eq 0 ]
  exit $?
fi

cases=""
if [ "$mode" = one ]; then
  for c in "$@"; do cases="$cases $c"; done
else
  for src in $tus; do cases="$cases $(basename "$src" .c)"; done
fi

ok=0; bad=0; failed=""
for name in $cases; do
  src="$root/njvm-cc/$name.c"
  if [ ! -f "$src" ]; then echo "[FAIL] $name: no such TU"; bad=$((bad+1)); failed="$failed $name"; continue; fi
  if ./njvm-cc/wcc -o /dev/null "$src" > "$work/$name.log" 2>&1; then
    ok=$((ok+1)); echo "[ok]   $name"
  elif ! grep -Ev "^(njvm-cc: undefined: |njvm-cc: [0-9]+ symbol)" "$work/$name.log" | grep -q .; then
    # Only undefined symbols: the front end took the file, the link has not run.
    ok=$((ok+1)); echo "[ok]   $name (front end; undefined left to the link)"
  else
    bad=$((bad+1)); failed="$failed $name"
    if [ "$mode" = one ]; then
      sed -e "s|$libc/||g" -e "s|$root/||g" "$work/$name.log" | head -30 | sed "s/^/       /"
    else
      echo "[fail] $name: $(sed -e "s|$libc/||g" -e "s|$root/||g" -e "s/ *\^ error//" "$work/$name.log" | head -1)"
    fi
  fi
done

echo
echo "self-compile: $ok ok, $bad failed"
[ -n "$failed" ] && echo "failed:$failed"
[ $bad -eq 0 ]
