# Aegis Dependencies & Environment Reproduction

Recipe for recreating the Aegis compiler build environment on another machine (e.g., home PC), using opencode or a terminal. Tested on Windows (win32, PowerShell 5.1).

## Current State (as committed)

- Project root: `D:\opencode\aegis` equivalent (copy the repo contents)
- Compiler crate lives in `compiler/` with ZERO third-party dependencies (stdlib only)
- Rust edition 2024 -> requires **rustc >= 1.85**
- Verified versions: rustc 1.98.1, cargo 1.98.1

## 1. Install Rust (rustup)

```powershell
# Via winget:
winget install Rustlang.Rustup --accept-source-agreements --accept-package-agreements --silent

# Or download directly: https://rustup.rs  (rustup-init.exe)

# Add cargo/bin to PATH for the CURRENT shell session:
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

# Verify:
rustc --version   # expected >= 1.85
cargo --version
```

Note: PATH must be re-added per PowerShell session (or set permanently via System Environment Variables: `%USERPROFILE%\.cargo\bin`).

## 2. Install LLVM (required only for Phase 3 backend / inkwell)

```powershell
winget install LLVM.LLVM --accept-source-agreements --accept-package-agreements --silent
# or run the installer manually from https://llvm.org (LLVM 22.1.8 used at time of writing)

# Verify (installs to "C:\Program Files\LLVM"):
& "C:\Program Files\LLVM\bin\clang.exe" --version
```

IMPORTANT — version pin: the `inkwell` crate pins a specific LLVM major version via a feature flag (e.g. `llvm18-0`, `llvm22-0`). The installed LLVM runtime and the chosen inkwell feature must match exactly.

IMPORTANT — no `llvm-config.exe`: the official LLVM Windows installer ships clang/opt/lld but NOT `llvm-config.exe`, which `inkwell`/`llvm-sys` normally use to locate the toolchain. Mitigation strategy to evaluate at Phase 3 kickoff:
  - `LLVM_SYS_221_PREFIX=C:\Program Files\LLVM` env var for llvm-sys (header/lib discovery),
  - and/or a hand-written `llvm-config.exe` shim bin in the prefix dir,
  - confirm the import libs present (`LLVM-C.lib`, `LTO.lib`) link with the `msvc` Rust target.
Update this doc when the approach is confirmed.

## 3. No crate dependencies yet (Phase 1-2 are std-only)

Current `compiler/Cargo.toml` dependencies section is empty. This keeps the frontend buildable anywhere.

Planned additions (NOT yet committed, add when their phases start):

| Phase | Crate | Purpose |
|---|---|---|
| Phase 3 | `inkwell` (feature = installed LLVM version) | LLVM IR backend |
| S3/S6 | `serde` + `serde_json` | JSON AST wire schema, --json errors, C-WAL records |
| S6 | `tokio` + `tokio-tungstenite` | WebSocket daemon |

Planned add commands (run inside `compiler/` when those phases start):

```powershell
cargo add serde --features derive
cargo add serde_json
cargo add tokio --features full
cargo add tokio-tungstenite
# inkwell MUST match your LLVM install, e.g.:
cargo add inkwell --features llvm22-0
```

## 4. Recreate & verify the build

```powershell
cd compiler
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build
cargo test          # 40 tests expected (14 frontend + 26 semantic)
cargo run -- ..\examples\demo.aegis   # should print "Parsed 6 top-level items" + "Semantic analysis passed (8 checks)"
```

## 5. Windows-specific notes

- Line endings: source files use CRLF-tolerant lexer (CR skipped at token level); C-WAL will normalize to LF.
- PowerShell 5.1: `&&` is not supported; chain with `; if ($?) { ... }`.
- The `compiler/target/` dir is gitignored by cargo's generated `.gitignore`.
- The daemon's WAL file locking (open question Q3) is assumed Windows-native for now.

## 6. Git state

- Single unified git repository at the project root. The nested `compiler/.git` created by `cargo init` was removed; `compiler/target/` is ignored via the root `.gitignore`.