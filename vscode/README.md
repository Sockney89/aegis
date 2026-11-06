# Aegis VS Code Extension

Provides TextMate syntax highlighting, snippets, and build commands for `.aegis` files.

## Install (development)
1. Copy the `vscode/` folder to `~/.vscode/extensions/aegis/` (or use "Install from VSIX").
2. Ensure `compiler` (aegis-lsp optional) is on PATH or set `AEGIS_CC`.

## LSP
The extension relies on `aegis-lsp` on PATH for semantic highlighting/diagnostics.
Install aegis-lsp from the release bin/ and add to PATH. The extension does not bundle it.
PY