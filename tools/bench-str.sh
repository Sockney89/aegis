#!/usr/bin/env bash
# S5 string benchmark runner (Linux/macOS host). Twin of tools/bench-str.ps1.
# Usage: bash tools/bench-str.sh [compiler] [wordcount]
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
compiler="${1:-}"
words_n="${2:-3000}"
if [ -z "$compiler" ]; then
    if [ -x "$root/compiler/target/release/aegis" ]; then
        compiler="$root/compiler/target/release/aegis"
    else
        compiler="$root/compiler/target/debug/aegis"
    fi
fi
tmp="$(mktemp -d "${TMPDIR:-/tmp}/aegis-bench.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

echo "== Aegis string benchmark =="
echo "compiler : $compiler"
echo ""

"$compiler" "$root/stdlib/mathstr.aegis" "$root/tests/e2e/strbench.aegis" --main Bench::run --emit-exe "$tmp/strbench" >/dev/null
"$tmp/strbench"

echo ""
"$compiler" "$root/examples/apps/wordfreq/lib.aegis" "$root/examples/apps/wordfreq/main.aegis" \
    --main App::main --emit-exe "$tmp/wordfreq" >/dev/null
vocab=(alpha beta gamma delta epsilon zeta eta theta iota kappa)
args=()
for ((i = 0; i < words_n; i++)); do
    args+=("${vocab[$((i % 10))]}$((i % 97))")
done
start=$(date +%s%3N)
"$tmp/wordfreq" "${args[@]}" | grep '^tokens=' || true
end=$(date +%s%3N)
echo "wordfreq($words_n tokens): $((end - start))ms"

echo ""
echo "bench done"
