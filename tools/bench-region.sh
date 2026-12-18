#!/usr/bin/env bash
# Region prototype benchmark runner (Linux/WSL host): compiles
# tests/e2e/regionbench.aegis, runs the plain and region modes, and prints
# peak RSS for each. Region memory should stay flat while plain grows.
#
# Usage: bash tools/bench-region.sh [compiler-path]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
compiler="${1:-}"
if [ -z "$compiler" ]; then
    for cand in "$root/compiler/target/release/aegis" "$root/compiler/target/debug/aegis"; do
        [ -x "$cand" ] && compiler="$cand" && break
    done
fi
[ -n "$compiler" ] || { echo "no aegis binary found; build with cargo build (from compiler/)" >&2; exit 1; }

tmp="$(mktemp -d "${TMPDIR:-/tmp}/aegis-regionbench.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
exe="$tmp/regionbench"

"$compiler" "$root/tests/e2e/regionbench.aegis" --main Bench::run --emit-exe "$exe" >/dev/null

for mode in plain region; do
    if command -v /usr/bin/time >/dev/null 2>&1; then
        /usr/bin/time -v "$exe" "$mode" >"$tmp/out.txt" 2>"$tmp/time.txt" || { cat "$tmp/out.txt"; cat "$tmp/time.txt"; exit 1; }
        rss="$(grep -E 'Maximum resident set size' "$tmp/time.txt" | grep -oE '[0-9]+' || true)"
        line="$(grep -E 'regionbench mode=' "$tmp/out.txt" | head -1)"
        echo "$(printf '%-6s' "$mode") : peak_rss_kb=${rss:-?} $line"
    else
        "$exe" "$mode" >"$tmp/out.txt"
        cat "$tmp/out.txt"
        echo "(install GNU time for peak RSS)" >&2
    fi
    grep -q "regionbench OK" "$tmp/out.txt" || { echo "regionbench $mode did not report OK" >&2; exit 1; }
done
echo "region bench done"
