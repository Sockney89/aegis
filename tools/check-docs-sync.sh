#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
missing=0
for f in "$root"/stdlib/*.aegis; do
    base="$(basename "$f" .aegis)"
    if ! grep -qi "$base" "$root/ROADMAP.md"; then
        echo "  FAIL $base not in ROADMAP.md"
        missing=1
    fi
done
if [ "$missing" -ne 0 ]; then
    echo "ROADMAP COVERAGE FAILED"
    exit 1
fi
echo "DOCS SYNC OK (shell)"