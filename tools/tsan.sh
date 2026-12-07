#!/usr/bin/env bash
# ThreadSanitizer gate for the threaded suites (W3.4, Linux only).
#
# Compiles the runtime and the thread-stress programs with
# -fsanitize=thread, runs them, and fails on any race report. This is a
# manual/periodic tool (not part of the standing wsl-verify path); MSVC
# Windows has no TSan, which is why this lives only here.
#
# Requirements: a cargo-built compiler, clang (with libclang-rt, e.g.
# `apt install libclang-rt-22-dev`) or gcc (with libtsan) + lld.
# Env overrides: CC (gcc or clang), CLANG, TRIPLE, COMPILER.
#
# Usage: bash tools/tsan.sh [--keep]     # or: CC=gcc bash tools/tsan.sh
# Must end with the "TSAN PASSED" line.

set -u

root="$(cd "$(dirname "$0")/.." && pwd)"
compilerDir="$root/compiler"
runtimeSrc="$root/compiler/runtime/runtime.c"

keep=0
if [ "${1:-}" = "--keep" ]; then keep=1; fi

CC="${CC:-${CLANG:-${LLVM_PREFIX:+$LLVM_PREFIX/bin/clang}}}"
CC="${CC:-clang}"
if ! command -v "$CC" >/dev/null 2>&1; then
    echo "tsan: fatal: C driver not found (\$CC=$CC); set CC or CLANG" >&2
    exit 1
fi

case "$(uname -m)" in
    x86_64)        TRIPLE="${TRIPLE:-x86_64-unknown-linux-gnu}" ;;
    aarch64|arm64) TRIPLE="${TRIPLE:-aarch64-unknown-linux-gnu}" ;;
    *)             TRIPLE="${TRIPLE:-$(uname -m)-unknown-linux-gnu}" ;;
esac

# gcc takes neither --target nor -fuse-ld=lld; clang uses both (native
# triple passed explicitly for confidence, lld for fast links).
linkBase=()
case "$CC" in
    *gcc*|*/cc) ;;
    *) linkBase=(--target="$TRIPLE" -fuse-ld=lld) ;;
esac

compiler="${COMPILER:-$compilerDir/target/debug/compiler}"
if [ ! -x "$compiler" ]; then
    cargo build --manifest-path "$compilerDir/Cargo.toml" >/dev/null || exit 1
fi

work="${TMPDIR:-/tmp}/aegis-tsan.$$"
mkdir -p "$work"
cleanup() { [ "$keep" -eq 1 ] || rm -rf "$work"; }
trap cleanup EXIT

cat > "$work/shim.c" <<'EOF'
extern int aegis_main(void);
int main(void) { return aegis_main(); }
EOF

# name|main|source list (space-separated, relative to repo root)
manifest=(
    "thread_stress|Suite::run|stdlib/strbuf.aegis stdlib/channel.aegis stdlib/shared.aegis tests/e2e/thread_stress.aegis"
    "stress_thread|App::main|tests/e2e/stress_thread.aegis"
)

failures=0

export TSAN_OPTIONS="halt_on_error=1:exitcode=66"

echo "== Aegis TSan gate =="
echo "compiler : $compiler"
echo "cc       : $CC"
echo "target   : $TRIPLE"
echo "workdir  : $work"
echo ""

for entry in "${manifest[@]}"; do
    IFS='|' read -r name main srcs <<< "$entry"
    obj="$work/$name.o"
    exe="$work/${name}_tsan"

    srcArgs=()
    for s in $srcs; do srcArgs+=("$root/$s"); done

    if ! "$compiler" "${srcArgs[@]}" --emit-obj "$obj" --main "$main" >"$work/$name.emit" 2>&1; then
        echo "  FAIL $(printf '%-14s' "$name") compile"
        sed 's/^/       /' "$work/$name.emit"
        failures=$((failures + 1))
        continue
    fi

    if ! "$CC" "${linkBase[@]}" -fsanitize=thread -g \
        "$work/shim.c" "$runtimeSrc" "$obj" -lm -o "$exe" >"$work/$name.link" 2>&1; then
        echo "  FAIL $(printf '%-14s' "$name") link"
        sed 's/^/       /' "$work/$name.link"
        if grep -q "libclang_rt.tsan" "$work/$name.link"; then
            echo "       hint: install the clang TSan runtime (libclang-rt-22-dev) or run with CC=gcc"
        fi
        failures=$((failures + 1))
        continue
    fi

    "$exe" >"$work/$name.out" 2>&1
    code=$?
    if [ $code -ne 0 ] || grep -qE 'WARNING: ThreadSanitizer|SUMMARY: ThreadSanitizer|FATAL: ThreadSanitizer' "$work/$name.out"; then
        echo "  FAIL $(printf '%-14s' "$name") run exit=$code"
        head -n 40 "$work/$name.out" | sed 's/^/       /'
        failures=$((failures + 1))
        continue
    fi

    echo "  PASS $(printf '%-14s' "$name") $(head -n 1 "$work/$name.out")"
done

echo ""
if [ "$failures" -gt 0 ]; then
    echo "TSAN FAILED ($failures problem(s))"
    exit 1
fi
echo "TSAN PASSED (${#manifest[@]} program(s))"
