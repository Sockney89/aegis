# check-docs-sync.ps1 - one-shot documentation freshness gate.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

& (Join-Path $root "tools\check-version-sync.ps1")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

& (Join-Path $root "tools\check-public-docs.ps1")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

& (Join-Path $root "tools\gen-llms-txt.ps1") -Check
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

& (Join-Path $PSScriptRoot "audit-stdlib-docs.ps1") -Strict
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# ROADMAP coverage: every stdlib module's basename must appear in ROADMAP.md
$roadmap = Join-Path $root "ROADMAP.md"
$missing = @()
foreach ($f in (Get-ChildItem -LiteralPath (Join-Path $root "stdlib") -File -Filter *.aegis)) {
    $base = $f.BaseName
    if (-not (Select-String -Path $roadmap -Pattern $base -Quiet)) {
        $missing += $base
    }
}
if ($missing.Count -gt 0) {
    Write-Output "ROADMAP COVERAGE FAILED: $($missing.Count) module(s) not mentioned in ROADMAP.md"
    $missing | ForEach-Object { Write-Output "  FAIL $_" }
    exit 1
}
Write-Output "DOCS SYNC OK"
exit 0