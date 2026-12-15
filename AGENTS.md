# AGENTS.md - working with this repo

Aegis is a compiled language under active development. Its compiler is Rust in
`compiler/`, its runtime is C in `compiler/runtime/runtime.c`, and everything
else (examples, stdlib, e2e fixtures) is Aegis source.

## Environment

The compiler, its C runtime, and the emitted programs are cross-platform. The
default target triple follows the build host: `x86_64-pc-windows-msvc` (COFF)
on Windows, `x86_64-unknown-linux-gnu` (ELF) on Linux (see
`codegen::target_triple`). Overrides are not needed for host-native builds.

### Windows

PowerShell 5.1 is the shell. Notes for shell commands:

- **Run every cargo command with `compiler/` as the working directory.**
  `cargo build --manifest-path compiler/Cargo.toml` from the repo root does
  *not* read `compiler/.cargo/config.toml`, so `-C target-feature=+crt-static`
  is dropped: the compiler then mixes a dynamic-CRT Rust runtime with
  statically linked LLVM and *every* emitted program dies with 0xC0000005
  (heap corruption), including pristine HEAD. Symptom is nondeterministic
  hangs, AVs, or `-1073741819` from any fixture.
- Cargo prints build results to **stderr**; use `cargo build 2>&1 | ...`.
- If `cargo build` fails with `failed to remove file ... aegis-mcp.exe`, that
  binary is running (it is an MCP server). Use `cargo build --bin compiler`.
- `rg`/`grep` are not necessarily installed; search with the editor's tools.
- LLVM 22 is required. `compiler/.cargo/config.toml` is local-only and
  git-ignored (skip-worktree): keep `LLVM_SYS_221_PREFIX` pointing at your
  LLVM install there.
- `AEGIS_CC` must name a clang-compatible C compiler for linking `--emit-exe`
  (runtime.c is compiled with it).

### Linux

Bash is the shell. Requirements: LLVM 22 (`LLVM_SYS_221_PREFIX` pointing at
the LLVM install), clang + lld, and libc dev headers. Do **not** reuse the
Windows `.cargo/config.toml` — its `-C target-feature=+crt-static` is specific
to the Windows CRT. On Linux either omit that file or create a local one
without the flag, keeping `LLVM_SYS_221_PREFIX` set (env or `[env]`).

- `AEGIS_CC` must name clang (or a clang-compatible driver). `--emit-exe`
  links with `--target=$TRIPLE -fuse-ld=lld -lm`.
- `tests/e2e.sh` is the Linux gate; it needs bash, clang, and lld.
  Tunables: `LLVM_PREFIX`, `CLANG`, `TRIPLE` (default derived from
  `uname -m`, e.g. `x86_64-unknown-linux-gnu`).
- `tools/linux-verify.sh` runs `cargo test` + `tests/e2e.sh` in one shot;
  from Windows, `tools/wsl-verify.ps1` syncs a clean copy into WSL and runs
  it. Ubuntu needs `libpolly-22-dev` (llvm-sys links LLVM statically). See
  `DEPENDENCIES.md` "Linux / WSL".

## Build & test commands

```powershell
cd compiler
cargo build                     # dev build
cargo build --release           # release build
cargo test                      # 393 unit/integration tests (0 warnings)
cd ../tests
& .\e2e.ps1                     # end-to-end suite
```

**Run `e2e.ps1` plainly.** It sets `$ErrorActionPreference = "Stop"`, so
redirecting `2>&1` / `*>` turns the *expected* contract-aborts into
terminating errors and the script dies mid-run.

On Linux the same steps are:

```bash
cd compiler
cargo build                     # dev build
cargo test                      # 393 unit/integration tests (0 warnings)
cd ../tests
bash e2e.sh                     # end-to-end suite
```

## TDD loop for language features

Follow this order when adding a language feature:

1. **Parser** (`compiler/src/parser.rs`) - new AST nodes/types.
2. **Lexer** (`compiler/src/lexer.rs`) - new keywords/tokens.
3. **Semantic** (`compiler/src/semantic.rs` + `semantic_tests.rs`) - resolve,
   type-check, emit structured diagnostics; add a unit test here.
4. **Codegen** (`compiler/src/codegen.rs`) - lower to LLVM via inkwell.
5. **Runtime** (`compiler/runtime/runtime.c`) - C helpers for allocation etc.
6. **Fixtures**: a positive e2e program + a negative "bad" program under
   `tests/e2e/`, wired into `tests/e2e.ps1` (and its Linux twin
   `tests/e2e.sh`).
7. **Stdlib** (if the feature is a method): add to `stdlib/`, with a
   self-checked `tests/e2e/*_suite.aegis` that prints a "suite OK" banner.
8. **Formatter sample** in `compiler/tests/formatter.rs` (`clean=true` if the
   fixture compiles standalone).
9. Update `LANG_ROADMAP.md` and the docs (`public-docs/src/` for user-facing
   pages; `docs/src/internals/` only for internals). For stdlib changes: add the
   module to `tools/stdlib-doc-map.txt`, list its page in
   `public-docs/src/SUMMARY.md`, add it to `$pages` in
   `tools/gen-llms-txt.ps1`, run `tools/gen-llms-txt.ps1`, and verify with
   `tools/check-docs-sync.ps1` (also gated by `cargo test --test docs_sync`).

After anything: `cargo test` (must stay green with zero warnings) and
`& .\e2e.ps1` (must end with the `E2E PASSED` line), or `bash tests/e2e.sh`
on Linux.

## Versioning (semver)

- Canonical version lives in `compiler/Cargo.toml` (`version = "X.Y.Z"`) and is
  mirrored to the root `VERSION` file by `tools/sync-version.ps1`.
- `tools/classify-changes.ps1` compares HEAD to the last `v*` tag and suggests
  a bump level: breaking (removed/renamed public API) -> MAJOR, new capability
  -> MINOR, otherwise PATCH. **MAJOR bumps require explicit user approval**
  (`bump-version.ps1 -Level major -Confirm`); never auto-bump to major.
- `tools/bump-version.ps1 -Level patch|minor|major` performs the bump, syncs
  all surfaces, regenerates llms, and (with `-Tag`) creates the git tag.
- Before any release, run `tools/classify-changes.ps1` and propose the bump;
  never bump silently. Default policy: new stdlib module or builtin => at least
  MINOR; bug fix only => PATCH.
- `tools/check-version-sync.ps1` (gated by `cargo test --test version_sync`)
  fails if surfaces diverge. `tools/check-docs-sync.ps1` calls it.
- **Release notes are mandatory**: every release must pass `-NotesFile` to
  `publish-release.ps1`. Notes must describe user-facing changes only; they must
  not mention internal tooling (doc gen, gates, pre-commit, classify-changes,
  bump-version, AGENTS.md). `publish-release.ps1` rejects notes containing
  forbidden internal references.

## Conventions

- **No comments in code** unless the expression is genuinely non-obvious
  (preconditions, invariants). Keep the signal-to-noise ratio high.
- Commit messages are uniline-summary style, following the recent history
  (`feat: L3c ... (162 tests)`).
- Diagnostic messages follow the shape
  `semantic error [category] at line:col: message`. Keep them noun-first and
  specific: `split delimiter must be a String, got Int`.
- Negative fixtures just have to *not compile*; match their expected error
  string in the test assertion so regressions are precise.
- The stdlib must stay written in Aegis, not C.

## Documentation

The docs are split into two trees:

- `public-docs/` - user-facing docs (language reference, stdlib, install).
  This is the only tree that ships: it is mirrored into the public
  `aegis-dist` repo by `tools/sync-dist-docs.ps1` and packaged into every
  release.
- `docs/` - private compiler-internals notes (`docs/src/internals/`), for
  contributors only. Never published.

- `tools/gen-llms-txt.ps1` builds `llms.txt` + `llms-full.txt` at the repo
  root from `public-docs/src/` (never `docs/`).
- `mdbook build public-docs` renders the HTML book at `public-docs/book/`.
- After changing public docs or the stdlib surface, run the generator and the
  sync script, then commit the refreshed corpus and mirror.
- Never put user-facing content under `docs/`, and never let a source-build or
  compiler-internals reference into `public-docs/`.

## Where things live

- `compiler/src/` - lexer, parser, semantic, codegen, optimize, symbols,
  formatter, stream/wire/ws, unit test suites (incl. `semantic_tests.rs`).
- `compiler/src/bin/` - auxiliary binaries: `aegis-fix` (repair loop),
  `aegis-mat` (stream materializer), `aegis-daemon` (WS streaming server,
  `docs/src/internals/streaming.md`), `aegis-ws` (its thin WS client),
  `aegis-mcp` (MCP stdio server exposing sessions + specs;
  `docs/src/internals/mcp.md`), and `aegis` (toolchain front-end: `init` writes
  an MCP registration for opencode/Claude/Cursor/VS Code/Windsurf/Codex, other
  subcommands exec the sibling binaries or forward to the compiler; config
  writers live in `compiler/src/cliconfig.rs`). Their integration tests live in
  `compiler/tests/` (`daemon.rs`, `wsclient.rs`, `mcp.rs`, `cli_init.rs`,
  `stream.rs`, `materialize.rs`, `link_cli.rs`, `emit_lib.rs`).
- `compiler/runtime/runtime.c` - the C runtime (containers, string helpers,
  env blocks, math).
- `stdlib/` - Aegis seed modules (`mathstr.aegis`, `stack.aegis`, `set.aegis`,
  `queue.aegis`) + suites.
- `examples/` - L1/L2 demo programs. `examples/calc.aegis` is the calculator
  **reference**; `tools/check-calc.ps1 -Exe <calc.exe>` + `tools/calc-cases.txt`
  diff any implementation's behavior against it (kept out of the served corpus
  so a fresh calculator test stays unspoiled).
- `tests/e2e.ps1` - the Windows end-to-end gate. `tests/e2e.sh` - its Linux twin.
- `LANG_ROADMAP.md` - language surface plan (L-track). `ROADMAP.md` - S-track.

## Verification levels

Use these levels to decide what a green result actually proves:

- **V0 static consistency:** check-version-sync.ps1, check-docs-sync.ps1, check-public-docs.ps1
- **V1 compiler build:** cargo build --release from compiler/
- **V2 unit/integration:** cargo test (native tests may skip when clang/LLVM tools are absent)
- **V3 native artifact sanity:** compile representative programs to object/archive/dylib and inspect format/symbols
- **V4 full source-tree E2E:** tests/e2e.ps1 or bash tests/e2e.sh
- **V5 sanitizer runtime:** tools/leak.ps1 plus equivalent Linux sanitizer jobs. `tools/leak.sh` = Linux ASan+LSan, **12/15** with `tools/lsan.supp` documented-policy suppressions; `stack_suite`, `set_suite`, `queue_suite`, `tools/leak.sh` blocked on `ROADMAP` R7; **not** literal `LEAK PASSED`. `tools/tsan.sh` = Linux ThreadSanitizer W3.4 gate; **`TSAN PASSED`**, not part of `wsl-verify`. Windows `tools/leak.ps1` **`LEAK PASSED`** (ASan corruption; leak check disabled on Windows / `detect_leaks=0` unless supported; LSan policy separate on Linux).
- **V6 package artifact:** build release assets, generate checksums, run both package-smoke scripts
- **V7 installer:** run the real installer in an isolated HOME/profile and compile/run one program from the installed location
- **V8 release candidate:** V2 + V4 + V5 + V6 + V7 on every target, with no required native test skipped

Set AEGIS_STRICT_NATIVE=1 to make skipped native tests panic instead of
returning. Use this in release CI to catch missing toolchains.