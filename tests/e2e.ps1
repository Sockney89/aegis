$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$compilerDir = Join-Path $root "compiler"
$tmp = Join-Path $env:TEMP "aegis-e2e"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
Remove-Item (Join-Path $tmp "aegis_e2e.exe") -ErrorAction SilentlyContinue

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:LLVM_SYS_221_PREFIX = "C:\LLVM"
$compiler = Join-Path $compilerDir "target\debug\compiler.exe"

if (-not (Test-Path $compiler)) {
    cargo build --manifest-path (Join-Path $compilerDir "Cargo.toml") | Out-Null
}

$obj = Join-Path $tmp "demo.o"
& $compiler (Join-Path $root "examples\demo.aegis") --emit-obj $obj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile failed" }

& "C:\LLVM\bin\clang.exe" --target=x86_64-pc-windows-msvc -c (Join-Path $root "compiler\runtime\runtime.c") -o (Join-Path $tmp "runtime.obj")
& "C:\LLVM\bin\clang.exe" --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\main.c") -o (Join-Path $tmp "main.obj")
if ($LASTEXITCODE -ne 0) { throw "clang compile failed" }

& "C:\LLVM\bin\clang.exe" --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "main.obj") $obj -o (Join-Path $tmp "aegis_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed" }

$exe = Join-Path $tmp "aegis_e2e.exe"
& $exe
if ($LASTEXITCODE -ne 0) { throw "e2e positive run failed with exit $LASTEXITCODE" }

& $exe "fail-requires"
$failCode = $LASTEXITCODE
if ($failCode -eq 90) { throw "requires contract did not abort the call" }

# --- second scenario: state machine + match + List/Str features (test.aegis) ---

$obj2 = Join-Path $tmp "test.o"
& $compiler (Join-Path $root "tests\e2e\test.aegis") --emit-obj $obj2 | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile (test.aegis) failed" }

& "C:\LLVM\bin\clang.exe" --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\testmain.c") -o (Join-Path $tmp "testmain.obj")
if ($LASTEXITCODE -ne 0) { throw "clang compile (testmain.c) failed" }

& "C:\LLVM\bin\clang.exe" --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "testmain.obj") $obj2 -o (Join-Path $tmp "test_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed (test.e2e)" }

$exe2 = Join-Path $tmp "test_e2e.exe"
& $exe2
if ($LASTEXITCODE -ne 0) { throw "e2e (test.aegis) failed with exit $LASTEXITCODE" }

Write-Output "E2E PASSED (positive exit 0, requires violation aborted, features exit 0)"