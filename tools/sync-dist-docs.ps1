# Mirrors the public documentation tree into dist-repo/ for publishing.
#
#   public-docs/book.toml      -> dist-repo/docs/book.toml
#   public-docs/src/**         -> dist-repo/docs/src/**
#   llms.txt, llms-full.txt    -> dist-repo/ (repo root)
#
# The mirror is one-way: dist-repo/docs is generated and never edited by hand.
# Run from anywhere:  powershell -File tools/sync-dist-docs.ps1

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$pub  = Join-Path $root "public-docs"
$dst  = Join-Path $root "dist-repo"
$dstDocs = Join-Path $dst "docs"

if (-not (Test-Path -LiteralPath (Join-Path $pub "src"))) { throw "public-docs/src missing" }
if (-not (Test-Path -LiteralPath $dst)) { throw "dist-repo missing" }

foreach ($f in "llms.txt", "llms-full.txt") {
    if (-not (Test-Path -LiteralPath (Join-Path $root $f))) {
        throw "$f missing; run tools/gen-llms-txt.ps1 first"
    }
}

if (Test-Path -LiteralPath $dstDocs) { Remove-Item -LiteralPath $dstDocs -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $dstDocs "src") -Force | Out-Null

Copy-Item -LiteralPath (Join-Path $pub "book.toml") -Destination (Join-Path $dstDocs "book.toml")
Copy-Item -Path (Join-Path $pub "src\*") -Destination (Join-Path $dstDocs "src") -Recurse -Force

foreach ($f in "llms.txt", "llms-full.txt") {
    Copy-Item -LiteralPath (Join-Path $root $f) -Destination (Join-Path $dst $f) -Force
}

$count = (Get-ChildItem -Path (Join-Path $dstDocs "src") -Recurse -File).Count
Write-Output "synced public-docs -> dist-repo/docs ($count files) + llms corpora"
