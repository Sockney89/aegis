# S5 string benchmark runner (Windows host).
# Times tests/e2e/strbench.aegis micro cases and the wordfreq app,
# printing one result per case. Run before and after representation
# changes to compare.
#
# Usage: & .\tools\bench-str.ps1 [-Compiler <path>] [-WordCount <n>]

param(
    [string]$Compiler = "",
    [int]$WordCount = 3000
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $Compiler) {
    $rel = Join-Path $root "compiler\target\release\aegis.exe"
    $dbg = Join-Path $root "compiler\target\debug\aegis.exe"
    if (Test-Path $rel) { $Compiler = $rel } elseif (Test-Path $dbg) { $Compiler = $dbg }
    else { throw "no aegis binary found; build with cargo build --release (from compiler/)" }
}
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-bench-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null

Write-Output "== Aegis string benchmark =="
Write-Output "compiler : $Compiler"
Write-Output ""

$benchSrc = Join-Path $root "tests\e2e\strbench.aegis"
$benchExe = Join-Path $tmp "strbench.exe"
& $Compiler (Join-Path $root "stdlib\mathstr.aegis") $benchSrc --main Bench::run --emit-exe $benchExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (strbench.aegis) failed" }
$benchOut = & $benchExe
if ($LASTEXITCODE -ne 0) { throw "strbench.exe failed with exit $LASTEXITCODE" }
$benchOut | ForEach-Object { Write-Output $_ }
$ok = $benchOut | Where-Object { $_ -like "*strbench OK*" }
if (-not $ok) { throw "strbench did not report OK" }

Write-Output ""
$wfLib = Join-Path $root "examples\apps\wordfreq\lib.aegis"
$wfMain = Join-Path $root "examples\apps\wordfreq\main.aegis"
$wfExe = Join-Path $tmp "wordfreq.exe"
& $Compiler $wfLib $wfMain --main App::main --emit-exe $wfExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (wordfreq app) failed" }

$vocab = @("alpha","beta","gamma","delta","epsilon","zeta","eta","theta","iota","kappa")
$words = @()
for ($i = 0; $i -lt $WordCount; $i++) {
    $words += $vocab[$i % $vocab.Count] + ($i % 97)
}
$sw = [System.Diagnostics.Stopwatch]::StartNew()
$wfOut = & $wfExe @words
$sw.Stop()
if ($LASTEXITCODE -ne 0) { throw "wordfreq.exe failed with exit $LASTEXITCODE" }
$tokens = ($wfOut | Where-Object { $_ -like "tokens=*" })
Write-Output ("wordfreq({0} tokens): {1}ms  [{2}]" -f $WordCount, $sw.ElapsedMilliseconds, $tokens)

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output ""
Write-Output "bench done"
exit 0
