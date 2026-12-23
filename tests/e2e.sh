#!/usr/bin/env bash
# Linux/macOS end-to-end gate. Linux counterpart of tests/e2e.ps1.
#
# Requires: bash, cargo-built compiler, clang + lld, a C compiler for the
# hand-wired scenarios. Env overrides:
#   LLVM_PREFIX   (default: unset; used to pick $CLANG when given)
#   CLANG         (default: clang on PATH, else $LLVM_PREFIX/bin/clang)
#   TRIPLE        (default: derived from `uname -m`, e.g. x86_64-unknown-linux-gnu)
#
# Run from anywhere:  bash tests/e2e.sh
# Must end with the "E2E PASSED" line.

set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
compilerDir="$root/compiler"
tmp="${TMPDIR:-/tmp}/aegis-e2e"
mkdir -p "$tmp"
rm -f "$tmp/aegis_e2e"

arch="$(uname -m)"
case "$arch" in
    x86_64|aarch64|arm64|riscv64) a="$arch" ;;
    *) a="$arch" ;;
esac
TRIPLE="${TRIPLE:-$a-unknown-linux-gnu}"

if [ -n "${LLVM_PREFIX:-}" ] && [ ! -x "${LLVM_PREFIX}/bin/clang" ]; then
    echo "e2e: fatal: no clang at \$LLVM_PREFIX/bin/clang" >&2
    exit 1
fi
CLANG="${CLANG:-${LLVM_PREFIX:+$LLVM_PREFIX/bin/clang}}"
CLANG="${CLANG:-clang}"
if ! command -v "$CLANG" >/dev/null 2>&1; then
    echo "e2e: fatal: C driver not found (\$CLANG=$CLANG); set CLANG or LLVM_PREFIX" >&2
    exit 1
fi
AR="${AR:-${LLVM_PREFIX:+$LLVM_PREFIX/bin/llvm-ar}}"
AR="${AR:-llvm-ar}"

compiler="$compilerDir/target/debug/compiler"
if [ ! -x "$compiler" ]; then
    cargo build --manifest-path "$compilerDir/Cargo.toml" >/dev/null || exit 1
fi

die() { echo "E2E FAILED: $*" >&2; exit 1; }

# run_ok LABEL cmd... : run and require exit 0, keep stdout in $tmp/LABEL.out
run_ok() {
    local label=$1
    shift
    "$@" >"$tmp/$label.out" 2>&1
    local code=$?
    [ $code -eq 0 ] || die "$label exited $code"
}

out_of() { cat "$tmp/$1.out"; }

need_out() { # LABEL EXPECTED
    local got
    got="$(out_of "$1")"
    [ "$got" = "$2" ] || die "$1: expected '$2', got '$got'"
    echo "ok: $1"
}

# need_output_contains LABEL SUBSTRING
need_output_contains() {
    local got
    got="$(out_of "$1")"
    case "$got" in
        *"$2"*) : ;;
        *) die "$1: expected to contain '$2', got '$got'" ;;
    esac
    echo "ok: $1"
}

# must_not_compile LABEL
must_not_compile() {
    if "$compiler" "${@:2}" >/dev/null 2>&1; then
        die "$1: must NOT compile"
    fi
    echo "ok: $1 rejected"
}

echo "e2e: target=$TRIPLE cc=$CLANG"
echo "e2e: tmp=$tmp"

# --- first scenario: demo.aegis + hand-written main.c + runtime.c ---

obj="$tmp/demo.o"
run_ok compile-demo "$compiler" "$root/examples/demo.aegis" --emit-obj "$obj"

"$CLANG" --target="$TRIPLE" -c "$root/compiler/runtime/runtime.c" -o "$tmp/runtime.o"
"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/main.c" -o "$tmp/main.o"
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/runtime.o" "$tmp/main.o" "$obj" -o "$tmp/aegis_e2e"

exe="$tmp/aegis_e2e"
run_ok e2e-positive "$exe"
[ "$(out_of e2e-positive | tail -n1)" = "ALL TESTS PASSED" ] || die "e2e-positive unexpected output"

set +e
"$exe" "fail-requires" >/dev/null 2>&1
failCode=$?
set -e
if [ "$failCode" -eq 90 ]; then
    die "requires contract did not abort the call"
fi
echo "ok: requires-abort"

# --- second scenario: state machine + match + List/Str features (test.aegis) ---

obj2="$tmp/test.o"
run_ok compile-test "$compiler" "$root/tests/e2e/test.aegis" --emit-obj "$obj2"

"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/testmain.c" -o "$tmp/testmain.o"
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/runtime.o" "$tmp/testmain.o" "$obj2" -o "$tmp/test_e2e"

run_ok e2e-test "$tmp/test_e2e"
[ "$(out_of e2e-test | tail -n1)" = "ALL TESTS PASSED" ] || die "e2e-test unexpected output"

# --- third scenario: event loop with a --main entry point (loop.aegis) ---

obj3="$tmp/loop.o"
run_ok compile-loop "$compiler" "$root/tests/e2e/loop.aegis" --main Pip::run --emit-obj "$obj3"

"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/loopmain.c" -o "$tmp/loopmain.o"
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/runtime.o" "$tmp/loopmain.o" "$obj3" -o "$tmp/loop_e2e"

run_ok e2e-loop "$tmp/loop_e2e"

obj4="$tmp/loopbad.o"
run_ok compile-loopbad "$compiler" "$root/tests/e2e/loopbad.aegis" --main Pip::run --emit-obj "$obj4"

"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/runtime.o" "$tmp/loopmain.o" "$obj4" -o "$tmp/loopbad_e2e"
set +e
"$tmp/loopbad_e2e" >/dev/null 2>&1
loopBadCode=$?
set -e
if [ "$loopBadCode" -eq 0 ]; then
    die "loopbad requires violation did not abort (exit 0)"
fi
echo "ok: loopbad requires-abort"

# --- L1 scenario: observable programs, ONE compiler command, zero hand-written C ---

export AEGIS_CC="$CLANG"

helloExe="$tmp/hello"
rm -f "$helloExe"
run_ok compile-hello "$compiler" "$root/examples/hello.aegis" --emit-exe "$helloExe"
run_ok run-hello "$helloExe"
if [ "$(out_of run-hello | head -n1)" != "hello from aegis" ]; then
    die "hello unexpected output: $(out_of run-hello)"
fi
echo "ok: hello"

fizzExe="$tmp/fizzbuzz"
rm -f "$fizzExe"
run_ok compile-fizz "$compiler" "$root/examples/fizzbuzz.aegis" --emit-exe "$fizzExe"
run_ok run-fizz "$fizzExe"
fizz="$(out_of run-fizz | paste -sd, -)"
if [ "$fizz" != "1,2,Fizz,4,Buzz,Fizz,7,8,Fizz,Buzz,11,Fizz,13,14,FizzBuzz" ]; then
    die "fizzbuzz unexpected output: $fizz"
fi
echo "ok: fizzbuzz"

wcExe="$tmp/wordcount"
rm -f "$wcExe"
run_ok compile-wc "$compiler" "$root/examples/wordcount.aegis" --emit-exe "$wcExe"
run_ok run-wc "$wcExe"
[ "$(out_of run-wc)" = "words=9" ] || die "wordcount unexpected output: $(out_of run-wc)"
echo "ok: wordcount"

gExe="$tmp/graph"
rm -f "$gExe"
run_ok compile-graph "$compiler" "$root/examples/graph.aegis" --emit-exe "$gExe"
run_ok run-graph "$gExe"
g="$(out_of run-graph | paste -sd, -)"
if [ "$g" != "even<10 sum=20,down from 5=5,max=9" ]; then
    die "graph unexpected output: $g"
fi
echo "ok: graph"

# --- L2 scenario: sum types ---

optExe="$tmp/optiondemo"
rm -f "$optExe"
run_ok compile-opt "$compiler" "$root/examples/optiondemo.aegis" --emit-exe "$optExe"
run_ok run-opt "$optExe"
opt="$(out_of run-opt | paste -sd, -)"
if [ "$opt" != "present=1,absent,even=8,not-even:odd,present=8,found=7 even=10" ]; then
    die "optiondemo unexpected output: $opt"
fi
echo "ok: optiondemo"

# --- L3 scenario: closures + higher-order list methods (hof.aegis) ---

hofExe="$tmp/hof"
rm -f "$hofExe"
run_ok compile-hof "$compiler" "$root/examples/hof.aegis" --main HoF::run --emit-exe "$hofExe"
run_ok run-hof "$hofExe"
hof="$(out_of run-hof | paste -sd, -)"
if [ "$hof" != "doubled sum=56,even count=2,total=28,sorted=[1,2,3,5,8,9],mul=3 tri[0]=15,inc(10)=11,inc2(41)=42,classify(4)=1 classify(3)=0" ]; then
    die "hof unexpected output: $hof"
fi
echo "ok: hof"

# --- L3 negative: container captures must be rejected ---

must_not_compile hofbad "$root/tests/e2e/hofbad.aegis" --emit-obj "$tmp/hofbad.o"

# --- L3 stdlib seed: math + string methods on sealed builtins ---

stdlibFile="$root/stdlib/mathstr.aegis"
suiteFile="$root/tests/e2e/mathstr_suite.aegis"
badFile="$root/tests/e2e/mathstrbad.aegis"

run_ok compile-mathstd "$compiler" "$stdlibFile" --emit-obj "$tmp/mathstr_std.o"
cat "$stdlibFile" "$suiteFile" >"$tmp/mathstr_combined.aegis"
mathExe="$tmp/mathstr"
rm -f "$mathExe"
run_ok compile-math "$compiler" "$tmp/mathstr_combined.aegis" --main Suite::run --emit-exe "$mathExe"
run_ok run-math "$mathExe"
[ "$(out_of run-math)" = "mathstr stdlib suite OK" ] || die "mathstr unexpected output: $(out_of run-math)"
echo "ok: mathstr suite"
must_not_compile mathstrbad "$badFile" --emit-obj "$tmp/mathstrbad.o"
must_not_compile mathbad "$root/tests/e2e/mathbad.aegis" --emit-obj "$tmp/mathbad.o"

# --- M3 file IO: write_file/read_file/file_exists ---

ioSuite="$root/tests/e2e/io_suite.aegis"
ioExe="$tmp/io"
ioData="$tmp/io_data.txt"
rm -f "$ioExe" "$ioData"
run_ok compile-io "$compiler" "$ioSuite" --main Suite::run --emit-exe "$ioExe"
run_ok run-io "$ioExe" "$ioData"
[ "$(out_of run-io)" = "io suite OK" ] || die "io unexpected output: $(out_of run-io)"
echo "ok: io suite"
must_not_compile iobad "$root/tests/e2e/iobad.aegis" --emit-obj "$tmp/iobad.o"

# --- M7 dir listing: list_dir builtin (scratch dir via argv[1], missing via argv[2]) ---

ldSuite="$root/tests/e2e/listdir_suite.aegis"
ldExe="$tmp/listdir"
ldDir="$tmp/listdir_data"
ldMissing="$ldDir/does_not_exist"
rm -f "$ldExe"
rm -rf "$ldDir"
mkdir -p "$ldDir/subdir"
printf 'a' >"$ldDir/alpha.txt"
printf 'b' >"$ldDir/bravo.txt"
run_ok compile-listdir "$compiler" "$ldSuite" --main Suite::run --emit-exe "$ldExe"
run_ok run-listdir "$ldExe" "$ldDir" "$ldMissing"
need_out run-listdir "list_dir suite OK"
must_not_compile listdirbad "$root/tests/e2e/listdirbad.aegis" --emit-obj "$tmp/listdirbad.o"

# --- M4 time + randomness ---

randSuite="$root/tests/e2e/rand_suite.aegis"
randExe="$tmp/rand"
rm -f "$randExe"
run_ok compile-rand "$compiler" "$randSuite" --main Suite::run --emit-exe "$randExe"
run_ok run-rand "$randExe"
[ "$(out_of run-rand)" = "rand suite OK" ] || die "rand unexpected output: $(out_of run-rand)"
echo "ok: rand suite"
must_not_compile randbad "$root/tests/e2e/randbad.aegis" --emit-obj "$tmp/randbad.o"

# --- M5 collections: list slice + map keys/values/get_or ---

collSuite="$root/tests/e2e/coll_suite.aegis"
collExe="$tmp/coll"
rm -f "$collExe"
run_ok compile-coll "$compiler" "$collSuite" --main Suite::run --emit-exe "$collExe"
run_ok run-coll "$collExe"
[ "$(out_of run-coll)" = "coll suite OK" ] || die "coll unexpected output: $(out_of run-coll)"
echo "ok: coll suite"
must_not_compile collbad "$root/tests/e2e/collbad.aegis" --emit-obj "$tmp/collbad.o"

# --- else-if chains: desugared to nested else { if }, formatted back as `else if` ---

elifSuite="$root/tests/e2e/elif_suite.aegis"
elifExe="$tmp/elif"
rm -f "$elifExe"
run_ok compile-elif "$compiler" "$elifSuite" --main Suite::run --emit-exe "$elifExe"
run_ok run-elif "$elifExe"
[ "$(out_of run-elif)" = "elif suite OK" ] || die "elif unexpected output: $(out_of run-elif)"
echo "ok: elif suite"

# --- block scoping: branch/loop locals are block-local, inner lets shadow ---

scopeSuite="$root/tests/e2e/scope_suite.aegis"
scopeExe="$tmp/scope"
rm -f "$scopeExe"
run_ok compile-scope "$compiler" "$scopeSuite" --main Suite::run --emit-exe "$scopeExe"
run_ok run-scope "$scopeExe"
[ "$(out_of run-scope)" = "scope suite OK" ] || die "scope unexpected output: $(out_of run-scope)"
echo "ok: scope suite"
must_not_compile scope_ifbad "$root/tests/e2e/scope_ifbad.aegis" --emit-obj "$tmp/scope_ifbad.o"
must_not_compile scope_loopbad "$root/tests/e2e/scope_loopbad.aegis" --emit-obj "$tmp/scope_loopbad.o"

# --- ARC leak suite (runtime release paths) ---

arcLeakSuite="$root/tests/e2e/arc_leak_suite.aegis"
arcLeakExe="$tmp/arc_leak_suite"
rm -f "$arcLeakExe"
run_ok compile-arc-leak "$compiler" "$arcLeakSuite" --main Suite::run --emit-exe "$arcLeakExe"
run_ok run-arc-leak "$arcLeakExe"
[ "$(out_of run-arc-leak)" = "arc leak suite OK" ] || die "arc_leak_suite unexpected output: $(out_of run-arc-leak)"
echo "ok: arc leak suite"

# --- region statement (R-5.2): the arena pops on every exit path ---

regionSuite="$root/tests/e2e/region_suite.aegis"
regionExe="$tmp/region_suite"
rm -f "$regionExe"
run_ok compile-region "$compiler" "$regionSuite" --main Suite::run --emit-exe "$regionExe"
run_ok run-region "$regionExe"
[ "$(out_of run-region)" = "region suite OK" ] || die "region_suite unexpected output: $(out_of run-region)"
echo "ok: region suite"
must_not_compile regionbad "$root/tests/e2e/regionbad.aegis" --emit-obj "$tmp/regionbad.o"

# --- match expressions (M1): match as a value with guards and payloads ---

matchExprSuite="$root/tests/e2e/match_expr_suite.aegis"
matchExprExe="$tmp/match_expr_suite"
rm -f "$matchExprExe"
run_ok compile-match-expr "$compiler" "$matchExprSuite" --main Suite::run --emit-exe "$matchExprExe"
run_ok run-match-expr "$matchExprExe"
[ "$(out_of run-match-expr)" = "match expr suite OK" ] || die "match_expr_suite unexpected output: $(out_of run-match-expr)"
echo "ok: match expr suite"
must_not_compile match_exprbad "$root/tests/e2e/match_exprbad.aegis" --emit-obj "$tmp/match_exprbad.o"

# --- block expressions (option C): if/match/region value forms ---

blockExprSuite="$root/tests/e2e/block_expr_suite.aegis"
blockExprExe="$tmp/block_expr_suite"
rm -f "$blockExprExe"
run_ok compile-block-expr "$compiler" "$blockExprSuite" --main Suite::run --emit-exe "$blockExprExe"
run_ok run-block-expr "$blockExprExe"
[ "$(out_of run-block-expr)" = "block expr suite OK" ] || die "block_expr_suite unexpected output: $(out_of run-block-expr)"
echo "ok: block expr suite"
must_not_compile blockexprbad "$root/tests/e2e/blockexprbad.aegis" --emit-obj "$tmp/blockexprbad.o"

# --- W6.2: buffered file handles ---

fileIoSuite="$root/tests/e2e/file_io_suite.aegis"
fileIoExe="$tmp/file_io_suite"
rm -f "$fileIoExe"
run_ok compile-file-io "$compiler" "$fileIoSuite" --main Suite::run --emit-exe "$fileIoExe"
run_ok run-file-io "$fileIoExe"
[ "$(out_of run-file-io)" = "file io suite OK" ] || die "file_io_suite unexpected output: $(out_of run-file-io)"
echo "ok: file io suite"

# --- W6.3: filesystem watching ---

watchSuite="$root/tests/e2e/watch_suite.aegis"
watchExe="$tmp/watch_suite"
rm -f "$watchExe"
run_ok compile-watch "$compiler" "$watchSuite" --main Suite::run --emit-exe "$watchExe"
run_ok run-watch "$watchExe"
[ "$(out_of run-watch)" = "watch suite OK" ] || die "watch_suite unexpected output: $(out_of run-watch)"
echo "ok: watch suite"

# --- W9: CLI framework ---

cliFwSuite="$root/tests/e2e/cli_framework_suite.aegis"
cliFwExe="$tmp/cli_framework_suite"
rm -f "$cliFwExe"
run_ok compile-cli-fw "$compiler" "$cliFwSuite" --main Suite::run --emit-exe "$cliFwExe"
run_ok run-cli-fw "$cliFwExe"
[ "$(out_of run-cli-fw)" = "cli framework suite OK" ] || die "cli_framework_suite unexpected output: $(out_of run-cli-fw)"
echo "ok: cli framework suite"

# --- quick wins: property-based testing and structured logging ---

pbtSuite="$root/tests/e2e/pbt_suite.aegis"
pbtExe="$tmp/pbt_suite"
rm -f "$pbtExe"
run_ok compile-pbt "$compiler" "$pbtSuite" --main Suite::run --emit-exe "$pbtExe"
run_ok run-pbt "$pbtExe"
out_of run-pbt | grep -q "pbt suite OK" || die "pbt_suite unexpected output: $(out_of run-pbt)"
echo "ok: pbt suite"

logSuite="$root/tests/e2e/log_suite.aegis"
logExe="$tmp/log_suite"
rm -f "$logExe"
run_ok compile-log "$compiler" "$logSuite" --main Suite::run --emit-exe "$logExe"
run_ok run-log "$logExe"
out_of run-log | grep -q "log suite OK" || die "log_suite unexpected output: $(out_of run-log)"
echo "ok: log suite"

# --- W5.4: @derive(JsonCodec, CsvCodec) ---

deriveSuite="$root/tests/e2e/derive_suite.aegis"
deriveExe="$tmp/derive_suite"
rm -f "$deriveExe"
run_ok compile-derive "$compiler" "$deriveSuite" --main Suite::run --emit-exe "$deriveExe"
run_ok run-derive "$deriveExe"
[ "$(out_of run-derive)" = "derive suite OK" ] || die "derive_suite unexpected output: $(out_of run-derive)"
echo "ok: derive suite"
must_not_compile derivebad "$root/tests/e2e/derivebad.aegis" --emit-obj "$tmp/derivebad.o"

# --- W6.3b: Unix domain sockets ---

unixSuite="$root/tests/e2e/unix_socket_suite.aegis"
unixExe="$tmp/unix_socket_suite"
rm -f "$unixExe"
run_ok compile-unix "$compiler" "$unixSuite" --main Suite::run --emit-exe "$unixExe"
run_ok run-unix "$unixExe"
out_of run-unix | grep -q "unix socket suite OK" || die "unix_socket_suite unexpected output: $(out_of run-unix)"
echo "ok: unix socket suite"

# --- crypto: hashes, JWT, platform primitives ---

cryptoSuite="$root/tests/e2e/crypto_suite.aegis"
cryptoExe="$tmp/crypto_suite"
rm -f "$cryptoExe"
run_ok compile-crypto "$compiler" "$cryptoSuite" --main Suite::run --emit-exe "$cryptoExe"
run_ok run-crypto "$cryptoExe"
out_of run-crypto | grep -q "crypto suite OK" || die "crypto_suite unexpected output: $(out_of run-crypto)"
echo "ok: crypto suite"

# --- oauth: PKCE, URL/form builders, OIDC ---

oauthSuite="$root/tests/e2e/oauth_suite.aegis"
oauthExe="$tmp/oauth_suite"
rm -f "$oauthExe"
run_ok compile-oauth "$compiler" "$oauthSuite" --main Suite::run --emit-exe "$oauthExe"
run_ok run-oauth "$oauthExe"
out_of run-oauth | grep -q "oauth suite OK" || die "oauth_suite unexpected output: $(out_of run-oauth)"
echo "ok: oauth suite"

# --- gui: canvas, font, image encoders (headless) ---

guiSuite="$root/tests/e2e/gui_suite.aegis"
guiExe="$tmp/gui_suite"
rm -f "$guiExe"
run_ok compile-gui "$compiler" "$guiSuite" --main Suite::run --emit-exe "$guiExe"
run_ok run-gui "$guiExe"
out_of run-gui | grep -q "gui suite OK" || die "gui_suite unexpected output: $(out_of run-gui)"
echo "ok: gui suite"

# --- struct field of struct type from a parameter (insertvalue regression) ---

sfSuite="$root/tests/e2e/struct_field_suite.aegis"
sfExe="$tmp/struct_field_suite"
rm -f "$sfExe"
run_ok compile-sf "$compiler" "$sfSuite" --main Suite::run --emit-exe "$sfExe"
run_ok run-sf "$sfExe"
out_of run-sf | grep -q "struct field suite OK" || die "struct_field_suite unexpected output: $(out_of run-sf)"
echo "ok: struct field suite"

# --- dead code after a terminator (IR emission regression) ---

dcSuite="$root/tests/e2e/dead_code_suite.aegis"
dcExe="$tmp/dead_code_suite"
rm -f "$dcExe"
run_ok compile-dc "$compiler" "$dcSuite" --main Suite::run --emit-exe "$dcExe"
run_ok run-dc "$dcExe"
out_of run-dc | grep -q "dead code suite OK" || die "dead_code_suite unexpected output: $(out_of run-dc)"
echo "ok: dead code suite"

# --- struct values in boxed slots (use-after-free regression) ---

ssSuite="$root/tests/e2e/struct_slot_suite.aegis"
ssExe="$tmp/struct_slot_suite"
rm -f "$ssExe"
run_ok compile-ss "$compiler" "$ssSuite" --main Suite::run --emit-exe "$ssExe"
run_ok run-ss "$ssExe"
out_of run-ss | grep -q "struct slot suite OK" || die "struct_slot_suite unexpected output: $(out_of run-ss)"
echo "ok: struct slot suite"

# --- enum with struct payload in a slot (copy-glue regression) ---

esSuite="$root/tests/e2e/enum_slot_suite.aegis"
esExe="$tmp/enum_slot_suite"
rm -f "$esExe"
run_ok compile-es "$compiler" "$esSuite" --main Suite::run --emit-exe "$esExe"
run_ok run-es "$esExe"
out_of run-es | grep -q "enum slot suite OK" || die "enum_slot_suite unexpected output: $(out_of run-es)"
echo "ok: enum slot suite"

# --- gui window backend: the demo compiles (no window is opened) ---

guiDemo="$root/examples/gui_demo.aegis"
guiApp="$root/examples/gui_app.aegis"
guiDemoObj="$tmp/gui_demo.o"
rm -f "$guiDemoObj"
run_ok compile-gui-demo "$compiler" "$guiApp" "$guiDemo" --main Demo::main --emit-obj "$guiDemoObj"
echo "ok: gui window demo compiles"

# --- gui golden frame: renders a fixed form and compares its hash ---

ggSuite="$root/tests/e2e/gui_golden_suite.aegis"
ggExe="$tmp/gui_golden_suite"
rm -f "$ggExe"
run_ok compile-gg "$compiler" "$ggSuite" --main Suite::run --emit-exe "$ggExe"
run_ok run-gg "$ggExe"
out_of run-gg | grep -q "gui golden suite OK" || die "gui_golden_suite unexpected output: $(out_of run-gg)"
echo "ok: gui golden suite"

# --- gui app golden: the demo app driven by a scenario, frame hashes gated ---

gaSuite="$root/tests/e2e/gui_app_golden_suite.aegis"
gaExe="$tmp/gui_app_golden_suite"
rm -f "$gaExe"
run_ok compile-ga "$compiler" "$guiApp" "$gaSuite" --main Suite::run --emit-exe "$gaExe"
run_ok run-ga "$gaExe"
out_of run-ga | grep -q "gui app golden suite OK" || die "gui_app_golden_suite unexpected output: $(out_of run-ga)"
echo "ok: gui app golden suite"

# --- W5.4: regex engine (groups, captures, replace/split) ---

regexSuite="$root/tests/e2e/regex_suite.aegis"
regexExe="$tmp/regex_suite"
rm -f "$regexExe"
run_ok compile-regex "$compiler" "$regexSuite" --main Suite::run --emit-exe "$regexExe"
run_ok run-regex "$regexExe"
[ "$(out_of run-regex)" = "regex suite OK" ] || die "regex_suite unexpected output: $(out_of run-regex)"
echo "ok: regex suite"

# --- M6 flagship: text adventure over the spliced stdlib (deterministic) ---

dunCombo="$tmp/dungeon_combined.aegis"
cat "$root/stdlib/mathstr.aegis" "$root/stdlib/stack.aegis" "$root/stdlib/set.aegis" \
    "$root/examples/dungeon.aegis" > "$dunCombo"
dunExe="$tmp/dungeon"
rm -f "$dunExe" "$tmp/dungeon_save.txt"
run_ok compile-dungeon "$compiler" "$dunCombo" --main Dungeon::run --emit-exe "$dunExe"
( cd "$tmp" && "$dunExe" "go north" "go north" "take" "go south" "go east" "attack" "go north" "open" "look" \
    > "$tmp/run-dungeon.out" 2>&1 ) || die "dungeon run failed"
need_output_contains run-dungeon "the gate opens"
need_output_contains run-dungeon "gold=100 hp=26 rooms=5 steps=9"
need_output_contains run-dungeon "dungeon done"
rm -f "$tmp/dungeon_save.txt"
echo "ok: dungeon flagship"

# --- reference calculator example + behavior cases ---

calcExe="$tmp/calc"
rm -f "$calcExe"
run_ok compile-calc "$compiler" "$root/examples/calc.aegis" --main Calc::main --emit-exe "$calcExe"
check_calc() {
    local expr=$1 want=$2 got
    got=$("$calcExe" "$expr" | tr -d '\r')
    [ "$got" = "$want" ] || die "calc '$expr' -> '$got' (want '$want')"
}
check_calc "1 + 2 * 3" "7"
check_calc "sqrt(16) + 2^10" "1028"
check_calc "2^3^2" "512"
check_calc "-2^2" "-4"
check_calc "10 / 4" "2.5"
echo "ok: calc example"

# --- struct arguments passed by value (pointee-pointer ABI) ---

saSuite="$root/tests/e2e/struct_arg_suite.aegis"
saExe="$tmp/structarg"
rm -f "$saExe"
run_ok compile-structarg "$compiler" "$saSuite" --main Suite::run --emit-exe "$saExe"
run_ok run-structarg "$saExe"
[ "$(out_of run-structarg)" = "struct arg suite OK" ] || die "structarg unexpected output: $(out_of run-structarg)"
echo "ok: struct arg suite"

# --- L3c stdlib: string split/join/trim + Stack ---

strSuite="$root/tests/e2e/strutils_suite.aegis"
strExe="$tmp/strutils"
rm -f "$strExe"
run_ok compile-str "$compiler" "$strSuite" --main Suite::run --emit-exe "$strExe"
run_ok run-str "$strExe"
[ "$(out_of run-str)" = "strutils stdlib suite OK" ] || die "strutils unexpected output: $(out_of run-str)"
echo "ok: strutils suite"

# --- L3f sealed-builtin stdlib methods: List membership/shape + String case/repeat ---
builtinSuite="$root/tests/e2e/builtin_suite.aegis"
builtinExe="$tmp/builtin"
rm -f "$builtinExe"
run_ok compile-builtin "$compiler" "$builtinSuite" --main Suite::run --emit-exe "$builtinExe"
run_ok run-builtin "$builtinExe"
[ "$(out_of run-builtin)" = "builtin stdlib suite OK" ] || die "builtin unexpected output: $(out_of run-builtin)"
echo "ok: builtin suite"
must_not_compile builtinbad "$root/tests/e2e/builtinbad.aegis" --emit-obj "$tmp/builtinbad.o"

# --- S6.2: zero-copy string views (substring/trim/split borrow parent bytes) ---
viewSuite="$root/tests/e2e/view_suite.aegis"
viewExe="$tmp/view"
rm -f "$viewExe"
run_ok compile-view "$compiler" "$viewSuite" --main Suite::run --emit-exe "$viewExe"
run_ok run-view "$viewExe"
viewOut="$(out_of run-view)"
echo "$viewOut" | grep -q "view suite OK" || die "view suite missing OK banner: $viewOut"
echo "$viewOut" | grep -q "^answer$" || die "view suite missing printed view: $viewOut"
echo "ok: view suite"

# --- S7: UTF-8 aware string methods ---
utf8Suite="$root/tests/e2e/utf8_suite.aegis"
utf8Exe="$tmp/utf8"
rm -f "$utf8Exe"
run_ok compile-utf8 "$compiler" "$utf8Suite" --main Suite::run --emit-exe "$utf8Exe"
run_ok run-utf8 "$utf8Exe"
[ "$(out_of run-utf8)" = "utf8 suite OK" ] || die "utf8 unexpected output: $(out_of run-utf8)"
echo "ok: utf8 suite"

# --- L4a generic methods: type args in the method name, monomorphized clones ---
gmSuite="$root/tests/e2e/generic_method_suite.aegis"
gmExe="$tmp/genericmethod"
rm -f "$gmExe"
run_ok compile-genericmethod "$compiler" "$gmSuite" --main Suite::run --emit-exe "$gmExe"
run_ok run-genericmethod "$gmExe"
[ "$(out_of run-genericmethod)" = "generic methods suite OK" ] || die "genericmethod unexpected output: $(out_of run-genericmethod)"
echo "ok: generic methods suite"
must_not_compile genericmethodbad "$root/tests/e2e/generic_methodbad.aegis" --emit-obj "$tmp/genericmethodbad.o"

stackStdlib="$root/stdlib/stack.aegis"
run_ok compile-stackstd "$compiler" "$stackStdlib" --emit-obj "$tmp/stack_std.o"
cat "$stackStdlib" "$root/tests/e2e/stack_suite.aegis" >"$tmp/stack_combined.aegis"
stackExe="$tmp/stack"
rm -f "$stackExe"
run_ok compile-stack "$compiler" "$tmp/stack_combined.aegis" --main Suite::run --emit-exe "$stackExe"
run_ok run-stack "$stackExe"
[ "$(out_of run-stack)" = "stack stdlib suite OK" ] || die "stack unexpected output: $(out_of run-stack)"
echo "ok: stack suite"

must_not_compile strutilsbad "$root/tests/e2e/strutilsbad.aegis" --emit-obj "$tmp/strutilsbad.o"
must_not_compile listpopbad "$root/tests/e2e/listpopbad.aegis" --emit-obj "$tmp/listpopbad.o"

# --- L3d collections: Set (Map-backed), Queue (List-backed), Deque (two-stack) ---

for coll in set queue deque; do
    collStdlib="$root/stdlib/$coll.aegis"
    run_ok "compile-${coll}std" "$compiler" "$collStdlib" --emit-obj "$tmp/${coll}_std.o"
    cat "$collStdlib" "$root/tests/e2e/${coll}_suite.aegis" >"$tmp/${coll}_combined.aegis"
    collExe="$tmp/$coll"
    rm -f "$collExe"
    run_ok "compile-$coll" "$compiler" "$tmp/${coll}_combined.aegis" --main Suite::run --emit-exe "$collExe"
    run_ok "run-$coll" "$collExe"
    [ "$(out_of run-$coll)" = "$coll stdlib suite OK" ] || die "$coll unexpected output: $(out_of run-$coll)"
    echo "ok: $coll suite"
done

must_not_compile mapremovebad "$root/tests/e2e/mapremovebad.aegis" --emit-obj "$tmp/mapremovebad.o"

# --- L3e traits: named method sets with contract specs, static dispatch ---

traitSuite="$root/tests/e2e/trait_suite.aegis"
traitExe="$tmp/trait"
rm -f "$traitExe"
run_ok compile-trait "$compiler" "$traitSuite" --main Suite::run --emit-exe "$traitExe"
run_ok run-trait "$traitExe"
[ "$(out_of run-trait)" = "trait suite OK" ] || die "trait unexpected output: $(out_of run-trait)"
echo "ok: trait suite"

must_not_compile traitbad "$root/tests/e2e/traitbad.aegis" --emit-obj "$tmp/traitbad.o"

# --- L3c string interpolation: first-class {expr} holes in string literals ---

interpSuite="$root/tests/e2e/interp_suite.aegis"
interpExe="$tmp/interp"
rm -f "$interpExe"
run_ok compile-interp "$compiler" "$interpSuite" --main Suite::run --emit-exe "$interpExe"
run_ok run-interp "$interpExe"
[ "$(out_of run-interp)" = "interp suite OK" ] || die "interp unexpected output: $(out_of run-interp)"
echo "ok: interp suite"
must_not_compile interpbad "$root/tests/e2e/interpbad.aegis" --emit-obj "$tmp/interpbad.o"

# --- L3 gate: map/filter/reduce pipeline through stdlib collections ---

pipelineSrc="$tmp/pipeline_combo.aegis"
cat "$root/stdlib/set.aegis" "$root/stdlib/queue.aegis" "$root/stdlib/stack.aegis" \
    "$root/tests/e2e/pipeline_suite.aegis" >"$pipelineSrc"
pipelineExe="$tmp/pipeline"
rm -f "$pipelineExe"
run_ok compile-pipeline "$compiler" "$pipelineSrc" --main Suite::run --emit-exe "$pipelineExe"
run_ok run-pipeline "$pipelineExe"
[ "$(out_of run-pipeline)" = "pipeline suite OK" ] || die "pipeline unexpected output: $(out_of run-pipeline)"
echo "ok: pipeline suite"

# --- L4 generics: user-defined generic structs with monomorphization ---

genericExe="$tmp/generic"
rm -f "$genericExe"
run_ok compile-generic "$compiler" "$root/tests/e2e/generic_suite.aegis" --main Suite::run --emit-exe "$genericExe"
run_ok run-generic "$genericExe"
[ "$(out_of run-generic)" = "generics suite OK" ] || die "generic unexpected output: $(out_of run-generic)"
echo "ok: generics suite"

must_not_compile genericbad "$root/tests/e2e/genericbad.aegis" --emit-obj "$tmp/genericbad.o"
must_not_compile generic_implbad "$root/tests/e2e/generic_implbad.aegis" --emit-obj "$tmp/generic_implbad.o"

nestedExe="$tmp/nested"
rm -f "$nestedExe"
run_ok compile-nested "$compiler" "$root/tests/e2e/nested_generics.aegis" --main Suite::run --emit-exe "$nestedExe"
run_ok run-nested "$nestedExe"
[ "$(out_of run-nested)" = "nested generics OK" ] || die "nested unexpected output: $(out_of run-nested)"
echo "ok: nested generics"

# --- L4b modules: multi-file compilation ---

modulesExe="$tmp/modules"
rm -f "$modulesExe"
run_ok compile-modules "$compiler" "$root/tests/e2e/modules/lib.aegis" "$root/tests/e2e/modules/main.aegis" \
    --main MainSuite::run --emit-exe "$modulesExe"
run_ok run-modules "$modulesExe"
[ "$(out_of run-modules)" = "modules suite OK" ] || die "modules unexpected output: $(out_of run-modules)"
echo "ok: modules suite"

# --- L4b visibility: pub struct/fields/methods across modules ---

visExe="$tmp/visibility"
rm -f "$visExe"
run_ok compile-vis "$compiler" "$root/tests/e2e/visibility.aegis" --main VisApp::run --emit-exe "$visExe"
run_ok run-vis "$visExe"
[ "$(out_of run-vis)" = "visibility suite OK" ] || die "visibility unexpected output: $(out_of run-vis)"
echo "ok: visibility suite"

must_not_compile visbad-struct "$root/tests/e2e/visibilitybad.aegis" --emit-obj "$tmp/visbad1.o"
must_not_compile visbad-field "$root/tests/e2e/visbad_field.aegis" --emit-obj "$tmp/visbad2.o"

# --- L4 archive linking: --emit-archive + archive/object link mode ---

archiveLib="$tmp/archive_suite.a"
archiveExe="$tmp/archive_suite"
archiveObj="$tmp/archive_suite.o"
archiveObjExe="$tmp/archive_suite_obj"
rm -f "$archiveLib" "$archiveExe" "$archiveObj" "$archiveObjExe"

run_ok compile-archive "$compiler" "$root/tests/e2e/archive_suite.aegis" \
    --main ArchiveSuite::run --emit-archive "$archiveLib"
[ -f "$archiveLib" ] || die "archive not produced: $archiveLib"
run_ok link-archive "$compiler" "$archiveLib" --emit-exe "$archiveExe"
run_ok run-archive "$archiveExe"
[ "$(out_of run-archive)" = "archive suite OK" ] || die "archive unexpected output: $(out_of run-archive)"
echo "ok: archive suite"

run_ok compile-archive-obj "$compiler" "$root/tests/e2e/archive_suite.aegis" \
    --main ArchiveSuite::run --emit-obj "$archiveObj"
run_ok link-obj "$compiler" "$archiveObj" --emit-exe "$archiveObjExe"
run_ok run-archive-obj "$archiveObjExe"
[ "$(out_of run-archive-obj)" = "archive suite OK" ] || die "archive-obj unexpected output: $(out_of run-archive-obj)"
echo "ok: object link"

if "$compiler" "$root/tests/e2e/archive_suite.aegis" "$archiveObj" --emit-obj "$tmp/mixed.o" >/dev/null 2>&1; then
    die "mixing .aegis with object inputs without --emit-exe must be rejected"
fi
echo "ok: mixed-input rejected"

# --- L4c FFI: extern "C" function declarations ---

"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/extern_test.c" -o "$tmp/extern_test.o"
run_ok compile-extern "$compiler" "$root/tests/e2e/extern_suite.aegis" --emit-obj "$tmp/extern_suite.o"
"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/extern_main.c" -o "$tmp/extern_main.o"
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/runtime.o" "$tmp/extern_test.o" "$tmp/extern_suite.o" "$tmp/extern_main.o" \
    -o "$tmp/extern_suite"
run_ok run-extern "$tmp/extern_suite"
[ "$(out_of run-extern)" = "extern suite OK" ] || die "extern unexpected output: $(out_of run-extern)"
echo "ok: extern suite"

# I7: one command links aegis sources + C sources into an executable
run_ok compile-extern-single "$compiler" "$root/tests/e2e/extern_suite.aegis" \
    "$root/tests/e2e/extern_test.c" --main Suite::run --emit-exe "$tmp/extern_single"
run_ok run-extern-single "$tmp/extern_single"
[ "$(out_of run-extern-single)" = "extern suite OK" ] || die "extern-single unexpected output: $(out_of run-extern-single)"
echo "ok: single-command extern link"

# I7: one command links aegis sources + an object file
run_ok compile-extern-mixobj "$compiler" "$root/tests/e2e/extern_suite.aegis" \
    "$tmp/extern_test.o" --main Suite::run --emit-exe "$tmp/extern_mixobj"
run_ok run-extern-mixobj "$tmp/extern_mixobj"
[ "$(out_of run-extern-mixobj)" = "extern suite OK" ] || die "extern-mixobj unexpected output: $(out_of run-extern-mixobj)"
echo "ok: mixed source + object link"

# I2: opaque handles - a C pointer Aegis never dereferences, checked for null
# and compared for identity
run_ok compile-handle "$compiler" "$root/tests/e2e/handle_suite.aegis" \
    "$root/tests/e2e/handle_test.c" --main Suite::run --emit-exe "$tmp/handle_suite"
run_ok run-handle "$tmp/handle_suite"
[ "$(out_of run-handle)" = "ok: live handle is not null
ok: null handle
handle suite OK" ] || die "handle-suite unexpected output: $(out_of run-handle)"
echo "ok: opaque handle round trip"

# a handle is opaque: no field read through it
must_not_compile handlebad "$root/tests/e2e/handlebad.aegis" --emit-obj "$tmp/handlebad.o"

# I3: out params - `out name: T` is `T*`; the compiler allocates a slot,
# passes its address, and binds the callee's write as a fresh local
run_ok compile-out "$compiler" "$root/tests/e2e/out_suite.aegis" \
    "$root/tests/e2e/out_host.c" --main Suite::run --emit-exe "$tmp/out_suite"
run_ok run-out "$tmp/out_suite"
[ "$(out_of run-out)" = "ok: out Str write-back is boom
out suite OK" ] || die "out-suite unexpected output: $(out_of run-out)"
echo "ok: out params round trip"

# an out param cannot be filled by an ordinary value
must_not_compile outbad "$root/tests/e2e/outbad.aegis" --emit-obj "$tmp/outbad.o"

# I4: C-string marshaling - `-> Str` extern returns and out-Str readbacks are
# snapshotted into owned Aegis Strings (NULL C strings read back as ""), and
# aegis_str_cstr (the declared intrinsic) snapshots an Aegis Str
run_ok compile-cstr "$compiler" "$root/tests/e2e/cstr_suite.aegis" \
    "$root/tests/e2e/cstr_host.c" --main Suite::run --emit-exe "$tmp/cstr_suite"
run_ok run-cstr "$tmp/cstr_suite"
[ "$(out_of run-cstr)" = "cstr suite OK" ] || die "cstr-suite unexpected output: $(out_of run-cstr)"
echo "ok: cstr marshaling round trip"

# I5: C callbacks - an extern fn may take a C function pointer; Aegis closures
# marshal to a generated C-ABI thunk (aegis.cb.N) whose registry keeps captured
# env blocks alive across (and after) the C call
run_ok compile-cb "$compiler" "$root/tests/e2e/cb_suite.aegis" \
    "$root/tests/e2e/cb_host.c" --main Suite::run --emit-exe "$tmp/cb_suite"
run_ok run-cb "$tmp/cb_suite"
[ "$(out_of run-cb)" = "cb suite OK" ] || die "cb-suite unexpected output: $(out_of run-cb)"
echo "ok: C callbacks (captures outlive the C call)"
must_not_compile cbbad "$root/tests/e2e/cbbad.aegis" --emit-obj "$tmp/cbbad.o"
must_not_compile cbbad2 "$root/tests/e2e/cbbad2.aegis" --emit-obj "$tmp/cbbad2.o"
must_not_compile cbbad3 "$root/tests/e2e/cbbad3.aegis" --emit-obj "$tmp/cbbad3.o"

# I6: extern structs - C-layout structs cross the boundary by value as params,
# by pointer through `out name`, and (I9) by value as a return; fields
# read/write as Aegis data.
run_ok compile-cstruct "$compiler" "$root/tests/e2e/struct_abi.aegis" \
    "$root/tests/e2e/struct_host.c" --main Suite::run --emit-exe "$tmp/struct_abi"
run_ok run-cstruct "$tmp/struct_abi"
[ "$(out_of run-cstruct)" = "extern struct suite OK" ] || die "struct_abi unexpected output: $(out_of run-cstruct)"
must_not_compile structbad "$root/tests/e2e/structbad.aegis" --emit-obj "$tmp/structbad.o"
must_not_compile structbad2 "$root/tests/e2e/structbad2.aegis" --emit-obj "$tmp/structbad2.o"
must_not_compile structbad3 "$root/tests/e2e/structbad3.aegis" --emit-obj "$tmp/structbad3.o"
must_not_compile structbad4 "$root/tests/e2e/structbad4.aegis" --emit-obj "$tmp/structbad4.o"

# I7: -L/-l resolve a static archive at the final link
libhelper="$tmp/libhelper.a"
"$AR" rcs "$libhelper" "$tmp/extern_test.o"
run_ok compile-extern-arch "$compiler" "$root/tests/e2e/extern_suite.aegis" \
    --main Suite::run -L "$tmp" -l helper --emit-exe "$tmp/extern_arch"
run_ok run-extern-arch "$tmp/extern_arch"
[ "$(out_of run-extern-arch)" = "extern suite OK" ] || die "extern-arch unexpected output: $(out_of run-extern-arch)"
echo "ok: -L/-l archive link"

# I7: AEGIS_LIBRARY_PATH supplies -L dirs for -l at the final link
run_ok compile-extern-env env AEGIS_LIBRARY_PATH="$tmp" "$compiler" "$root/tests/e2e/extern_suite.aegis" \
    --main Suite::run -l helper --emit-exe "$tmp/extern_env"
run_ok run-extern-env "$tmp/extern_env"
[ "$(out_of run-extern-env)" = "extern suite OK" ] || die "extern-env unexpected output: $(out_of run-extern-env)"
echo "ok: AEGIS_LIBRARY_PATH link"

# --- I8 export fn + C library emission: --emit-lib / --emit-dylib ---

"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/export_lib_host.c" -o "$tmp/export_host.o"

# (a) --emit-lib writes a static archive holding the Aegis object
run_ok compile-export-lib "$compiler" "$root/tests/e2e/export_lib.aegis" \
    --emit-lib "$tmp/libexport.a"
[ -f "$tmp/libexport.a" ] || die "--emit-lib did not write $tmp/libexport.a"

# (b) a C host links the static lib (it supplies main + runtime) and calls the exports
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/export_host.o" "$tmp/libexport.a" \
    "$tmp/extern_test.o" "$tmp/runtime.o" -o "$tmp/export_static"
run_ok run-export-static "$tmp/export_static"
[ "$(out_of run-export-static)" = "export lib OK" ] || die "export-static unexpected output: $(out_of run-export-static)"
echo "ok: --emit-lib host call-through"

# (c) --emit-dylib links runtime.c in and writes a shared library
run_ok compile-export-dylib "$compiler" "$root/tests/e2e/export_lib.aegis" \
    "$root/tests/e2e/extern_test.c" --emit-dylib "$tmp/libexport.so"
[ -f "$tmp/libexport.so" ] || die "--emit-dylib did not write $tmp/libexport.so"

# (d) a C host links the shared library and calls through it at load time
"$CLANG" --target="$TRIPLE" -fuse-ld=lld -lm "$tmp/export_host.o" -L"$tmp" -lexport \
    -Wl,-rpath,"$tmp" -o "$tmp/export_dylib"
run_ok run-export-dylib "$tmp/export_dylib"
[ "$(out_of run-export-dylib)" = "export lib OK" ] || die "export-dylib unexpected output: $(out_of run-export-dylib)"
echo "ok: --emit-dylib host call-through"

# (e) negative: a non-scalar export param must NOT compile
must_not_compile exportbad "$compiler" "$root/tests/e2e/exportbad.aegis" \
    --emit-lib "$tmp/exportbad.a"

# --- I1 widths: sized ints/floats + exact FFI boundary (uint32_t) ---

"$CLANG" --target="$TRIPLE" -c "$root/tests/e2e/width_test.c" -o "$tmp/width_test.o"
run_ok compile-width "$compiler" "$root/tests/e2e/width_suite.aegis" --main WidthSuite::run --emit-obj "$tmp/width_suite.o"
run_ok link-width "$compiler" "$tmp/width_suite.o" "$tmp/width_test.o" --emit-exe "$tmp/width_suite"
run_ok run-width "$tmp/width_suite"
[ "$(out_of run-width)" = "width suite OK" ] || die "width unexpected output: $(out_of run-width)"
echo "ok: width suite (sized ints + uint32_t FFI)"

must_not_compile widthbad "$root/tests/e2e/widthbad.aegis" --emit-obj "$tmp/widthbad.o"
echo "ok: widthbad rejected (i32 + i16)"

# --- L6b bitwise operators: & | ^ ~ << >> with C/Rust precedence ---

bwExe="$tmp/bitwise"
rm -f "$bwExe"
run_ok compile-bitwise "$compiler" "$root/tests/e2e/bitwise_suite.aegis" --main Suite::run --emit-exe "$bwExe"
run_ok run-bitwise "$bwExe"
[ "$(out_of run-bitwise)" = "bitwise suite OK" ] || die "bitwise unexpected output: $(out_of run-bitwise)"
echo "ok: bitwise suite (& | ^ ~ << >> + compound assigns)"

must_not_compile bitwisebad "$root/tests/e2e/bitwise_bad.aegis" --emit-obj "$tmp/bitwisebad.o"
echo "ok: bitwisebad rejected (f32 & f32)"

# --- M5 stdlib net + http: loopback TCP and a minimal HTTP/1.1 exchange ---

netFile="$root/stdlib/net.aegis"
httpFile="$root/stdlib/http.aegis"
encodingFile="$root/stdlib/encoding.aegis"
strbufFile="$root/stdlib/strbuf.aegis"
pathFile="$root/stdlib/path.aegis"
cliFile="$root/stdlib/cli.aegis"

# (a) both modules compile standalone (with net)
run_ok compile-net "$compiler" "$netFile" --emit-obj "$tmp/net_std.o"
run_ok compile-http-withnet "$compiler" "$strbufFile" "$netFile" "$httpFile" --emit-obj "$tmp/http_std.o"

# (b) end-to-end
httpExe="$tmp/http_smoke"
rm -f "$httpExe"
run_ok compile-http-smoke "$compiler" "$strbufFile" "$netFile" "$httpFile" "$root/tests/e2e/http_smoke.aegis" --main Suite::run --emit-exe "$httpExe"
run_ok run-http-smoke "$httpExe"
[ "$(out_of run-http-smoke)" = "http smoke OK" ] || die "http_smoke unexpected output: $(out_of run-http-smoke)"

# (c) server suite: routing, keep-alive, static file, SSE (H-Kit gate)
httpServerExe="$tmp/http_server_suite"
rm -f "$httpServerExe"
run_ok compile-http-server "$compiler" "$strbufFile" "$root/stdlib/os.aegis" "$netFile" "$httpFile" "$root/tests/e2e/http_server_suite.aegis" --main Suite::run --emit-exe "$httpServerExe"
run_ok run-http-server "$httpServerExe"
[ "$(out_of run-http-server)" = "http server suite OK" ] || die "http_server_suite unexpected output: $(out_of run-http-server)"
echo "ok: http smoke (bind 0 + backlog connect + serve_one)"

# http client maturity suite
httpClientExe=$tmp/http_client
rm -f "$httpClientExe"
run_ok compile-http-client "$compiler" "$strbufFile" "$netFile" "$httpFile" "$root/tests/e2e/http_client_suite.aegis" --main Suite::run --emit-exe "$httpClientExe"
run_ok run-http-client "$httpClientExe"
[ "$(out_of run-http-client | tail -n1)" = "http client OK" ] || die "http_client unexpected output: $(out_of run-http-client)"
echo "ok: http client maturity suite"

# ws client suite
wsClientExe=$tmp/ws_client
rm -f "$wsClientExe"
run_ok compile-ws-client "$compiler" "$strbufFile" "$netFile" "$encodingFile" "$httpFile" "$root/stdlib/ws.aegis" "$root/tests/e2e/ws_client_suite.aegis" --main Suite::run --emit-exe "$wsClientExe"
run_ok run-ws-client "$wsClientExe"
[ "$(out_of run-ws-client | tail -n1)" = "ws client OK" ] || die "ws_client unexpected output: $(out_of run-ws-client)"
echo "ok: ws client suite"

# async io suite
asyncIoExe=$tmp/async_io
rm -f "$asyncIoExe"
run_ok compile-async-io "$compiler" "$netFile" "$root/tests/e2e/async_io_suite.aegis" --main Suite::run --emit-exe "$asyncIoExe"
run_ok run-async-io "$asyncIoExe"
echo "ok: async io suite"

# channel suite
channelExe=$tmp/channel
rm -f "$channelExe"
run_ok compile-channel "$compiler" "$strbufFile" "$root/stdlib/channel.aegis" "$root/stdlib/shared.aegis" "$root/tests/e2e/channel_suite.aegis" --main Suite::run --emit-exe "$channelExe"
run_ok run-channel "$channelExe"
[ "$(out_of run-channel | tail -n1)" = "channel OK" ] || die "channel unexpected output: $(out_of run-channel)"
echo "ok: channel suite"

# shared suite
sharedExe=$tmp/shared
rm -f "$sharedExe"
run_ok compile-shared "$compiler" "$strbufFile" "$root/stdlib/channel.aegis" "$root/stdlib/shared.aegis" "$root/tests/e2e/shared_suite.aegis" --main Suite::run --emit-exe "$sharedExe"
run_ok run-shared "$sharedExe"
[ "$(out_of run-shared | tail -n1)" = "shared OK" ] || die "shared unexpected output: $(out_of run-shared)"
echo "ok: shared suite"

# W3.3: MT5 - plain mutable state rejected only in threaded builds;
# shared-wrapper captures are accepted under --threads.
must_not_compile threadbad "$root/tests/e2e/threadbad.aegis" --threads 2 --emit-obj "$tmp/threadbad.o"
run_ok compile-threadbad-default "$compiler" "$root/tests/e2e/threadbad.aegis" --emit-obj "$tmp/threadbad_default.o"
threadokExe=$tmp/threadok
rm -f "$threadokExe"
run_ok compile-threadok "$compiler" "$strbufFile" "$root/stdlib/channel.aegis" "$root/stdlib/shared.aegis" "$root/tests/e2e/threadok.aegis" --threads 2 --main App::main --emit-exe "$threadokExe"
run_ok run-threadok "$threadokExe"
[ "$(out_of run-threadok | tail -n1)" = "threadok OK" ] || die "threadok unexpected output: $(out_of run-threadok)"
echo "ok: threaded shared capture (MT5)"

# W3.4: threaded stress (multi-producer lost-update detectors, bounded waits)
stressExe=$tmp/thread_stress
rm -f "$stressExe"
run_ok compile-tstress "$compiler" "$strbufFile" "$root/stdlib/channel.aegis" "$root/stdlib/shared.aegis" "$root/tests/e2e/thread_stress.aegis" --main Suite::run --emit-exe "$stressExe"
run_ok run-tstress "$stressExe"
[ "$(out_of run-tstress | tail -n1)" = "thread stress OK" ] || die "thread_stress unexpected output: $(out_of run-tstress)"
echo "ok: thread stress"

# W3.4: thread_spawn closure-lifetime stress (also in the leak gates)
stExe=$tmp/stress_thread
rm -f "$stExe"
run_ok compile-stress "$compiler" "$root/tests/e2e/stress_thread.aegis" --main App::main --emit-exe "$stExe"
run_ok run-stress "$stExe"
[ "$(out_of run-stress | tail -n1)" = "stress ok" ] || die "stress_thread unexpected output: $(out_of run-stress)"
echo "ok: stress_thread suite"


# ipv6 suite
ipv6Exe=$tmp/ipv6
rm -f "$ipv6Exe"
run_ok compile-ipv6 "$compiler" "$netFile" "$root/tests/e2e/ipv6_suite.aegis" --main Suite::run --emit-exe "$ipv6Exe"
run_ok run-ipv6 "$ipv6Exe"
[ "$(out_of run-ipv6 | tail -n1)" = "ipv6 OK" ] || die "ipv6 unexpected output: $(out_of run-ipv6)"
echo "ok: ipv6 suite"

# pool suite
poolExe=$tmp/pool
rm -f "$poolExe"
run_ok compile-pool "$compiler" "$netFile" "$root/tests/e2e/pool_suite.aegis" --main Suite::run --emit-exe "$poolExe"
run_ok run-pool "$poolExe"
[ "$(out_of run-pool | tail -n1)" = "pool OK" ] || die "pool unexpected output: $(out_of run-pool)"
echo "ok: pool suite"




# (c) negative: wrong handler type
must_not_compile httpbad "$netFile" "$httpFile" "$root/tests/e2e/httpbad.aegis" --emit-obj "$tmp/httpbad.o"
echo "ok: httpbad rejected (handler type)"

# --- TLS (Phase F): ephemeral TLS listener, wrong-root rejection, verified GET ---

tlsDir="$root/tests/e2e/tls"
tlsServerExe="$tmp/tls_server"
tlsClientExe="$tmp/tls_client"
rm -f "$tlsServerExe" "$tlsClientExe"
run_ok compile-tls-server "$compiler" "$strbufFile" "$netFile" "$httpFile" "$root/tests/e2e/tls_server.aegis" --main Suite::run --emit-exe "$tlsServerExe"
run_ok compile-tls-client "$compiler" "$strbufFile" "$netFile" "$httpFile" "$root/tests/e2e/tls_client.aegis" --main Suite::run --emit-exe "$tlsClientExe"

tlsScratch="$tmp/tls_scratch"
rm -rf "$tlsScratch"
mkdir -p "$tlsScratch"
tlsPortFile="$tlsScratch/port.txt"
tlsOut="$tlsScratch/server.out"
tlsErr="$tlsScratch/server.err"
rm -f "$tlsPortFile" "$tlsOut" "$tlsErr"

"$tlsServerExe" "$tlsPortFile" "$tlsDir/localhost.pem" "$tlsDir/localhost-key.pem" >"$tlsOut" 2>"$tlsErr" &
tlsServerPid=$!
for i in $(seq 1 100); do
    [ -f "$tlsPortFile" ] && break
    sleep 0.1
done
if [ ! -f "$tlsPortFile" ]; then
    kill "$tlsServerPid" 2>/dev/null || true
    wait "$tlsServerPid" 2>/dev/null || true
    echo "tls_server did not publish a port"
    cat "$tlsOut" "$tlsErr" 2>/dev/null
    exit 1
fi

"$tlsClientExe" "$tlsPortFile" "$tlsDir/localhost-ca.pem" "$tlsDir/other-ca.pem" >"$tlsScratch/client.out" 2>&1
tlsClientCode=$?
tlsClientOut="$(cat "$tlsScratch/client.out")"
if [ "$tlsClientCode" -ne 0 ] || [ "$tlsClientOut" != "tls client OK" ]; then
    kill "$tlsServerPid" 2>/dev/null || true
    wait "$tlsServerPid" 2>/dev/null || true
    die "tls client failed (code=$tlsClientCode): $tlsClientOut"
fi
wait "$tlsServerPid" 2>/dev/null
tlsServerCode=$?
tlsServerOut="$(cat "$tlsOut")"
if [ "$tlsServerCode" -ne 0 ] || [ "$tlsServerOut" != "tls server OK" ]; then
    die "tls server failed (code=$tlsServerCode): $tlsServerOut"
fi
echo "ok: tls (verified HTTPS + wrong-root rejection)"

# --- L8 stdlib os: environment, filesystem, metadata, process execution ---

osFile="$root/stdlib/os.aegis"
platformFile="$root/stdlib/platform.aegis"

# (a) the os module compiles standalone
run_ok compile-os "$compiler" "$osFile" --emit-obj "$tmp/os_std.o"

# (b) os + its self-test suite run green against a scratch directory
osExe="$tmp/os_suite"
osScratch="$tmp/os_scratch"
rm -f "$osExe"
rm -rf "$osScratch"
run_ok compile-os-suite "$compiler" "$osFile" "$root/tests/e2e/os_suite.aegis" --main Suite::run --emit-exe "$osExe"
run_ok run-os-suite "$osExe" "$osScratch"
[ "$(out_of run-os-suite)" = "os suite OK" ] || die "os_suite unexpected output: $(out_of run-os-suite)"

# (c) negative: an Int path argument
must_not_compile osbad "$osFile" "$root/tests/e2e/osbad.aegis" --emit-obj "$tmp/osbad.o"

# (d) the shipped example runs green
osDemoExe="$tmp/os_demo"
osDemoScratch="$tmp/os_demo_scratch"
rm -f "$osDemoExe"
rm -rf "$osDemoScratch"
run_ok compile-os-demo "$compiler" "$osFile" "$root/examples/os_demo.aegis" --main Demo::main --emit-exe "$osDemoExe"
run_ok run-os-demo "$osDemoExe" "$osDemoScratch"
need_output_contains run-os-demo "os demo ok"
echo "ok: os suite + osbad rejected (mkdir arg type) + os_demo example"

# --- L5a timers: scheduled events with 'after' keyword ---

timerExe="$tmp/timer"
rm -f "$timerExe"
run_ok compile-timer "$compiler" "$root/tests/e2e/timer_suite.aegis" --main Timer::start --emit-exe "$timerExe"
run_ok run-timer "$timerExe"
need_output_contains run-timer "timer suite OK"

# --- L5b actors: spawn, message events via send, on captures self ---

actorExe="$tmp/actor"
rm -f "$actorExe"
run_ok compile-actor "$compiler" "$root/tests/e2e/actor_suite.aegis" --main Harness::run --emit-exe "$actorExe"
run_ok run-actor "$actorExe"
actor="$(out_of run-actor | paste -sd, -)"
if [ "$actor" != "spawned false,counter 0 + 1,counter 1 + 2,counter 10 + 3,actor suite OK" ]; then
    die "actor unexpected output: $actor"
fi
echo "ok: actor suite"

must_not_compile bad-actor "$root/tests/e2e/bad_actor_message.aegis" --emit-obj "$tmp/badactor.o"

# --- L6a multi-line literals: newlines inside struct/list/map literals ---

mlExe="$tmp/multiline_lit"
rm -f "$mlExe"
run_ok compile-multiline-lits "$compiler" "$root/tests/e2e/multiline_lit_suite.aegis" --main Suite::run --emit-exe "$mlExe"
run_ok run-multiline-lits "$mlExe"
[ "$(out_of run-multiline-lits)" = "multi-line literals OK" ] || die "multiline_lit unexpected output: $(out_of run-multiline-lits)"
echo "ok: multi-line literals"

# --- L6 format specifiers: {expr:spec} in interpolation + Float.format/Int.pad ---

fmtExe="$tmp/fmt"
rm -f "$fmtExe"
run_ok compile-fmt "$compiler" "$root/tests/e2e/fmt_suite.aegis" --main Suite::run --emit-exe "$fmtExe"
run_ok run-fmt "$fmtExe"
[ "$(out_of run-fmt)" = "format specifiers OK" ] || die "fmt unexpected output: $(out_of run-fmt)"
must_not_compile fmtbad "$root/tests/e2e/fmtbad.aegis" --emit-obj "$tmp/fmtbad.o"
echo "ok: format specifiers"

# --- L6 power operator: ** desugars to .pow() ---
# Int ** needs the stdlib's impl Int pow, so mathstr.aegis is spliced first

powerExe="$tmp/power"
rm -f "$powerExe"
cat "$root/stdlib/mathstr.aegis" "$root/tests/e2e/power_suite.aegis" >"$tmp/power_combined.aegis"
run_ok compile-power "$compiler" "$tmp/power_combined.aegis" --main Suite::run --emit-exe "$powerExe"
run_ok run-power "$powerExe"
[ "$(out_of run-power)" = "power operator OK" ] || die "power unexpected output: $(out_of run-power)"
echo "ok: power operator"

# --- L6 main returning Result[Empty, E]: ok -> 0, err(n) -> n ---

mrExe="$tmp/main_result"
rm -f "$mrExe"
cat "$root/stdlib/mathstr.aegis" "$root/tests/e2e/main_result_suite.aegis" >"$tmp/main_result_combined.aegis"
run_ok compile-main-result "$compiler" "$tmp/main_result_combined.aegis" --emit-exe "$mrExe"
run_ok run-main-result-ok "$mrExe" "0"
[ "$(out_of run-main-result-ok)" = "main result OK" ] || die "main_result ok path unexpected output: $(out_of run-main-result-ok)"
set +e
"$mrExe" "42" >/dev/null 2>&1
code=$?
set -e
[ "$code" -eq 42 ] || die "main_result err(42) must exit 42, got $code"
echo "ok: main result exit codes"

# --- L8 map iteration: loop (k, v) in map ---

plExe="$tmp/pair_loop"
rm -f "$plExe"
run_ok compile-pair-loop "$compiler" "$root/tests/e2e/pair_loop_suite.aegis" --main Suite::run --emit-exe "$plExe"
run_ok run-pair-loop "$plExe"
[ "$(out_of run-pair-loop)" = "pair loop OK" ] || die "pair_loop unexpected output: $(out_of run-pair-loop)"
echo "ok: map pair iteration"

# --- L8 map/zip/enumerate pair iteration views ---

ezExe="$tmp/enumerate_zip"
rm -f "$ezExe"
run_ok compile-enumerate-zip "$compiler" "$root/tests/e2e/enumerate_zip_suite.aegis" --main Suite::run --emit-exe "$ezExe"
run_ok run-enumerate-zip "$ezExe"
[ "$(out_of run-enumerate-zip)" = "enumerate/zip OK" ] || die "enumerate_zip unexpected output: $(out_of run-enumerate-zip)"
echo "ok: enumerate/zip pair views"

# --- L8 container-capturing closures ---

capExe="$tmp/capture"
rm -f "$capExe"
run_ok compile-capture "$compiler" "$root/tests/e2e/capture_suite.aegis" --main Suite::run --emit-exe "$capExe"
run_ok run-capture "$capExe"
[ "$(out_of run-capture)" = "capture closures OK" ] || die "capture unexpected output: $(out_of run-capture)"
echo "ok: container-capturing closures"

# --- L8 nested closures ---

ncExe="$tmp/nested_closure"
rm -f "$ncExe"
run_ok compile-nested-closure "$compiler" "$root/tests/e2e/nested_closure_suite.aegis" --main Suite::run --emit-exe "$ncExe"
run_ok run-nested-closure "$ncExe"
[ "$(out_of run-nested-closure)" = "nested closures OK" ] || die "nested_closure unexpected output: $(out_of run-nested-closure)"
must_not_compile nestedbad "$root/tests/e2e/nestedbad.aegis" --emit-obj "$tmp/nestedbad.o"
echo "ok: nested closures"

# --- L3 capture extras: builtins/externs called in closures + closure capture ---

ceExe="$tmp/closure_extra"
rm -f "$ceExe"
run_ok compile-closure-extra "$compiler" "$root/tests/e2e/closure_extra_suite.aegis" --main Suite::run --emit-exe "$ceExe"
run_ok run-closure-extra "$ceExe"
[ "$(out_of run-closure-extra)" = "builtin 7
closure extra OK" ] || die "closure_extra unexpected output: $(out_of run-closure-extra)"
echo "ok: closure extras (builtins/externs/closure capture)"

# --- L8 user iteration protocol: loop item in x with next() -> Option[T] ---

iterExe="$tmp/iterator"
rm -f "$iterExe"
run_ok compile-iterator "$compiler" "$root/tests/e2e/iterator_suite.aegis" --main Suite::run --emit-exe "$iterExe"
run_ok run-iterator "$iterExe"
[ "$(out_of run-iterator)" = "iterator protocol OK" ] || die "iterator unexpected output: $(out_of run-iterator)"
must_not_compile iteratorbad "$root/tests/e2e/iteratorbad.aegis" --emit-obj "$tmp/iteratorbad.o"
echo "ok: user iterator protocol"

# --- L7 user sum types: enum construction + exhaustive match ---

enumExe="$tmp/enum"
rm -f "$enumExe"
run_ok compile-enum "$compiler" "$root/tests/e2e/enum_suite.aegis" --main Suite::run --emit-exe "$enumExe"
run_ok run-enum "$enumExe"
[ "$(out_of run-enum)" = "enum suite OK" ] || die "enum unexpected output: $(out_of run-enum)"
must_not_compile enumbad "$root/tests/e2e/enumbad.aegis" --emit-obj "$tmp/enumbad.o"
echo "ok: user sum types (enums)"

# --- L7b stdlib: JSON parse/stringify over container-slot enum values (stdlib/json.aegis) ---

run_ok compile-json-std "$compiler" "$root/stdlib/json.aegis" --emit-obj "$tmp/json_std.o"
cat "$root/stdlib/json.aegis" "$root/tests/e2e/json_suite.aegis" >"$tmp/json_combined.aegis"
jsonExe="$tmp/json"
rm -f "$jsonExe"
run_ok compile-json "$compiler" "$tmp/json_combined.aegis" --main Suite::run --emit-exe "$jsonExe"
run_ok run-json "$jsonExe"
[ "$(out_of run-json)" = "json stdlib suite OK" ] || die "json unexpected output: $(out_of run-json)"
echo "ok: JSON stdlib ok+bad"

# --- M7 format stdlib: CSV + fixed-width table (stdlib/csv.aegis, table.aegis) ---

for mod in csv table; do
    run_ok "compile-$mod-std" "$compiler" "$root/stdlib/$mod.aegis" --emit-obj "$tmp/${mod}_std.o"
    cat "$root/stdlib/$mod.aegis" "$root/tests/e2e/${mod}_suite.aegis" >"$tmp/${mod}_combined.aegis"
    modExe="$tmp/$mod"
    rm -f "$modExe"
    run_ok "compile-$mod" "$compiler" "$tmp/${mod}_combined.aegis" --main Suite::run --emit-exe "$modExe"
    run_ok "run-$mod" "$modExe"
    [ "$(out_of "run-$mod")" = "$mod stdlib suite OK" ] || die "$mod unexpected output: $(out_of "run-$mod")"
done
echo "ok: M7 format stdlib ok (csv+table)"

# --- W5.4 data binding: JsonCodec + CsvCodec round-trips (stdlib/json + csv) ---

bindExe="$tmp/bind_suite"
rm -f "$bindExe"
run_ok compile-bind "$compiler" "$root/stdlib/json.aegis" "$root/stdlib/csv.aegis" "$root/tests/e2e/bind_suite.aegis" --main Suite::run --emit-exe "$bindExe"
run_ok run-bind "$bindExe"
[ "$(out_of run-bind)" = "bind suite OK" ] || die "bind suite unexpected output: $(out_of run-bind)"
echo "ok: data binding ok"

# --- I7 SQLite milestone: FFI + vendored amalgamation, single --emit-exe ---

sqliteExe="$tmp/sqlite"
rm -f "$sqliteExe"
run_ok compile-sqlite "$compiler" "$root/tests/e2e/sqlite_suite.aegis" "$root/tests/e2e/vendor/sqlite3/sqlite_local.c" --main Suite::run --emit-exe "$sqliteExe"
run_ok run-sqlite "$sqliteExe"
[ "$(out_of run-sqlite)" = "sqlite suite OK" ] || die "sqlite unexpected output: $(out_of run-sqlite)"
echo "ok: SQLite milestone ok"

# --- W5.1 SQLite driver over the db facade (stdlib/db/db.aegis + stdlib/db/sqlite.aegis) ---

sqliteDriverExe="$tmp/sqlite_driver"
rm -f "$sqliteDriverExe"
run_ok compile-sqlite-driver "$compiler" "$root/stdlib/db/db.aegis" "$root/stdlib/db/sqlite.aegis" "$root/tests/e2e/sqlite_driver_suite.aegis" "$root/tests/e2e/vendor/sqlite3/sqlite_local.c" --main Suite::run --emit-exe "$sqliteDriverExe"
run_ok run-sqlite-driver "$sqliteDriverExe"
[ "$(out_of run-sqlite-driver)" = "sqlite driver suite OK" ] || die "sqlite driver unexpected output: $(out_of run-sqlite-driver)"
echo "ok: SQLite driver ok"

# --- W6.1 Process API: streaming child processes ---

processExe="$tmp/process_suite"
rm -f "$processExe"
run_ok compile-process "$compiler" "$root/tests/e2e/process_suite.aegis" --main Suite::run --emit-exe "$processExe"
run_ok run-process "$processExe"
[ "$(out_of run-process)" = "process suite OK" ] || die "process suite unexpected output: $(out_of run-process)"
echo "ok: Process API ok"

# --- L7 pattern depth: guards, range patterns, | alternatives with bindings ---

pdExe="$tmp/pattern_depth"
rm -f "$pdExe"
run_ok compile-pattern-depth "$compiler" "$root/tests/e2e/pattern_depth_suite.aegis" --main Suite::run --emit-exe "$pdExe"
run_ok run-pattern-depth "$pdExe"
[ "$(out_of run-pattern-depth)" = "pattern depth OK" ] || die "pattern_depth unexpected output: $(out_of run-pattern-depth)"
must_not_compile pattern_depthbad "$root/tests/e2e/pattern_depthbad.aegis" --emit-obj "$tmp/pattern_depthbad.o"
echo "ok: pattern depth (guards/ranges/alternatives)"

# --- L7 nested enum patterns: Outer::A(Inner::B(x)) payload matching ---

neExe="$tmp/nested_enum"
rm -f "$neExe"
run_ok compile-nested-enum "$compiler" "$root/tests/e2e/nested_enum_suite.aegis" --main Suite::run --emit-exe "$neExe"
run_ok run-nested-enum "$neExe"
[ "$(out_of run-nested-enum)" = "nested enum suite OK" ] || die "nested_enum unexpected output: $(out_of run-nested-enum)"
must_not_compile nested_enumbad "$root/tests/e2e/nested_enumbad.aegis" --emit-obj "$tmp/nested_enumbad.o"
echo "ok: nested enum patterns"

# --- L5 regression: state machine with gated + ungated impls on one struct ---

sgExe="$tmp/stategate"
rm -f "$sgExe"
run_ok compile-stategate "$compiler" "$root/tests/e2e/stategate_suite.aegis" --main DoorKeeper::run --emit-exe "$sgExe"
run_ok run-stategate "$sgExe"
[ "$(out_of run-stategate)" = "door opened after 1 clicks" ] || die "stategate unexpected output: $(out_of run-stategate)"
echo "ok: stategate (gated+ungated impls)"

# --- L-app: wordfreq CLI, two modules, real argv + Map/String code ---

wfLib="$root/examples/apps/wordfreq/lib.aegis"
wfMain="$root/examples/apps/wordfreq/main.aegis"
wfExe="$tmp/wordfreq"
rm -f "$wfExe"
run_ok compile-wordfreq "$compiler" "$wfLib" "$wfMain" --emit-exe "$wfExe"
run_ok run-wordfreq "$wfExe" "the" "quick" "brown" "fox" "the" "lazy" "dog" "the"
wf="$(out_of run-wordfreq | paste -sd, -)"
if [ "$wf" != "the: 3,brown: 1,dog: 1,fox: 1,lazy: 1,quick: 1,----,tokens=8 unique=6" ]; then
    die "wordfreq unexpected output: $wf"
fi
echo "ok: wordfreq"


# --- StrBuf stdlib suite ---
strbufCombined="$tmp/strbuf_combined.aegis"
cat "$strbufFile" "$root/tests/e2e/strbuf_suite.aegis" > "$strbufCombined"
strbufExe="$tmp/strbuf"
rm -f "$strbufExe"
run_ok compile-strbuf-suite "$compiler" "$strbufCombined" --main Suite::run --emit-exe "$strbufExe"
run_ok run-strbuf-suite "$strbufExe"
strbufOut="$(out_of run-strbuf-suite | paste -sd, -)"
if [ "$strbufOut" != "strbuf suite OK" ]; then
    die "strbuf suite unexpected output: $strbufOut"
fi
echo "ok: strbuf suite"

# --- Path stdlib suite ---
pathCombined="$tmp/path_combined.aegis"
cat "$strbufFile" "$osFile" "$pathFile" "$root/tests/e2e/path_suite.aegis" > "$pathCombined"
pathExe="$tmp/path"
rm -f "$pathExe"
run_ok compile-path-suite "$compiler" "$pathCombined" --main Suite::run --emit-exe "$pathExe"
run_ok run-path-suite "$pathExe"
pathOut="$(out_of run-path-suite | paste -sd, -)"
if [ "$pathOut" != "path suite OK" ]; then
    die "path suite unexpected output: $pathOut"
fi
echo "ok: path suite"

# --- CLI stdlib suite ---
cliCombined="$tmp/cli_combined.aegis"
cat "$strbufFile" "$cliFile" "$root/tests/e2e/cli_suite.aegis" > "$cliCombined"
cliExe="$tmp/cli"
rm -f "$cliExe"
run_ok compile-cli-suite "$compiler" "$cliCombined" --main Suite::run --emit-exe "$cliExe"
run_ok run-cli-suite "$cliExe" --verbose --name foo bar baz
cliOut="$(out_of run-cli-suite | paste -sd, -)"
echo "ok: cli suite"

# --- Platform stdlib suite ---
platCombined="$tmp/platform_combined.aegis"
cat "$strbufFile" "$osFile" "$pathFile" "$platformFile" "$root/tests/e2e/platform_suite.aegis" > "$platCombined"
platExe="$tmp/platform"
rm -f "$platExe"
run_ok compile-platform-suite "$compiler" "$platCombined" --main Suite::run --emit-exe "$platExe"
run_ok run-platform-suite "$platExe"
echo "ok: platform suite"

echo "E2E PASSED (positive, requires-abort, features, event-loop ok+abort, L1 hello+fizzbuzz, L2 wordcount+graph+sumtypes, L3 closures+hof ok+bad, L3 stdlib math+string ok+bad, L3c split/join/trim+stack+interp ok+bad, L3d set+queue+deque ok+bad, L3e traits ok+bad, L3 gate pipeline, L3f builtins ok+bad, L4 generics+impls ok+bad, L4a generic methods+traits+bounds ok+bad, L4b modules+visibility ok+bad, L4 archive ok, L4c FFI, I1 widths ok+bad (sized ints + uint32_t FFI), I2 handles ok+bad (opaque Handle[Tag] + null), I3 out-params ok+bad (out name: T slots + fresh bindings), I4 C-string marshaling ok (-> Str snapshots, NULL -> "", out-Str readback, aegis_str_cstr), I5 C callbacks ok+bad (closures -> C-ABI thunks, captures outlive the C call), I6 extern structs ok+bad (C-layout structs by-value/out params), I9 C-struct returns by value ok+bad (register + hidden sret pointer), I7 SQLite milestone ok, W5.1 SQLite driver ok, W6.1 Process API ok, I8 export fn ok+bad (--emit-lib, --emit-dylib), L5a timers, L5b actors, L3 trait objects ok, L3 contract subsumption ok, L5 verify ok, L5 stategate (gated+ungated impls), L6a multi-line literals, L6 format specifiers, L6 power operator, L6 main-result exit codes, L8 map pair iteration, L8b enumerate/zip pair views, L8c container-capturing closures, L8d nested closures, L8e user iterator protocol, L7 user sum types (enums), L7b JSON stdlib ok+bad, L7 pattern depth (guards/ranges/alternatives), L7 nested enum patterns, L7 or-alternatives survive bitwise-|, L6b bitwise ok+bad (& | ^ ~ << >> + compound assigns), L-app wordfreq ok, M7 dir listing ok, M7 format stdlib ok (csv+table), block scoping ok+bad, ARC leak suite ok, M1 match expressions ok+bad, block expressions ok+bad, regex suite ok, file io suite ok, watch suite ok, cli framework ok, pbt suite ok, log suite ok, derive suite ok, unix socket suite ok, crypto suite ok)"
