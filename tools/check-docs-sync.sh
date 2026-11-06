#!/usr/bin/env bash
# check-docs-sync.sh - one-shot documentation freshness gate.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

bash "$root/tools/check-public-docs.sh" 2>/dev/null || powershell -File "$root/tools/check-public-docs.ps1"
# Run the ps1 via pwsh if available, else skip (Linux uses ps1 under pwsh)
if command -v pwsh >/dev/null 2>&1; then
    pwsh -File "$root/tools/check-public-docs.ps1"
    pwsh -File "$root/tools/gen-llms-txt.ps1" -Check
else
    echo "check-docs-sync: pwsh not available; skipping ps1 gates"
fi

# ROADMAP coverage
missing=0
for f in "$root"/stdlib/*.aegis; do
    base="$(basename "$f" .aegis)"
    if ! grep -q "$base" "$root/ROADMAP.md"; then
        echo "  FAIL $base not in ROADMAP.md"
        missing=1
    fi
done
if [ "$missing" -ne 0 ]; then
    echo "ROADMAP COVERAGE FAILED"
    exit 1
fi
echo "DOCS SYNC OK (shell)"