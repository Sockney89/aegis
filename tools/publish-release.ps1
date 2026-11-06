# Creates a GitHub release in the public distribution repo and uploads every
# file in -Assets. Uses the gh CLI's current auth (or GH_TOKEN when set).
#
#   & .\tools\publish-release.ps1 -Tag v0.1.0 -Assets dist\assets -Draft
#
# Notes are never generated from the public repo's history (that would not
# reflect the private source). Pass -NotesFile, or a one-line default is used.
param(
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$Assets,
    [string]$Repo = "Sockney89/aegis-dist",
    [Parameter(Mandatory = $true)][string]$NotesFile,
    [string]$Title = "",
    [switch]$Draft
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $Assets)) { throw "assets dir not found: $Assets" }
$files = @(Get-ChildItem -LiteralPath $Assets -File | ForEach-Object { $_.FullName })
if ($files.Count -eq 0) { throw "no assets in $Assets" }

if (-not $Title) { $Title = "Aegis $Tag" }

# Validate notes: must not reference internal politics.
$notesText = [IO.File]::ReadAllText($NotesFile)
$forbidden = @("doc gen", "docs sync", "gate", "pre-commit", "check-docs", "classify-changes", "bump-version", "AGENTS.md", "prelude")
foreach ($kw in $forbidden) {
    if ($notesText -match [regex]::Escape($kw)) {
        throw "release notes contain forbidden internal reference: '$kw'"
    }
}

$ghArgs = @("release", "create", $Tag, "--repo", $Repo, "--title", $Title, "--notes-file", $NotesFile)
if ($Draft) { $ghArgs += "--draft" }
$ghArgs += $files

& gh @ghArgs
if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
