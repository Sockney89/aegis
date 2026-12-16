#!/usr/bin/env bash
# Data-path benchmark runner (Linux/macOS host). Twin of tools/bench-data.ps1.
# Usage: bash tools/bench-data.sh [compiler]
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
tmp="$(mktemp -d "${TMPDIR:-/tmp}/aegis-databench.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

echo "== Aegis data-path benchmark =="
echo "compiler : $compiler"
echo ""

"$compiler" "$root/stdlib/strbuf.aegis" "$root/stdlib/json.aegis" "$root/stdlib/csv.aegis" "$root/tests/e2e/databench.aegis" --main Bench::run --emit-exe "$tmp/databench" >/dev/null
"$tmp/databench"

echo ""
echo "bench done"
