# Runs a calculator executable against the shared behavior cases so a new
# implementation can be diffed against the reference (examples/calc.aegis).
#
#   .\tools\check-calc.ps1 -Exe <path\to\calc.exe>
#
# Cases live in tools/calc-cases.txt as `expr|expected`; an expected value of
# `error` matches any output beginning with "error".

param([Parameter(Mandatory = $true)][string]$Exe)

$ErrorActionPreference = "Stop"
if (-not (Test-Path -LiteralPath $Exe)) { throw "no executable at $Exe" }

$casesPath = Join-Path $PSScriptRoot "calc-cases.txt"
$cases = Get-Content -LiteralPath $casesPath | Where-Object { $_ -and -not $_.TrimStart().StartsWith("#") }

$pass = 0
$fail = 0
foreach ($line in $cases) {
    $parts = $line -split '\|', 2
    if ($parts.Count -lt 2) { continue }
    $expr = $parts[0].Trim()
    $want = $parts[1].Trim()
    # Pass the whole expression as a single argument: this works for both CLI
    # contracts (join-all-argv, or one expression per argv).
    $argv = @($expr)
    $raw = ((& $Exe @argv 2>&1) | Out-String)
    # Score the last non-empty line, so a banner or an `expr = result` echo is
    # tolerated; a value must be the whole line or follow `= `/whitespace.
    $lines = @($raw -split "\r?\n" | Where-Object { $_.Trim().Length -gt 0 })
    $last = if ($lines.Count -gt 0) { $lines[-1].Trim() } else { "" }
    $ok = if ($want -eq "error") {
        $last -match "error"
    } else {
        ($last -eq $want) -or ($last -match ("(=|\s)" + [regex]::Escape($want) + "$"))
    }
    if ($ok) {
        $pass++
        Write-Output ("PASS  {0,-26} => {1}" -f $expr, $last)
    } else {
        $fail++
        Write-Output ("FAIL  {0,-26} => {1}   (want {2})" -f $expr, $last, $want)
    }
}
Write-Output ("--- {0} passed, {1} failed ---" -f $pass, $fail)
if ($fail -gt 0) { exit 1 }
