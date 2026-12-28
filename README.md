# Aegis

> **Aegis is now open source.** Previously distributed as proprietary binaries
> via a separate `aegis-dist` repository; the compiler source, runtime, standard
> library, documentation, and tooling now live in this repository under the MIT
> license. See [License](#license) for details.

Aegis is a contract-aware, event-driven systems language: a deliberately tiny
grammar with stack-by-default memory, inferred automatic reference counting,
and a compiler that treats AI as a first-class authoring mode. It ships a full
toolchain (compiler, MCP server, streaming daemon) plus a growing standard
library, all in one self-contained archive.

## Install

**Windows (x64):**
```powershell
irm https://raw.githubusercontent.com/Sockney89/aegis/main/tools/install.ps1 | iex
```

**Linux (x86_64):**
```sh
curl -fsSL https://raw.githubusercontent.com/Sockney89/aegis/main/tools/install.sh | sh
```

Both installers download the latest release, verify its SHA-256 checksum, and
install to a per-user directory (`%LOCALAPPDATA%\Aegis` on Windows, `~/.aegis`
on Linux). Pin a version with `-Version 0.1.0` (PowerShell) or `--version 0.1.0`
(shell).

## Build from source

Prerequisites: Rust (>= 1.85), LLVM 22, and a clang-compatible C compiler.
See [DEPENDENCIES.md](DEPENDENCIES.md) for the full setup recipe.

```sh
cd compiler
cargo build              # dev build
cargo test               # unit + integration tests
cd ..
bash tests/e2e.sh        # end-to-end suite (Linux)
# or: pwsh -File tests/e2e.ps1  (Windows)
```

## Language at a glance

- **Core values** `Int`, `Float`, `Bool`, `Str`/`String`, `Empty`; stack-by-default
  memory with inferred ARC for escaping values.
- **Control flow** `if`/`else`, `while`, `loop` (bare, range, list, string, map),
  `match` with guards, ranges, `|` alternatives, and nested enum patterns.
- **Errors as values** `Result[T, E]` / `Option[T]` with `?` propagation.
- **Contracts** `requires` / `ensures` / `old(...)`, checked at runtime.
- **State machines & events** `state`/`transition`, actor-style `emit`/`on`,
  `spawn`/`send`, timers (`emit ... after`).
- **Abstraction** `struct`/`impl`, traits (static + dynamic dispatch), generics
  with bounds, closures with `map`/`filter`/`fold`/`sort`.
- **Modules** multi-file compilation, `pub` visibility, archive linking.
- **Enums** sum types with payloads and exhaustive `match`.
- **Sized widths** `i8`..`u64`, `f32`, with explicit conversions.
- **Interop** `extern "C"` (handles, out params, C strings, callbacks,
  C-layout structs) and `export fn`.
- **Multithreading** `--threads N` thread pool, `thread_spawn`, mutex-backed
  `SharedList`/`SharedMap`, and `serve_threaded` for HTTP.

## Standard library

Math and transcendental functions, string operations, `List`/`Map` builtins;
in-Aegis collections (`Stack`, `Set`, `Queue`, `Deque`, `SharedList`,
`SharedMap`); JSON, CSV, fixed-width tables; file IO and stdin; time, a seeded
PRNG, `sleep`; `hash`, SHA-256, HMAC-SHA256, AES-256-GCM; encoding
(base64/hex/URL/base64url); logging; auth (basic, cookies, JWT); regex;
database interface traits (Go-style drivers); blocking TCP/UDP, socket
polling/timeouts; an HTTP/1.1 server with keep-alive, WebSocket upgrade and
framing, and threaded serving; TLS/HTTPS end to end (SChannel on Windows,
dlopen'd OpenSSL on POSIX).

## Documentation

The human-readable book lives at `docs/`. Build with `mdbook build docs`.
AI-oriented corpora: `llms.txt` and `llms-full.txt` at the repo root.

## Contributing

See [AGENTS.md](AGENTS.md) for the full contributor guide, including the TDD
loop, verification levels, and conventions. The short version:

- `cargo test` must stay green with zero warnings
- `tests/e2e.ps1` (Windows) / `tests/e2e.sh` (Linux) must end with `E2E PASSED`
- `tools/check-docs-sync.ps1` must pass after doc/stdlib changes

## License

- Code: MIT (see `LICENSE`)
- Documentation: CC BY 4.0 (see `LICENSE-DOCS`)
- Third-party components: see `NOTICE`