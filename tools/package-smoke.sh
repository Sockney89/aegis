#!/usr/bin/env bash
# Post-package smoke test (Linux twin of tools/package-smoke.ps1). It proves a
# built release archive installs and behaves, working only from the asset:
#   1. verifies each asset sha256 against aegis-checksums.txt,
#   2. extracts the tarball and checks the shipped layout,
#   3. compiles + links + runs a program from the extracted bin/,
#   4. runs `aegis init` for every supported host and checks the configs,
#   5. drives the full MCP loop (create_session -> ... -> run_object) over stdio,
#   6. runs the real tools/install.sh against a file:// base URL under a
#      throwaway $HOME, then checks the installed layout + symlinks.
#
# Usage: bash tools/package-smoke.sh [--assets DIR] [--install-script PATH]
#                                    [--skip-install] [--skip-link]
set -u

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"

assets="$root/dist/assets"
install_script="$root/tools/install.sh"
skip_install=0
skip_link=0
while [ $# -gt 0 ]; do
  case "$1" in
    --assets) assets="$2"; shift 2 ;;
    --install-script) install_script="$2"; shift 2 ;;
    --skip-install) skip_install=1; shift ;;
    --skip-link) skip_link=1; shift ;;
    -h|--help) echo "usage: package-smoke.sh [--assets DIR] [--skip-install] [--skip-link]"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
assets="$(cd "$assets" && pwd)"

triple="x86_64-unknown-linux-gnu"
asset="$assets/aegis-$triple.tar.gz"
sums="$assets/aegis-checksums.txt"

fails=0
ok()   { echo "  ok   $1"; }
fail() { echo "  FAIL $1"; fails=$((fails + 1)); }
need() { if [ "$1" = "0" ]; then ok "$2"; else fail "$2"; fi; }
section() { echo "== $1 =="; }

sum() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | awk '{print $1}'
  else echo ""; fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

cc="${AEGIS_CC:-}"
if [ -z "$cc" ]; then
  if [ -x /usr/lib/llvm-22/bin/clang ]; then cc=/usr/lib/llvm-22/bin/clang
  elif command -v clang >/dev/null 2>&1; then cc="$(command -v clang)"
  fi
fi

# ---------------------------------------------------------------------------
section "checksums"
[ -f "$asset" ] && ok "asset present: aegis-$triple.tar.gz" || fail "missing asset: $asset"
[ -f "$sums" ]  && ok "checksums present: aegis-checksums.txt" || fail "missing checksums: $sums"
if [ -f "$sums" ] && [ -f "$asset" ]; then
  while read -r hash name; do
    hash="${hash%$'\r'}"
    name="${name%$'\r'}"
    name="${name#\*}"
    [ -n "$hash" ] || continue
    f="$assets/$name"
    if [ ! -f "$f" ]; then fail "checksum lists missing file: $name"; continue; fi
    actual="$(sum "$f")"
    [ "$hash" = "$actual" ] && ok "sha256 matches for $name" || fail "sha256 mismatch for $name"
  done < "$sums"
  tr -d '\r' < "$sums" | grep -qE "[[:space:]]\*?aegis-$triple\.tar\.gz\$" \
    && ok "$triple asset is listed in checksums" || fail "asset not listed in checksums"
fi

# ---------------------------------------------------------------------------
section "archive layout"
ex="$tmp/lin"
mkdir -p "$ex"
if [ -f "$asset" ]; then
  tar -xzf "$asset" -C "$ex"
  for rel in bin/compiler bin/aegis bin/aegis-mcp bin/aegis-daemon bin/aegis-ws \
             runtime/runtime.c runtime/unicode_case.inc docs/src stdlib llms.txt llms-full.txt LICENSE NOTICE; do
    [ -e "$ex/$rel" ] && ok "packaged $rel" || fail "missing packaged $rel"
  done
fi

bin="$ex/bin"
ws="$tmp/ws"
mkdir -p "$ws"
cat > "$ws/hello.aegis" <<'EOF'
struct App { }
impl App {
  fn main(self) {
    println("smoke ok")
  }
}
EOF

# ---------------------------------------------------------------------------
section "compiler (link + run from the archive)"
if [ -n "$cc" ]; then ok "C compiler for the link step (AEGIS_CC=$cc)"; else fail "no C compiler found (set AEGIS_CC)"; fi
if [ -n "$cc" ] && [ "$skip_link" = "0" ]; then
  AEGIS_CC="$cc" "$bin/compiler" "$ws/hello.aegis" --main "App::main" --emit-exe "$ws/hello"
  need $? "compiler --emit-exe"
  if [ -x "$ws/hello" ]; then
    out="$("$ws/hello")"
    case "$out" in *"smoke ok"*) ok "linked program prints 'smoke ok'" ;; *) fail "linked program output: $out" ;; esac
  else
    fail "hello executable not produced"
  fi
fi

# ---------------------------------------------------------------------------
section "aegis front-end"
aegis="$bin/aegis"
if [ -x "$aegis" ]; then
  v="$("$aegis" version)"
  case "$v" in aegis*) ok "aegis version: $v" ;; *) fail "aegis version output: $v" ;; esac
  if [ -n "$cc" ] && [ "$skip_link" = "0" ]; then
    AEGIS_CC="$cc" "$aegis" "$ws/hello.aegis" --main "App::main" --emit-exe "$ws/passthru"
    need $? "aegis <args> forwards to the compiler"
    [ -x "$ws/passthru" ] && ok "aegis passthrough produced passthru" || fail "passthrough produced no exe"
  fi
fi

# ---------------------------------------------------------------------------
section "aegis init"
proj="$tmp/proj"
mkdir -p "$proj"
if [ -x "$aegis" ]; then
  if [ -n "$cc" ]; then ( cd "$proj" && "$aegis" init --tool all --cc "$cc" ) >/dev/null 2>&1
  else ( cd "$proj" && "$aegis" init --tool all ) >/dev/null 2>&1; fi
  for rel in opencode.json .mcp.json .cursor/mcp.json .vscode/mcp.json mcp_config.json .codex/config.toml; do
    [ -f "$proj/$rel" ] && ok "wrote $rel" || fail "missing $rel"
  done
  grep -q 'aegis-mcp' "$proj/opencode.json" && ok "opencode.json points at aegis-mcp" || fail "opencode.json missing aegis-mcp"
  grep -q '"mcpServers"' "$proj/.mcp.json" && ok ".mcp.json uses mcpServers" || fail ".mcp.json shape"
  grep -q '"stdio"' "$proj/.vscode/mcp.json" && ok ".vscode/mcp.json uses stdio" || fail ".vscode/mcp.json shape"
  grep -q '\[mcp_servers\.aegis\]' "$proj/.codex/config.toml" && ok ".codex/config.toml uses [mcp_servers.aegis]" || fail ".codex/config.toml shape"

  merge="$tmp/merge"; mkdir -p "$merge"
  printf '%s' '{"custom":{"keep":true},"mcp":{"other":{"type":"local","command":["x"]}}}' > "$merge/opencode.json"
  ( cd "$merge" && "$aegis" init --tool opencode ) >/dev/null 2>&1
  grep -q '"keep"' "$merge/opencode.json" && grep -q '"other"' "$merge/opencode.json" && grep -q '"aegis"' "$merge/opencode.json" \
    && ok "init preserves unrelated config and adds aegis" || fail "init did not merge cleanly"

  det="$tmp/det"; mkdir -p "$det/.cursor"
  ( cd "$det" && "$aegis" init ) >/dev/null 2>&1
  [ -f "$det/.cursor/mcp.json" ] && ok "init detects .cursor/ and writes .cursor/mcp.json" || fail "detection did not pick cursor"
fi

# ---------------------------------------------------------------------------
section "MCP loop (aegis mcp)"
if [ -x "$aegis" ]; then
  mcpws="$tmp/mcpws"; mkdir -p "$mcpws"
  out="$tmp/mcp.out"; err="$tmp/mcp.err"
  {
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}'
    printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"resources/list","params":{}}'
    printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"create_session\",\"arguments\":{\"workspace\":\"$mcpws\",\"emit_obj\":\"app.o\",\"main\":\"App::main\"}}}"
    printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"stream_source","arguments":{"session_id":"mcp-1","source":"struct App { }"}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"stream_source","arguments":{"session_id":"mcp-1","source":"impl App { fn main(self) { println(\"smoke ok\") } }"}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"eos","arguments":{"session_id":"mcp-1"}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"link_object","arguments":{"session_id":"mcp-1","object":"app.o","exe":"app.exe"}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"run_object","arguments":{"exe":"app.exe"}}}'
    printf '%s\n' '{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{"uri":"aegis://llms.txt"}}'
  } | ( cd "$mcpws" && AEGIS_CC="$cc" "$aegis" mcp ) > "$out" 2> "$err"

  resp() { grep -F "\"id\":$1," "$out" | head -n1; }

  resp 1 | grep -q '"name":"aegis-mcp"' && ok "serverInfo.name = aegis-mcp" || fail "initialize wiring"
  for t in create_session stream_source link_object run_object close_session; do
    resp 2 | grep -q "\"$t\"" && ok "tool advertised: $t" || fail "missing tool: $t"
  done
  resp 3 | grep -q 'aegis://docs/' && ok "resource aegis://docs/* advertised" || fail "docs resource missing"
  resp 3 | grep -q 'aegis://llms.txt' && ok "resource aegis://llms.txt advertised" || fail "llms resource missing"
  resp 4 | grep -q 'mcp-1' && ok "create_session -> mcp-1" || fail "create_session"
  resp 7 | grep -qF '\"ok\": true' && ok "eos ok" || fail "eos did not report ok"
  if [ -n "$cc" ] && [ "$skip_link" = "0" ]; then
    resp 8 | grep -q '"isError":true' && fail "link_object errored: $(resp 8)" || ok "link_object ok"
    if resp 9 | grep -q 'smoke ok'; then ok "run_object captured program output"; else fail "run_object output: $(resp 9)"; fi
    resp 9 | grep -q 'exit 0' && ok "run_object exit 0" || fail "run_object exit status"
  fi
  [ -s "$out" ] || fail "MCP produced no output: $(cat "$err")"
fi

# ---------------------------------------------------------------------------
section "install.sh"
if [ "$skip_install" = "0" ]; then
  fakehome="$tmp/home"; mkdir -p "$fakehome/.local/bin"
  base="file://$assets"
  HOME="$fakehome" AEGIS_DIR="$fakehome/.aegis" sh "$install_script" --base-url "$base" --dir "$fakehome/.aegis" \
    > "$tmp/install.out" 2> "$tmp/install.err"
  code=$?
  sed 's/^/       | /' "$tmp/install.out"
  need $code "install.sh exit 0"
  [ -x "$fakehome/.aegis/bin/compiler" ] && ok "installed .aegis/bin/compiler" || fail "no installed compiler"
  [ -x "$fakehome/.aegis/bin/aegis" ] && ok "installed .aegis/bin/aegis" || fail "no installed aegis"
  [ -L "$fakehome/.local/bin/aegis" ] && ok "symlinked aegis into ~/.local/bin" || fail "no ~/.local/bin/aegis symlink"
  if [ -x "$fakehome/.aegis/bin/aegis" ]; then
    v="$(HOME="$fakehome" "$fakehome/.aegis/bin/aegis" version)"
    case "$v" in aegis*) ok "installed aegis runs: $v" ;; *) fail "installed aegis: $v" ;; esac
    cat > "$fakehome/.aegis/smoke.aegis" <<'AEGIS'
struct App {}
impl App {
    fn main(self) {
        println("installed ok")
    }
}
AEGIS
    installed_exe="$fakehome/.aegis/installed-smoke"
    if AEGIS_CC="$cc" "$fakehome/.aegis/bin/aegis" "$fakehome/.aegis/smoke.aegis" --main App::main --emit-exe "$installed_exe" > "$tmp/installed-build.out" 2> "$tmp/installed-build.err"; then
      ok "installed aegis builds an application"
      if "$installed_exe" > "$tmp/installed-run.out" 2> "$tmp/installed-run.err"; then
        if grep -qx "installed ok" "$tmp/installed-run.out"; then
          ok "installed executable runs"
        else
          fail "installed executable output: $(cat "$tmp/installed-run.out")"
        fi
      else
        fail "installed executable exit status"
      fi
    else
      fail "installed aegis application build"
    fi
  fi
fi

# ---------------------------------------------------------------------------
echo ""
if [ "$fails" -gt 0 ]; then
  echo "PACKAGE SMOKE FAILED ($fails problem(s))"
  exit 1
fi
echo "PACKAGE SMOKE PASSED ($triple)"
