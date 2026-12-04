#!/usr/bin/env bash
# W3 collection benchmark runner (Linux/macOS host). Twin of tools/bench-coll.ps1.
# Usage: bash tools/bench-coll.sh [compiler]
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
compiler="${1:-}"
if [ -z "$compiler" ]; then
    if [ -x "$root/compiler/target/release/aegis" ]; then
        compiler="$root/compiler/target/release/aegis"
    else
        compiler="$root/compiler/target/debug/aegis"
    fi
fi
tmp="$(mktemp -d "${TMPDIR:-/tmp}/aegis-collbench.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

echo "== Aegis collection benchmark =="
echo "compiler : $compiler"
echo ""

"$compiler" "$root/tests/e2e/collbench.aegis" --main Bench::run --emit-exe "$tmp/collbench" >/dev/null
"$tmp/collbench"

echo ""
echo "bench done"
