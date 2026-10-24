# Syncs dist-repo\bucket\aegis.json with a freshly built release: bumps the
# version, rewrites the release-download URLs, and sets the Scoop hash for the
# Windows archive to the exact value recorded in aegis-checksums.txt.
#
#   & .\tools\update-bucket.ps1 -Version 0.1.0
#
# The hash is read from the checksums file (never recomputed) so the manifest
# always matches the published asset byte-for-byte.
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Assets = "",
    [string]$Bucket = ""
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Assets) { $Assets = Join-Path $root "dist\assets" }
if (-not $Bucket) { $Bucket = Join-Path $root "dist-repo\bucket\aegis.json" }

$sums = Join-Path $Assets "aegis-checksums.txt"
if (-not (Test-Path -LiteralPath $sums)) { throw "checksums not found: $sums" }
if (-not (Test-Path -LiteralPath $Bucket)) { throw "bucket manifest not found: $Bucket" }

$m = Select-String -LiteralPath $sums -Pattern '^([a-fA-F0-9]{64})\s+\*?(aegis-x86_64-pc-windows-msvc\.zip)\s*$' | Select-Object -First 1
if (-not $m) { throw "windows zip hash not found in $sums" }
$hash = $m.Matches[0].Groups[1].Value.ToLower()

$text = [IO.File]::ReadAllText($Bucket)
$before = $text

$text = [regex]::Replace($text, '"version":\s*"[^"]*"', '"version": "' + $Version + '"')
$text = [regex]::Replace($text, 'releases/download/v[0-9][^/"]*', 'releases/download/v' + $Version)
$text = [regex]::Replace($text, '("hash":\s*")[a-fA-F0-9]{64}(")', '${1}' + $hash + '${2}')

if ($text -eq $before) {
    Write-Output "bucket unchanged ($Bucket)"
} else {
    [IO.File]::WriteAllText($Bucket, $text, [Text.UTF8Encoding]::new($false))
    Write-Output "updated $Bucket"
    Write-Output "  version: $Version"
    Write-Output "  hash:    $hash"
}
