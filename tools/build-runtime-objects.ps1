# Build prebuilt runtime objects for supported targets (Windows host)
# Supported: x86_64-pc-windows-msvc (COFF .obj)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$runtimeSrc = Join-Path $repoRoot "compiler\runtime\runtime.c"
$prebuiltDir = Join-Path $repoRoot "compiler\runtime\prebuilt"

if (!(Test-Path $prebuiltDir)) {
    New-Item -ItemType Directory -Path $prebuiltDir | Out-Null
}

# x86_64-pc-windows-msvc. Use the same clang driver and static CRT mode as
# the emitted-program link path; cl.exe is not a supported runtime builder.
$winMsvcObj = Join-Path $prebuiltDir "runtime-x86_64-pc-windows-msvc.obj"
Write-Host "Building $winMsvcObj"

$cc = $env:AEGIS_CC
if ([string]::IsNullOrWhiteSpace($cc)) {
    $cc = "C:\LLVM\bin\clang.exe"
}
$cmd = @(
    "--target=x86_64-pc-windows-msvc",
    "-c",
    "-O2",
    "-fms-runtime-lib=static",
    $runtimeSrc,
    "-o",
    $winMsvcObj
)

& $cc @cmd 2>&1
if ($LASTEXITCODE -ne 0) {
    throw "Failed to build Windows runtime object (exit $LASTEXITCODE); set AEGIS_CC to clang"
}

Write-Host "Built prebuilt runtime objects in $prebuiltDir"
Get-ChildItem $prebuiltDir -Filter "runtime-*" | Format-Table Name, Length

# Generate companion metadata for runtime provenance validation. The ABI
# version is read from runtime.c so the metadata can never drift from it.
$abiVersion = (Select-String -Path (Join-Path $repoRoot "compiler\runtime\runtime.c") -Pattern '#define AEGIS_RUNTIME_ABI_VERSION (\d+)').Matches[0].Groups[1].Value
$metaWin = @"
{
    "target": "x86_64-pc-windows-msvc",
    "abi_version": $abiVersion,
    "runtime_c": "runtime.c",
    "build_mode": "clang -O2 (prebuilt)"
}
"@
Set-Content -LiteralPath (Join-Path $prebuiltDir "runtime-x86_64-pc-windows-msvc.obj.json") -Value $metaWin -Encoding Ascii
