# Changelog

## 0.5.0

- Replaced the hand-rolled JSON-RPC client with `vscode-languageclient`: correct initialize ordering, server request handling, restart on crash, and configuration-driven restarts.
- Build now compiles only the active file; paths are spawned as argv (no shell interpolation) and resolved per platform.
- Check runs `--check --json` and publishes diagnostics to the Problems panel.
- Removed machine-specific LSP paths; discovery is setting → workspace `compiler/target` → `PATH`.
- Grammar: added `while`, `for`, `in`, `after`, `null`; fixed string escapes and raw-string (doubled backtick) handling; added `@attribute` highlighting; improved numeric literals.
- Snippets: parameterized `impl` receiver; added `enum`, `trait`, `actor`, `spawn`.
- Language configuration: `wordPattern` and comment-continuation `onEnterRules`.
- Packaging: dependencies and scripts, `.vscodeignore`, LICENSE, grammar snapshot test, LSP smoke test.

## 0.4.0

- Semantic tokens, go-to-definition, and signature help.
