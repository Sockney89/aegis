# check-version-sync.ps1 - verify all version surfaces agree.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Cargo.toml canonical
$cargo = Get-Content (Join-Path $root "compiler\Cargo.toml") -Raw
if ($cargo -notmatch 'version\s*=\s*"([^"]+)"') { throw "no version in Cargo.toml" }
$ver = $Matches[1]

$problems = @()
# VERSION file
$vf = Join-Path $root "VERSION"
if (Test-Path -LiteralPath $vf) {
    $v = [IO.File]::ReadAllText($vf).Trim()
    if ($v -ne $ver) { $problems += "VERSION ($v) != Cargo.toml ($ver)" }
} else {
    $problems += "VERSION file missing"
}
# roadmap header
$rm = Join-Path $root "ROADMAP.md"
if (Test-Path -LiteralPath $rm) {
    $r = [IO.File]::ReadAllText($rm)
    if ($r -notmatch "post-v$([regex]::Escape($ver))") {
        $problems += "ROADMAP.md has no 'post-v$ver' header"
    }
}

if ($problems.Count -gt 0) {
    Write-Output "VERSION SYNC FAILED ($($problems.Count))"
    $problems | ForEach-Object { Write-Output "  FAIL $_" }
    exit 1
}
Write-Output "VERSION SYNC OK ($ver)"
exit 0