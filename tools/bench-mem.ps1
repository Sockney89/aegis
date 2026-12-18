# Memory benchmark runner (Windows host): compiles tests/e2e/membench.aegis,
# runs it, samples peak working set and prints it. Compare before/after
# reclamation changes.
#
# Usage: & .\tools\bench-mem.ps1 [-Compiler <path>]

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
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-membench-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null

$exe = Join-Path $tmp "membench.exe"
$outFile = Join-Path $tmp "membench.out"
& $Compiler (Join-Path $root "stdlib\json.aegis") (Join-Path $root "tests\e2e\membench.aegis") --main Bench::run --emit-exe $exe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (membench.aegis) failed" }

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $exe
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$proc = New-Object System.Diagnostics.Process
$proc.StartInfo = $psi
[void]$proc.Start()
$reader = $proc.StandardOutput.ReadToEndAsync()
$peak = 0
while (-not $proc.HasExited) {
    $proc.Refresh()
    if ($proc.WorkingSet64 -gt $peak) { $peak = $proc.WorkingSet64 }
    Start-Sleep -Milliseconds 20
}
$output = $reader.Result
$proc.WaitForExit()
$code = $proc.ExitCode

$output -split "`n" | Where-Object { $_.Trim() -ne "" } | ForEach-Object { Write-Output $_ }
Write-Output ("peak_rss_mb: " + [math]::Round($peak / 1MB, 1))
Write-Output ("exit: " + $code)
if ($code -ne 0) { throw "membench.exe failed with exit $code" }
if ($output -notmatch "membench OK") { throw "membench did not report OK" }

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output "mem bench done"
exit 0
