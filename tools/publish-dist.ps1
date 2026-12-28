# Refreshes the public docs corpus in this repository.
#
# The docs tree (docs/) is the single public source. This script regenerates the
# llms corpora and runs the docs sync gate. There is no separate dist repo.
#
# Run from anywhere:
#   powershell -File tools/publish-dist.ps1
param(
    [string]$Message = "",
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

Write-Output "== gen-llms-txt.ps1 =="
& (Join-Path $root "tools\gen-llms-txt.ps1")
if (-not $?) { throw "gen-llms-txt.ps1 failed" }

Write-Output "== check-docs-sync.ps1 =="
& (Join-Path $root "tools\check-docs-sync.ps1")
if (-not $?) { throw "docs sync gate failed" }

Write-Output ""
Write-Output "docs corpus refreshed."