# Contributing to Aegis

Aegis is open source under the MIT license. Contributions are welcome.

## Getting started

1. Clone the repository.
2. Install prerequisites: Rust (>= 1.85), LLVM 22, clang. See
   [DEPENDENCIES.md](DEPENDENCIES.md) for the full setup recipe.
3. Build: `cd compiler && cargo build`
4. Run tests: `cd compiler && cargo test`

## Development workflow

Follow the TDD loop described in [AGENTS.md](AGENTS.md):

1. **Parser** — new AST nodes/types in `compiler/src/parser.rs`
2. **Lexer** — new keywords/tokens in `compiler/src/lexer.rs`
3. **Semantic** — resolve, type-check, diagnostics in `compiler/src/semantic.rs`
4. **Codegen** — lower to LLVM via inkwell in `compiler/src/codegen.rs`
5. **Runtime** — C helpers in `compiler/runtime/runtime.c`
6. **Fixtures** — positive + negative e2e programs under `tests/e2e/`
7. **Stdlib** — if the feature is a method, add to `stdlib/`
8. **Docs** — update `docs/src/` and regenerate corpora

## Verification

Before submitting a PR, ensure:

- `cargo test` passes with zero warnings (in `compiler/`)
- `tests/e2e.ps1` (Windows) or `tests/e2e.sh` (Linux) ends with `E2E PASSED`
- `tools/check-docs-sync.ps1` passes after doc/stdlib changes
- `tools/security.ps1` passes

## Conventions

- **No comments in code** unless the expression is genuinely non-obvious.
- Diagnostic messages follow: `semantic error [category] at line:col: message`
- Commit messages are uniline-summary style (see recent git log)
- The stdlib must stay written in Aegis, not C

## Code of conduct

Be respectful and constructive. This is a small project maintained by a single
author; patience and clear communication are appreciated.