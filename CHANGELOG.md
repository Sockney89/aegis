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
