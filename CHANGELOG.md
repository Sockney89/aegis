## v0.10.0

- Archive-first distribution: download, verify checksum, extract, and add bin/ to PATH.
- egis update remains the supported updater for existing installs.
- Installer scripts are deprecated legacy convenience wrappers.

## v0.9.0

Region scopes with value promotion, match expressions, lower memory use, and runtime hardening. region { ... } arena scopes reclaim allocations at block exit and deep-copy values that escape; match works as an expression; some(_)/ok(_)/err(_) pattern wildcards; typed container release and box reclamation reduce memory; HTTP middleware/multipart/static serving, streaming child processes, and a Db/Stmt/Rows facade over SQLite; modern coloured CLI output.

## v0.8.0

Runtime robustness and supervised services: clear fault reports with request context and crash diagnostics, defined division-by-zero errors, safe collection accessors (.get/peek_opt), HTTP timeouts and response-header sanitization, and a supervised S2 worker pool for Http.serve with restart-on-fault. Shared collections, blocking channels, and signed rollback-safe actor hot-swap. String runtime rework (O(1) length, cached hashes, zero-copy views, UTF-8 helpers).

## v0.7.0

String representation rework: Str values carry a length header and cached hash - .length() is O(1) (~47x faster in loops), character iteration is ~140x faster via interned one-byte strings, string-keyed map lookups reuse cached hashes, and wordfreq runs ~11% faster. The C FFI is unchanged: Str still crosses the boundary as char*.

## v0.6.0



## v0.5.0

Self-update, mutable StrBuf, byte_at, LSP dedup, runtime hardening, stdlib passes, project ergonomics.

## v0.4.0

Project ergonomics (manifest, build/run/check/new, LSP), runtime hardening (R1-R6), stdlib security/stability/performance passes.

## v0.3.0

LSP server, VS Code extension, member completion, semantic tokens, goto definition, richer hover, stdlib additions

## v0.2.0

StrBuf, Path, CLI, platform, collections, builtins, docs-sync/versioning infra
