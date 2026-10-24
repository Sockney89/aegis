# Pipeline

The compiler is a Rust crate in `compiler/` with a classic single-pass chain:

```
source file
  -> lexer.rs        (tokens; keywords -> single-token kinds)
  -> parser.rs       (AST: struct/impl/state/on/loop/match/expr/stmt)
  -> semantic.rs     (symbol resolve, types, contracts, events, struct init)
  -> codegen.rs      (LLVM IR via inkwell)
  -> optimize.rs     (IR passes)
  -> runtime.c       (linked C runtime, compiled with AEGIS_CC)
  -> obj / exe / ll
```

## Driving the compiler

`compiler` (the main binary) reads a file, parses, runs semantic analysis,
and lowers to LLVM IR. Flags:

| Flag | Effect |
| --- | --- |
| `--fmt` | print canonical formatted source, exit |
| `--emit-obj FILE` | emit an object file |
| `--emit-exe FILE` | emit a linked executable (`--main X::y` sets the entry) |
| `--emit-archive FILE` | wrap the object in a static archive via `llvm-ar rcs` |
| `--emit-lib FILE` | emit a static library (`.lib`/`.a`) of the `export fn` surface |
| `--emit-dylib FILE` | link the object + `runtime.c` into a shared library (`.dll`/`.so`) |
| `--ir` | print LLVM IR |
| `--main  Struct::method` | choose the entry point |
| `-l <name>` / `-l<name>` | pass `-l<name>` to the final clang/lld link |
| `-L <dir>` / `-L<dir>` | add a library search dir for the final link |

The link accepts object/archive/C inputs either alone or mixed with `.aegis`
sources (mixing needs `--emit-exe`, `--emit-lib`, or `--emit-dylib`);
`AEGIS_LIBRARY_PATH` dirs are appended as extra `-L` search dirs, and `-l`/`-L`
apply to `--emit-exe`/`--emit-dylib` only. See
[Single-command FFI linking](../../language/grammar.md#single-command-ffi-linking)
and [Calling Aegis from C](../../language/grammar.md#calling-aegis-from-c-export-fn).

`--emit-dylib` on Windows also writes an import library next to the DLL
(`aegis.dll` → `aegis.lib`) with `llvm-dlltool -m <machine> -d exports.def`,
because lld cannot link a raw DLL; `LLVM_SYS_221_PREFIX`/`LLVM_DIR` or
`PATH` locate the tool. `export fn` symbols are emitted verbatim (no `aegis_`
prefix) with the C calling convention, and carry `dllexport` in dylib mode.

The `aegis-daemon` / `aegis-ws` pair expose the same front-end over the
streaming WebSocket protocol (live unresolved-reference reports, EoS gating,
sync/rollback snapshots) for IDE-style and agentic integration. See
[Streaming & the compiler daemon](streaming.md).

## How the doc set is produced

- `public-docs/src/` Markdown is the only published docs source; `docs/src/`
  (this tree) holds contributor-only internals.
- `mdbook build public-docs` renders the HTML book (`public-docs/book/`).
- `tools/gen-llms-txt.ps1` concatenates the public sources into the AI corpus
  (`llms.txt` + `llms-full.txt`). No doc content is duplicated by hand.
- `tools/check-public-docs.ps1` gates the publishable tree: the page set is the
  allowlist linked from `public-docs/src/SUMMARY.md` (any other `*.md` is a hard
  error), and every allowlisted page is scanned against
  `tools/public-docs-denylist.txt` for compiler internals, environment
  variables, track labels, and strategy. `-Mirror dist-repo` also scans the
  generated `dist-repo/docs/src/**` and `llms*.txt`.
- `tools/sync-dist-docs.ps1` mirrors `public-docs/` and the corpora into the
  public `dist-repo/`.

## Release flow

`tools/release.ps1 -Version X.Y.Z [-Build]` drives one release end to end:

0. `tools/check-public-docs.ps1` fails fast if the public docs leak internals.
1. `tools/make-release.ps1` builds and zips the Windows toolchain into
   `dist/assets/` (`aegis-x86_64-pc-windows-msvc.zip` + `release.json`).
2. `tools/linux-build-from-win.sh` (run via WSL) syncs a clean copy into
   `$HOME/aegis-linux`, `cargo build --release`, packages the tarball with
   `tools/package-linux.sh`, and copies it back into `dist/assets/`.
3. `tools/checksums.ps1` regenerates `aegis-checksums.txt` over every asset.
4. `tools/package-smoke.ps1` and `tools/package-smoke.sh` verify the *archives*
   themselves: checksums, layout, link+run from an extracted copy, `aegis init
   --tool all`, a full MCP stdio loop, and the real `install.ps1`/`install.sh`
   against a `file://` base URL.
5. `-Publish`: `tools/update-bucket.ps1`, `tools/publish-release.ps1`
   (`gh release create`), then `tools/publish-dist.ps1` (unless `-SkipDist`).

## Publishing the public repo

`tools/publish-dist.ps1 [-DryRun]` is the only path that writes the public
`aegis-dist` repository. It regenerates the corpora, runs the docs gate on both
the source tree and the mirror, runs `sync-dist-docs.ps1`, then clones the
public repo, mirrors `dist-repo/` over it (robocopy `/MIR`, `.git` excluded),
commits, and pushes. `dist-repo/` is a plain directory (no `.git`); the script
is what turns it into a commit. `-DryRun` stops after staging and prints the
would-be commit. Never push by hand — that bypasses the gate.

`install.sh` and `aegis-checksums.txt` must stay LF; the clone sets
`core.autocrlf false` so the mirror commits LF verbatim.

`aegis-checksums.txt` must use LF line endings: `install.sh` parses it with
`grep`/`awk`, so CRLF silently breaks the Linux installer. `checksums.ps1`
writes LF explicitly; keep it that way. Both `make-release.ps1` and
`package-linux.sh` run the matching smoke test unless `-SkipSmoke` /
`AEGIS_SKIP_SMOKE=1` is set.
