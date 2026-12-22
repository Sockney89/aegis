#!/usr/bin/env bash
# Memory-safety / leak gate for the Aegis toolchain (Linux/macOS).
#
# Linux counterpart of tools/leak.ps1: compiles a curated set of self-checked
# programs with the Aegis compiler, links each against the C runtime and the
# AddressSanitizer + LeakSanitizer runtime, then runs it and fails on any
# sanitizer report. On ELF targets LSan is fully supported, so this catches
# unfreed ARC allocations that the Windows gate cannot.
#
# Requirements: a cargo-built compiler, clang (with libclang-rt) or gcc
# (with libasan) + lld. Env overrides:
#   LLVM_PREFIX  (default: unset; used to pick $CLANG when given)
#   CLANG        (default: clang on PATH, else $LLVM_PREFIX/bin/clang)
#   TRIPLE       (default: derived from `uname -m`)
#   COMPILER     (default: compiler/target/debug/compiler)
#
# Usage: bash tools/leak.sh [--keep]
# Must end with the "LEAK PASSED" line.

set -u

root="$(cd "$(dirname "$0")/.." && pwd)"
compilerDir="$root/compiler"
runtimeSrc="$root/compiler/runtime/runtime.c"

keep=0
if [ "${1:-}" = "--keep" ]; then keep=1; fi

CLANG="${CLANG:-${LLVM_PREFIX:+$LLVM_PREFIX/bin/clang}}"
CLANG="${CLANG:-clang}"
if ! command -v "$CLANG" >/dev/null 2>&1; then
    echo "leak: fatal: C driver not found (\$CLANG=$CLANG); set CLANG or LLVM_PREFIX" >&2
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
case "$CLANG" in
    *gcc*|*/cc) ;;
    *) linkBase=(--target="$TRIPLE" -fuse-ld=lld) ;;
esac

compiler="${COMPILER:-$compilerDir/target/debug/compiler}"
if [ ! -x "$compiler" ]; then
    cargo build --manifest-path "$compilerDir/Cargo.toml" >/dev/null || exit 1
fi

work="${TMPDIR:-/tmp}/aegis-leak.$$"
mkdir -p "$work"
cleanup() { [ "$keep" -eq 1 ] || rm -rf "$work"; }
trap cleanup EXIT

cat > "$work/shim.c" <<'EOF'
extern int aegis_main(void);
int main(void) { return aegis_main(); }
EOF

# name|main|source list (space-separated, relative to repo root)
manifest=(
    "arc_leak_suite|Suite::run|tests/e2e/arc_leak_suite.aegis"
    "regionbench|Bench::run|tests/e2e/regionbench.aegis"
    "block_expr_suite|Suite::run|tests/e2e/block_expr_suite.aegis"
    "match_expr_suite|Suite::run|tests/e2e/match_expr_suite.aegis"
    "regex_suite|Suite::run|tests/e2e/regex_suite.aegis"
    "file_io_suite|Suite::run|tests/e2e/file_io_suite.aegis"
    "watch_suite|Suite::run|tests/e2e/watch_suite.aegis"
    "unix_socket_suite|Suite::run|tests/e2e/unix_socket_suite.aegis"
    "struct_slot_suite|Suite::run|tests/e2e/struct_slot_suite.aegis"
    "scope_suite|Suite::run|tests/e2e/scope_suite.aegis"
    "enum_suite|Suite::run|tests/e2e/enum_suite.aegis"
    "coll_suite|Suite::run|tests/e2e/coll_suite.aegis"
    "stack_suite|Suite::run|stdlib/stack.aegis tests/e2e/stack_suite.aegis"
    "set_suite|Suite::run|stdlib/set.aegis tests/e2e/set_suite.aegis"
    "queue_suite|Suite::run|stdlib/queue.aegis tests/e2e/queue_suite.aegis"
    "mathstr_suite|Suite::run|stdlib/mathstr.aegis tests/e2e/mathstr_suite.aegis"
    "view_suite|Suite::run|tests/e2e/view_suite.aegis"
    "utf8_suite|Suite::run|tests/e2e/utf8_suite.aegis"
    "stress_thread|App::main|tests/e2e/stress_thread.aegis"
    "thread_stress|Suite::run|stdlib/strbuf.aegis stdlib/channel.aegis stdlib/shared.aegis tests/e2e/thread_stress.aegis"
    "calc|Calc::main|examples/calc.aegis"
)

failures=0

export ASAN_OPTIONS="detect_leaks=1:halt_on_error=1:abort_on_error=0"
root="$(cd "$(dirname "$0")/.." && pwd)"
export LSAN_OPTIONS="exitcode=23:suppressions=$root/tools/lsan.supp"

echo "== Aegis leak gate =="
echo "compiler : $compiler"
echo "cc       : $CLANG"
echo "target   : $TRIPLE"
echo "workdir  : $work"
echo ""

for entry in "${manifest[@]}"; do
    IFS='|' read -r name main srcs <<< "$entry"
    obj="$work/$name.o"
    exe="$work/${name}_asan"

    srcArgs=()
    for s in $srcs; do srcArgs+=("$root/$s"); done

    if ! "$compiler" "${srcArgs[@]}" --emit-obj "$obj" --main "$main" >"$work/$name.emit" 2>&1; then
        echo "  FAIL $(printf '%-14s' "$name") compile"
        sed 's/^/       /' "$work/$name.emit"
        failures=$((failures + 1))
        continue
    fi

    if ! "$CLANG" "${linkBase[@]}" -fsanitize=address \
        "$work/shim.c" "$runtimeSrc" "$obj" -lm -o "$exe" >"$work/$name.link" 2>&1; then
        echo "  FAIL $(printf '%-14s' "$name") link"
        sed 's/^/       /' "$work/$name.link"
        if grep -q "libclang_rt.asan" "$work/$name.link"; then
            echo "       hint: install the clang ASan runtime (libclang-rt-22-dev) or run with CLANG=gcc"
        fi
        failures=$((failures + 1))
        continue
    fi

    "$exe" >"$work/$name.out" 2>&1
    code=$?
    if [ $code -ne 0 ] || grep -qE 'ERROR: (Address|Leak)Sanitizer|SUMMARY: (Address|Leak)Sanitizer|runtime error:' "$work/$name.out"; then
        echo "  FAIL $(printf '%-14s' "$name") run exit=$code"
        head -n 25 "$work/$name.out" | sed 's/^/       /'
        failures=$((failures + 1))
        continue
    fi

    echo "  PASS $(printf '%-14s' "$name") $(head -n 1 "$work/$name.out")"
done

echo ""
if [ "$failures" -gt 0 ]; then
    echo "LEAK FAILED ($failures problem(s))"
    exit 1
fi
echo "LEAK PASSED (${#manifest[@]} program(s))"
