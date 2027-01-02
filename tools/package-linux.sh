#!/usr/bin/env bash
# Stages the Linux x86_64 distribution and packs it as
#   dist/assets/aegis-x86_64-unknown-linux-gnu.tar.gz
# Expects a release build (cargo build --release) in compiler/target/release.
#
#   tools/package-linux.sh [VERSION]
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
version="${1:-0.1.0}"
triple="x86_64-unknown-linux-gnu"
release="${AEGIS_RELEASE_DIR:-$root/compiler/target/release}"
stage="${AEGIS_STAGE_DIR:-$root/dist/stage-aegis-linux}"
out="${AEGIS_OUT_DIR:-$root/dist/assets}"

for b in aegis compiler aegis-daemon aegis-ws aegis-mcp; do
  [ -x "$release/$b" ] || { echo "missing release binary: $release/$b" >&2; exit 1; }
done
for f in "$root/LICENSE" "$root/LICENSE-DOCS" "$root/NOTICE" "$root/llms.txt" "$root/llms-full.txt"; do
  [ -f "$f" ] || { echo "missing: $f" >&2; exit 1; }
done

rm -rf "$stage"
mkdir -p "$stage/bin" "$stage/runtime" "$stage/docs"
for b in aegis compiler aegis-daemon aegis-ws aegis-mcp; do
  cp "$release/$b" "$stage/bin/$b"
done
cp "$root/compiler/runtime/runtime.c" "$stage/runtime/runtime.c"
cp "$root/compiler/runtime/unicode_case.inc" "$stage/runtime/unicode_case.inc"
cp -r "$root/stdlib" "$stage/stdlib"
cp -r "$root/docs/src" "$stage/docs/src"
cp "$root/llms.txt" "$root/llms-full.txt" "$root/LICENSE" "$root/LICENSE-DOCS" "$root/NOTICE" "$stage/"

cat > "$stage/README.txt" <<EOF
Aegis $version - portable toolchain (Linux x86_64)

Layout
  bin/               aegis (front-end: init/mcp/daemon/ws + compiler),
                     compiler, aegis-daemon, aegis-ws, aegis-mcp
  runtime/           runtime.c + unicode_case.inc, compiled by the C driver at link time
  stdlib/            in-Aegis seed modules
  docs/src, llms*.txt  language corpus (aegis-mcp serves it)

Building executables needs a clang-compatible compiler: set AEGIS_CC, e.g.
  export AEGIS_CC=/usr/bin/clang

Register the MCP server with your agent host (opencode, Claude Code, Cursor,
VS Code, Windsurf, Codex):
  aegis init --tool opencode
EOF

mkdir -p "$out"
tar -czf "$out/aegis-$triple.tar.gz" -C "$stage" .
echo "wrote $out/aegis-$triple.tar.gz"

if [ "${AEGIS_SKIP_CHECKSUMS:-0}" != "1" ]; then
  sums="$out/aegis-checksums.txt"
  if command -v sha256sum >/dev/null 2>&1; then
    hash="$(sha256sum "$out/aegis-$triple.tar.gz" | awk '{print $1}')"
  else
    hash="$(shasum -a 256 "$out/aegis-$triple.tar.gz" | awk '{print $1}')"
  fi
  tmp="$sums.tmp"
  [ -f "$sums" ] && grep -v "aegis-$triple.tar.gz\$" "$sums" > "$tmp" || : > "$tmp"
  printf '%s  aegis-%s.tar.gz\n' "$hash" "$triple" >> "$tmp"
  sort -o "$sums" "$tmp"
  rm -f "$tmp"
  echo "updated $sums"
fi

if [ "${AEGIS_SKIP_SMOKE:-0}" != "1" ]; then
  echo "== package-smoke.sh =="
  bash "$root/tools/package-smoke.sh" --assets "$out" || { echo "package-linux: FAILED (package-smoke.sh)" >&2; exit 1; }
fi
