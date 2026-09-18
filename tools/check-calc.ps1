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
    $argv = @($expr -split '\s+')
    $got = ((& $Exe @argv 2>&1) | Out-String).Trim()
    $ok = if ($want -eq "error") { $got.StartsWith("error") } else { $got -eq $want }
    if ($ok) {
        $pass++
        Write-Output ("PASS  {0,-26} => {1}" -f $expr, $got)
    } else {
        $fail++
        Write-Output ("FAIL  {0,-26} => {1}   (want {2})" -f $expr, $got, $want)
    }
}
Write-Output ("--- {0} passed, {1} failed ---" -f $pass, $fail)
if ($fail -gt 0) { exit 1 }
