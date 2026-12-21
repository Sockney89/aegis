# Aegis for VS Code

Language support for the Aegis programming language:

- **Language server** (`aegis-lsp`): diagnostics, hover, completion, signature help, semantic tokens, and go-to-definition.
- **Syntax highlighting** via a TextMate grammar, plus snippets for common declarations.
- **Commands**: build the active file to a native executable, run a check, restart the language server, show output.

## Requirements

- `aegis-lsp` on `PATH`, or set `aegis.lspPath`.
- The Aegis compiler (`compiler`) on `PATH`, or set `aegis.compilerPath`, for the build and check commands.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `aegis.lspPath` | `aegis-lsp` | Path to the `aegis-lsp` executable (file, directory, or command name on `PATH`). |
| `aegis.compilerPath` | `compiler` | Path to the Aegis compiler executable (file, directory, or command name on `PATH`). |

When a path points at a directory, the extension looks for `aegis-lsp[.exe]` / `aegis[.exe]` / `compiler[.exe]` inside it. In a checkout of the Aegis repository, `compiler/target/{release,debug}` is searched automatically.

## Commands

| Command | Description |
| --- | --- |
| `Aegis: Build (emit exe)` | Compiles the active file with `--emit-exe` next to the source. |
| `Aegis: Check` | Runs the compiler in check mode and publishes diagnostics to the Problems panel. |
| `Aegis: Restart Language Server` | Stops and restarts the LSP client. |
| `Aegis: Show Output` | Shows the build/check output channel. |

## Development

```bash
npm install
npm run test:grammar   # TextMate grammar snapshot tests
npm run test:lsp       # LSP smoke test (skipped when aegis-lsp is not built)
npm run package        # grammar tests + vsce package
```

The grammar snapshot lives in `tests/grammar/sample.aegis.snap`. After an intentional grammar change, regenerate it with:

```bash
npx vscode-tmgrammar-snap -g syntaxes/aegis.tmLanguage.json -s source.aegis -u tests/grammar/sample.aegis
```
