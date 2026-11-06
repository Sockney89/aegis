# One-shot release driver: build both platform archives, checksum them, smoke
# test the real artifacts, and (optionally) publish to the public dist repo.
#
#   & .\tools\release.ps1 -Version 0.1.0 -Build
#   & .\tools\release.ps1 -Version 0.1.0 -Publish
#   & .\tools\release.ps1 -Version 0.1.0 -SkipLinux -SkipSmoke
#
# Steps:
#   0. check-public-docs.ps1 -> fail fast if the public docs leak internals
#   1. make-release.ps1   -> Windows zip + release.json (checksums/smoke deferred)
#   2. WSL: linux-build-from-win.sh -> Linux tarball copied into dist/assets
#   3. regenerate aegis-checksums.txt over every asset
#   4. package-smoke.ps1 (Windows) + package-smoke.sh (WSL) verify + install
#   5. publish-release.ps1 + publish-dist.ps1 (only with -Publish)
param(
    [string]$Version = "",
    [switch]$Build,
    [switch]$SkipLinux,
    [switch]$SkipSmoke,
    [switch]$Publish,
    [switch]$Draft,
    [switch]$SkipDist,
    [string]$NotesFile = ""
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Version) {
    $cargo = Get-Content (Join-Path $root "compiler\Cargo.toml") -Raw
    if ($cargo -match 'version\s*=\s*"([^"]+)"') { $Version = $Matches[1] } else { throw "no version in Cargo.toml" }
}
& (Join-Path $root "tools\check-version-sync.ps1")
if ($LASTEXITCODE -ne 0) { throw "version sync gate failed" }
$assets = Join-Path $root "dist\assets"
$tags = "v$Version"

if ($root -notmatch '^[A-Za-z]:\\') {
    throw "release: repo path '$root' is not a drive-letter path"
}
$repoWsl = '/mnt/' + $root.Substring(0, 1).ToLower() + $root.Substring(2).Replace('\', '/')
$assetsWsl = "$repoWsl/dist/assets"

Write-Output "== check-public-docs.ps1 =="
& (Join-Path $root "tools\check-public-docs.ps1")
if (-not $?) { throw "public-docs gate failed" }

Write-Output "== make-release.ps1 (Windows) =="
& (Join-Path $root "tools\make-release.ps1") -Version $Version -Build:$Build -SkipSmoke

if (-not $SkipLinux) {
    Write-Output "== linux-build-from-win.sh (WSL) =="
    & wsl -e bash "$repoWsl/tools/linux-build-from-win.sh" $Version
    if ($LASTEXITCODE -ne 0) { throw "linux packaging failed" }
}

Write-Output "== checksums =="
$paths = @(Get-ChildItem -LiteralPath $assets -File | Where-Object { $_.Name -ne 'aegis-checksums.txt' } | ForEach-Object { $_.FullName })
& (Join-Path $root "tools\checksums.ps1") -Paths $paths -Out (Join-Path $assets "aegis-checksums.txt")

if (-not $SkipSmoke) {
    Write-Output "== package-smoke.ps1 (Windows) =="
    & (Join-Path $root "tools\package-smoke.ps1") -AssetsDir $assets
    if ($LASTEXITCODE -ne 0) { throw "package-smoke.ps1 failed" }

    if (-not $SkipLinux) {
        Write-Output "== package-smoke.sh (WSL) =="
        & wsl -e bash -lc "export AEGIS_CC=/usr/lib/llvm-22/bin/clang; bash '$repoWsl/tools/package-smoke.sh' --assets '$assetsWsl'"
        if ($LASTEXITCODE -ne 0) { throw "package-smoke.sh failed" }
    }
}

if ($Publish) {
    Write-Output "== update-bucket.ps1 =="
    & (Join-Path $root "tools\update-bucket.ps1") -Version $Version -Assets $assets
    if (-not $?) { throw "update-bucket.ps1 failed" }

    Write-Output "== publish-release.ps1 =="
    $pubArgs = @{ Tag = $tags; Assets = $assets }
    if ($NotesFile) { $pubArgs["NotesFile"] = $NotesFile }
    if ($Draft) { $pubArgs["Draft"] = $true }
    & (Join-Path $root "tools\publish-release.ps1") @pubArgs
    if (-not $?) { throw "publish-release.ps1 failed" }

    if (-not $NotesFile) {
        throw "release requires -NotesFile (release notes are mandatory)"
    }

    if (-not $SkipDist) {
        Write-Output "== publish-dist.ps1 =="
        & (Join-Path $root "tools\publish-dist.ps1") -Message "release $tags"
        if (-not $?) { throw "publish-dist.ps1 failed" }
    }
    Write-Output ""
    Write-Output "published $tags."
} else {
    Write-Output ""
    Write-Output "publish held: re-run with -Publish to cut $tags."
}
