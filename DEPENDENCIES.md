# Aegis Dependencies & Environment Reproduction

Recipe for recreating the Aegis compiler build environment on another machine (e.g., home PC), using opencode or a terminal. Tested on Windows (win32, PowerShell 5.1).

## Current State (as committed)

- Project root: `D:\opencode\aegis` equivalent (copy the repo contents)
- Compiler crate lives in `compiler/`
- Frontend (lexer/parser/semantic, Phases 1-2): **stdlib only**
- LLVM backend (Phase 3): `inkwell 0.10.0` with feature `llvm22-1` (pulls `llvm-sys 221.x`), matching LLVM 22.1.8
- Rust edition 2024 -> requires **rustc >= 1.85**
- Verified versions: rustc 1.98.1, cargo 1.98.1
- **Mandatory build flag: `-C target-feature=+crt-static`** — see section 2.4. This is already set in `compiler/.cargo/config.toml`.
- Native end-to-end test (`tests/e2e.ps1`) additionally requires `C:\LLVM\bin\clang.exe` + `lld` (included in the MSVC tarball) to link and run the compiled demo object.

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

## 2. Install LLVM (required for Phase 3 backend / inkwell)

The official LLVM Windows **installer** is NOT sufficient: it ships clang/lld but **no `llvm-config.exe`** and only a handful of import libs (`LLVM-C.lib`, `LTO.lib`, `Remarks.lib`) — not the per-component static libs inkwell/llvm-sys need. Use the official **MSVC prebuilt tarball** from the LLVM GitHub release instead.

### 2.1 Download the MSVC prebuilt tarball

```powershell
# LLVM 22.1.8 (must match the inkwell "llvm22-1" feature -> llvm-sys 221)
# Asset: clang+llvm-22.1.8-x86_64-pc-windows-msvc.tar.xz
# URL:  https://github.com/llvm/llvm-project/releases/download/llvmorg-22.1.8/
#       clang+llvm-22.1.8-x86_64-pc-windows-msvc.tar.xz
# (~822 MB, verified at time of writing)
```

Important: the extraction path must contain **no spaces** (llvm-sys probes path strings). Use `C:\LLVM`.

### 2.2 Extract

```powershell
New-Item -ItemType Directory -Path C:\LLVM -Force
tar.exe -xf clang+llvm-22.1.8-x86_64-pc-windows-msvc.tar.xz -C C:\LLVM --strip-components=1
& C:\LLVM\bin\llvm-config.exe --version   # expect: 22.1.8
```

### 2.3 Point llvm-sys at it (persist for all shells)

```powershell
setx LLVM_SYS_221_PREFIX C:\LLVM
$env:LLVM_SYS_221_PREFIX = "C:\LLVM"     # current session too
```

(The `221` in the var name = llvm-sys major; must match the `llvm22-1` feature.)

### 2.4 Build the static-CRT alignment (`crt-static`) -- MANDATORY

The LLVM release binaries are compiled with the **static CRT** (`/MT` -> `libcmt`/`libcpmt`), while Rust defaults to the dynamic CRT (`/MD` -> `msvcrt`). Linking both CRTs into one process causes cross-heap `free()` corruption — `LLVMVerifyModule` then returns a non-null error string whose disposal crashes with `STATUS_ACCESS_VIOLATION`. Fix: build Rust with the static CRT so the whole exe uses one CRT:

```toml
# compiler/.cargo/config.toml  (already committed)
[build]
rustflags = ["-C", "target-feature=+crt-static"]
```

Note: under `crt-static`, llvm-sys emits system libs as `static=X`, and rustc then requires those `.lib` files on its search path. They are **not** in the tarball, so copies of the SDK import libs must be placed in `C:\LLVM\lib` (llvm-sys adds that dir to its link-search):

```powershell
$um64 = "C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\um\x64"
foreach ($l in @('psapi','shell32','ole32','uuid','advapi32','ws2_32','ntdll')) {
  Copy-Item "$um64\$l.lib" "C:\LLVM\lib\$l.lib"
}
```

### 2.5 Missing pieces in the MSVC tarball (two stub workarounds)

(a) **`xml2s.lib`** — `llvm-config --system-libs` lists it (libxml2 was enabled in the MSVC build) but the archive does not ship it. Create an empty COFF lib containing one empty object (an empty file alone is an invalid archive that fails with `LNK1107`):

```powershell
# 1) empty .c -> .obj via clang
Set-Content C:\temp\empty.c '// empty'
& C:\LLVM\bin\clang.exe -c C:\temp\empty.c -o C:\temp\empty.obj
# 2) real MSVC lib.exe with that member (llvm-lib produces a GNU archive MSVC can't read)
$lib = "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Tools\MSVC\14.51.36231\bin\Hostx64\x64\lib.exe"
& $lib /NOLOGO /OUT:C:\LLVM\lib\xml2s.lib C:\temp\empty.obj
```

(b) **Missing target-initializer symbols** — the MSVC archive only ships a subset of backends (x86, ARM, AArch64, RISCV, WebAssembly, BPF, NVPTX). `inkwell` statically references `LLVMInitialize<X>Target*` for every target, so linking an inkwell binary fails with `LNK2019` for AMDGPU/Hexagon/SystemZ/LoongArch/Mips/MSP430/PowerPC/Sparc/XCore/Lanai (55 symbols at LLVM 21/22). Since Aegis only targets x86_64 and these initializers are never invoked, provide empty stubs and merge them into `LLVMSupport.lib` (always linked):

```powershell
# missing_targets.c: `void LLVMInitialize<X><Part>(void){}` for each missing <X>/<Part>
& C:\LLVM\bin\clang.exe -c missing_targets.c -o missing_targets.obj
$lib = "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Tools\MSVC\14.51.36231\bin\Hostx64\x64\lib.exe"
& $lib /NOLOGO /MACHINE:X64 /OUT:C:\LLVM\lib\LLVMSupport.lib C:\LLVM\lib\LLVMSupport.lib missing_targets.obj
# (a maintenance script llvm_toolchain_setup.ps1 is planned to automate 2.4/2.5)
```

Verify with a scratch crate before trusting the environment:

```powershell
cd $env:TEMP; cargo new llvm-smoke; cd llvm-smoke
cargo add inkwell --features llvm22-1
# write main.rs that: Context::create -> module -> fn add(i32,i32) -> verify() -> write_to_memory_buffer(Object)
cargo run   # expect: module.verify() OK and "emit object: N bytes"; a crash = CRT mismatch or missing stub
```

## 3. Crate dependencies

Committed:

| Crate | Version/Feature | Purpose |
|---|---|---|
| `inkwell` | 0.10.0, feature `llvm22-1` | LLVM IR backend (Phase 3) |

Planned (add when their phases start):

| Phase | Crate | Purpose |
|---|---|---|
| S3/S6 | `serde` + `serde_json` | JSON AST wire schema, --json errors, C-WAL records |
| S6 | `tokio` + `tokio-tungstenite` | WebSocket daemon |

Planned add commands (run inside `compiler/` when those phases start):

```powershell
cargo add serde --features derive
cargo add serde_json
cargo add tokio --features full
cargo add tokio-tungstenite
# inkwell MUST match your LLVM install, e.g. (already done):
# cargo add inkwell --features llvm22-1
```

## 4. Recreate & verify the build

```powershell
cd compiler
setx LLVM_SYS_221_PREFIX C:\LLVM   # first time only
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:LLVM_SYS_221_PREFIX = "C:\LLVM"
cargo build
cargo test          # 42 tests expected (14 frontend + 26 semantic + 2 codegen)
cargo run -- --backend-check   # expect: "LLVM backend OK (inkwell llvm22-1, LLVM 22.1.8)" + object bytes + sample IR
cargo run -- ..\examples\demo.aegis --emit-obj ..\examples\demo.o --ir  # compile demo to a COFF object
..\tests\e2e.ps1   # full native link+run (needs clang/lld from C:\LLVM) — positive + requires-violation
```

## 5. Windows-specific notes

- Line endings: source files use CRLF-tolerant lexer (CR skipped at token level); C-WAL will normalize to LF.
- PowerShell 5.1: `&&` is not supported; chain with `; if ($?) { ... }`.
- The `compiler/target/` dir is gitignored by cargo's generated `.gitignore`.
- The daemon's WAL file locking (open question Q3) is assumed Windows-native for now.

## 6. Linux / WSL

The compiler, runtime, and emitted programs are cross-platform; the only
host-specific piece is the default target triple (`codegen::target_triple`)
and the C link driver. Verified on Ubuntu 26.04 (WSL 2, x86_64) with LLVM
22.1.2 and Rust 1.97.1 — 261 tests + the full `tests/e2e.sh` gate pass.

### 6.1 Packages

```bash
sudo apt-get update
sudo apt-get install -y clang-22 lld-22 llvm-22-dev libclang-22-dev liblld-22-dev
sudo apt-get install -y libpolly-22-dev
```

`libpolly-22-dev` is required and easy to miss: `llvm-sys` links LLVM
**statically**, and Ubuntu splits `libPolly.a` out of `llvm-22-dev`, so the
build otherwise fails with `could not find native static library Polly`.

### 6.2 Environment

```bash
export LLVM_SYS_221_PREFIX=/usr/lib/llvm-22   # must match the llvm22-1 feature
export AEGIS_CC=/usr/bin/clang-22             # or /usr/lib/llvm-22/bin/clang
export CLANG=/usr/bin/clang-22                # tests/e2e.sh hand-wired scenarios
```

Do **not** reuse the Windows `compiler/.cargo/config.toml`: its
`-C target-feature=+crt-static` is Windows-CRT-specific (see `AGENTS.md`).

### 6.3 Build & verify

```bash
bash tools/linux-verify.sh        # cargo test + tests/e2e.sh (the Linux gate)
```

From Windows, `tools/wsl-verify.ps1` copies a clean tree into WSL (omitting
`compiler/target` and the Windows-only `compiler/.cargo` config) and runs the
same gate there:

```powershell
.\tools\wsl-verify.ps1
```

## 7. Git state

- Single unified git repository at the project root. The nested `compiler/.git` created by `cargo init` was removed; `compiler/target/` is ignored via the root `.gitignore`.