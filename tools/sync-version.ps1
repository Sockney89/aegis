# sync-version.ps1 - propagate the canonical version (Cargo.toml) to VERSION,
# roadmap header, and other stamped surfaces. Run after a manual edit or by bump-version.ps1.
param([string]$Version = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $Version) {
    $cargo = Get-Content (Join-Path $root "compiler\Cargo.toml") -Raw
    if ($cargo -match 'version\s*=\s*"([^"]+)"') { $Version = $Matches[1] } else { throw "no version in Cargo.toml" }
}
# VERSION file
Set-Content -LiteralPath (Join-Path $root "VERSION") -Value $Version -NoNewline -Encoding ASCII
# roadmap header (post-vX.Y.Z)
$roadmap = Join-Path $root "ROADMAP.md"
if (Test-Path -LiteralPath $roadmap) {
    $r = [IO.File]::ReadAllText($roadmap)
    $r = [regex]::Replace($r, 'post-v\d+\.\d+\.\d+', "post-v$Version")
    [IO.File]::WriteAllText($roadmap, $r, [Text.UTF8Encoding]::new($false))
}
Write-Output "synced version $Version"