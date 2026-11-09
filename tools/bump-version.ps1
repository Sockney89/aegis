# bump-version.ps1 - bump the canonical version and sync all surfaces.
param(
    [ValidateSet("patch","minor","major")][string]$Level = "patch",
    [string]$Reason = "",
    [switch]$Tag,
    [switch]$Confirm
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Classify
$suggest = (& (Join-Path $root "tools\classify-changes.ps1")) -join "`n"
$suggestedLevel = "patch"
if ($suggest -match "SUGGESTED LEVEL: (\w+)") { $suggestedLevel = $Matches[1] }

# Never auto-bump to major
if ($Level -eq "major" -and -not $Confirm) {
    throw "MAJOR bump requires -Confirm (user approval). Suggested: $suggestedLevel"
}
# Refuse downgrade below suggestion
$rank = @{ patch=0; minor=1; major=2 }
if ($rank[$Level] -lt $rank[$suggestedLevel]) {
    throw "Requested $Level is below suggested $suggestedLevel; bump to at least $suggestedLevel"
}

# Read current
$cargo = Get-Content (Join-Path $root "compiler\Cargo.toml") -Raw
if ($cargo -notmatch 'version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') { throw "no version" }
$ma=[int]$Matches[1]; $mi=[int]$Matches[2]; $pa=[int]$Matches[3]
switch ($Level) {
    "major" { $ma++; $mi=0; $pa=0 }
    "minor" { $mi++; $pa=0 }
    "patch" { $pa++ }
}
$newVer = "$ma.$mi.$pa"

# Update Cargo.toml
# Only replace the package version (under [package]), not dependency versions.
$cargo = [regex]::Replace($cargo, '(?m)(^\[package\][\s\S]*?^version\s*=\s*")\d+\.\d+\.\d+(")', "`${1}$newVer`${2}", 1)
Set-Content -LiteralPath (Join-Path $root "compiler\Cargo.toml") -Value $cargo -NoNewline

# Sync surfaces
& (Join-Path $root "tools\sync-version.ps1") -Version $newVer
if ($LASTEXITCODE -ne 0) { throw "sync failed" }

# Changelog entry
$changelog = Join-Path $root "CHANGELOG.md"
$entry = "## v$newVer`n`n$Reason`n"
if (Test-Path -LiteralPath $changelog) {
    $existing = [IO.File]::ReadAllText($changelog)
    [IO.File]::WriteAllText($changelog, $entry + "`n" + $existing, [Text.UTF8Encoding]::new($false))
} else {
    [IO.File]::WriteAllText($changelog, $entry, [Text.UTF8Encoding]::new($false))
}

# Regenerate llms
& (Join-Path $root "tools\gen-llms-txt.ps1")
if ($LASTEXITCODE -ne 0) { throw "gen-llms failed" }

# Tag
if ($Tag) {
    Push-Location $root
    try {
        $tag = "v$newVer"
        if (git rev-parse $tag 2>$null) { throw "tag $tag already exists" }
        git tag -a $tag -m "release $tag"
    } finally { Pop-Location }
}

Write-Output "bumped to $newVer"
exit 0
