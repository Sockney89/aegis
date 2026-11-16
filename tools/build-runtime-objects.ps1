# Build prebuilt runtime objects for supported targets (Windows host)
# Supported: x86_64-pc-windows-msvc (COFF .obj)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$runtimeSrc = Join-Path $repoRoot "compiler\runtime\runtime.c"
$prebuiltDir = Join-Path $repoRoot "compiler\runtime\prebuilt"

if (!(Test-Path $prebuiltDir)) {
    New-Item -ItemType Directory -Path $prebuiltDir | Out-Null
}

# x86_64-pc-windows-msvc
$winMsvcObj = Join-Path $prebuiltDir "runtime-x86_64-pc-windows-msvc.obj"
Write-Host "Building $winMsvcObj"

$cl = $env:AEGIS_CL
if ([string]::IsNullOrWhiteSpace($cl)) {
    $cl = "cl.exe"
}

$cmd = @(
    "$cl",
    "/nologo",
    "/c",
    "/O2",
    "/MT",
    "/D_CRT_SECURE_NO_WARNINGS",
    "`"$runtimeSrc`"",
    "/Fo`"$winMsvcObj`""
)

& cmd /c ($cmd -join " ") 2>&1
if ($LASTEXITCODE -ne 0) {
    throw "Failed to build Windows MSVC runtime object (exit $LASTEXITCODE)"
}

Write-Host "Built prebuilt runtime objects in $prebuiltDir"
Get-ChildItem $prebuiltDir -Filter "runtime-*" | Format-Table Name, Length

# Generate companion metadata for runtime provenance validation.
$metaWin = @"
{
    "target": "x86_64-pc-windows-msvc",
    "abi_version": 1,
    "runtime_c": "runtime.c",
    "build_mode": "clang -O2 (prebuilt)"
}
"@
Set-Content -LiteralPath (Join-Path $prebuiltDir "runtime-x86_64-pc-windows-msvc.obj.json") -Value $metaWin -Encoding UTF8