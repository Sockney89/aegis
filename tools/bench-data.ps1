# Data-path benchmark runner (Windows host).
# Times JSON parse/serialize and CSV parse/encode over the stdlib modules,
# printing one result per case. Run before and after data-path changes to
# compare.
#
# Usage: & .\tools\bench-data.ps1 [-Compiler <path>]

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
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-databench-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null

Write-Output "== Aegis data-path benchmark =="
Write-Output "compiler : $Compiler"
Write-Output ""

$benchSrc = Join-Path $root "tests\e2e\databench.aegis"
$benchExe = Join-Path $tmp "databench.exe"
& $Compiler (Join-Path $root "stdlib\strbuf.aegis") (Join-Path $root "stdlib\json.aegis") (Join-Path $root "stdlib\csv.aegis") $benchSrc --main Bench::run --emit-exe $benchExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (databench.aegis) failed" }
$benchOut = & $benchExe
if ($LASTEXITCODE -ne 0) { throw "databench.exe failed with exit $LASTEXITCODE" }
$benchOut | ForEach-Object { Write-Output $_ }
$ok = $benchOut | Where-Object { $_ -like "*databench OK*" }
if (-not $ok) { throw "databench did not report OK" }

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output ""
Write-Output "bench done"
exit 0
