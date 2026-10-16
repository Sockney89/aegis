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
    [string]$NotesFile = "",
    [string]$Title = "",
    [switch]$Draft
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $Assets)) { throw "assets dir not found: $Assets" }
$files = @(Get-ChildItem -LiteralPath $Assets -File | ForEach-Object { $_.FullName })
if ($files.Count -eq 0) { throw "no assets in $Assets" }

if (-not $Title) { $Title = "Aegis $Tag" }

$ghArgs = @("release", "create", $Tag, "--repo", $Repo, "--title", $Title)
if ($NotesFile) { $ghArgs += @("--notes-file", $NotesFile) }
else            { $ghArgs += @("--notes", "Aegis $Tag") }
if ($Draft) { $ghArgs += "--draft" }
$ghArgs += $files

& gh @ghArgs
if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
