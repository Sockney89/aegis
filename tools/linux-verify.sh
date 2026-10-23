#!/usr/bin/env bash
# Linux/macOS verification gate: build the compiler, run the unit/integration
# suite, then the end-to-end suite. The Linux twin of the Windows flow
# (`cargo test` + `tests/e2e.ps1`).
#
# Requirements (see DEPENDENCIES.md, "Linux / WSL"):
#   - Rust >= 1.85 (edition 2024) on PATH, or in ~/.cargo/bin
#   - LLVM 22 + libPolly (llvm-22-dev, libpolly-22-dev) and clang + lld
#
# Env overrides:
#   LLVM_PREFIX   dir holding bin/llvm-config (default: /usr/lib/llvm-22 if
#                 present, else derived from llvm-config on PATH)
#   AEGIS_CC      C driver used to link --emit-exe (default: $LLVM_PREFIX/bin/clang)
#   CLANG         C driver for the hand-wired tests/e2e.sh scenarios (default: AEGIS_CC)
set -u

root="$(cd "$(dirname "$0")/.." && pwd)"
compilerDir="$root/compiler"

export PATH="$HOME/.cargo/bin:$PATH"

if [ -z "${LLVM_PREFIX:-}" ]; then
    if [ -x /usr/lib/llvm-22/bin/llvm-config ]; then
        LLVM_PREFIX=/usr/lib/llvm-22
    elif command -v llvm-config >/dev/null 2>&1; then
        LLVM_PREFIX="$(dirname "$(dirname "$(command -v llvm-config)")")"
    else
        echo "linux-verify: fatal: no LLVM 22 toolchain found; set LLVM_PREFIX" >&2
        exit 1
    fi
fi

export LLVM_PREFIX
export LLVM_SYS_221_PREFIX="$LLVM_PREFIX"
export AEGIS_CC="${AEGIS_CC:-$LLVM_PREFIX/bin/clang}"
export CLANG="${CLANG:-$AEGIS_CC}"

if ! command -v cargo >/dev/null 2>&1; then
    echo "linux-verify: fatal: cargo not on PATH (install Rust >= 1.85)" >&2
    exit 1
fi

echo "linux-verify: root=$root"
echo "linux-verify: llvm=$LLVM_SYS_221_PREFIX cc=$AEGIS_CC"

echo "== cargo test =="
( cd "$compilerDir" && cargo test ) || { echo "linux-verify: FAILED (cargo test)" >&2; exit 1; }

echo "== tests/e2e.sh =="
( cd "$root" && bash tests/e2e.sh ) || { echo "linux-verify: FAILED (tests/e2e.sh)" >&2; exit 1; }

echo "linux-verify: OK"
