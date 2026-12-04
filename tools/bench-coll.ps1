# W3 collection benchmark runner (Windows host).
# Times tests/e2e/collbench.aegis micro cases, printing one result per case.
# Run before and after collection work to compare.
#
# Usage: & .\tools\bench-coll.ps1 [-Compiler <path>]

param(
    [string]$Compiler = ""
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $Compiler) {
    $rel = Join-Path $root "compiler\target\release\aegis.exe"
    $dbg = Join-Path $root "compiler\target\debug\aegis.exe"
    if (Test-Path $rel) { $Compiler = $rel } elseif (Test-Path $dbg) { $Compiler = $dbg }
    else { throw "no aegis binary found; build with cargo build --release (from compiler/)" }
}
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-collbench-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null

Write-Output "== Aegis collection benchmark =="
Write-Output "compiler : $Compiler"
Write-Output ""

$benchSrc = Join-Path $root "tests\e2e\collbench.aegis"
$benchExe = Join-Path $tmp "collbench.exe"
& $Compiler $benchSrc --main Bench::run --emit-exe $benchExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (collbench.aegis) failed" }
$benchOut = & $benchExe
if ($LASTEXITCODE -ne 0) { throw "collbench.exe failed with exit $LASTEXITCODE" }
$benchOut | ForEach-Object { Write-Output $_ }
$ok = $benchOut | Where-Object { $_ -like "*collbench OK*" }
if (-not $ok) { throw "collbench did not report OK" }

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output ""
Write-Output "bench done"
exit 0
