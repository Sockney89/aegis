# Region prototype benchmark runner (Windows host): compiles
# tests/e2e/regionbench.aegis, runs the plain and region modes, and samples
# peak working set for each. Compare the two peaks: region memory should stay
# flat while plain grows with the iteration count.
#
# Usage: & .\tools\bench-region.ps1 [-Compiler <path>] [-N <iterations>]

param(
    [string]$Compiler = "",
    [int]$N = 20000
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $Compiler) {
    $rel = Join-Path $root "compiler\target\release\aegis.exe"
    $dbg = Join-Path $root "compiler\target\debug\aegis.exe"
    if (Test-Path $rel) { $Compiler = $rel } elseif (Test-Path $dbg) { $Compiler = $dbg }
    else { throw "no aegis binary found; build with cargo build --release (from compiler/)" }
}
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-regionbench-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tmp | Out-Null

$exe = Join-Path $tmp "regionbench.exe"
& $Compiler (Join-Path $root "tests\e2e\regionbench.aegis") --main Bench::run --emit-exe $exe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (regionbench.aegis) failed" }

foreach ($mode in @("plain", "region")) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
    $psi.Arguments = "$mode $N"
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
    if ($proc.ExitCode -ne 0) { throw "regionbench $mode failed with exit $($proc.ExitCode)" }
    $line = ($output -split "`n" | Where-Object { $_ -match "regionbench mode=" } | Select-Object -First 1).Trim()
    Write-Output ("{0,-6} : peak_rss_mb={1,-6} {2}" -f $mode, [math]::Round($peak / 1MB, 1), $line)
    if ($output -notmatch "regionbench OK") { throw "regionbench $mode did not report OK" }
}

Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
Write-Output "region bench done"
exit 0
