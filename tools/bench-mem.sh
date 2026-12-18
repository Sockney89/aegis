#!/usr/bin/env bash
# Memory benchmark runner (Linux/WSL host): compiles tests/e2e/membench.aegis,
# runs it, prints peak RSS. Compare before/after reclamation changes.
#
# Usage: bash tools/bench-mem.sh [compiler-path]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
compiler="${1:-}"
if [ -z "$compiler" ]; then
    for cand in "$root/compiler/target/release/aegis" "$root/compiler/target/debug/aegis"; do
        [ -x "$cand" ] && compiler="$cand" && break
    done
fi
[ -n "$compiler" ] || { echo "no aegis binary found; build with cargo build (from compiler/)" >&2; exit 1; }

tmp="$(mktemp -d "${TMPDIR:-/tmp}/aegis-membench.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
exe="$tmp/membench"

"$compiler" "$root/stdlib/json.aegis" "$root/tests/e2e/membench.aegis" --main Bench::run --emit-exe "$exe" >/dev/null
out="$tmp/out.txt"
if command -v /usr/bin/time >/dev/null 2>&1; then
    /usr/bin/time -v "$exe" >"$out" 2>"$tmp/time.txt" || { cat "$out"; cat "$tmp/time.txt"; exit 1; }
    cat "$out"
    grep -E "Maximum resident set size" "$tmp/time.txt" || true
else
    "$exe" >"$out"
    cat "$out"
    echo "(install GNU time for peak RSS)" >&2
fi
grep -q "membench OK" "$out" || { echo "membench did not report OK" >&2; exit 1; }
echo "mem bench done"
