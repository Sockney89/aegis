# Publishes dist-repo/ to the public aegis-dist repository.
#
# Regenerates the llms corpora, enforces the public-docs sanitization gate,
# mirrors public-docs/src into dist-repo/docs, then clones the public repo,
# mirrors dist-repo/ into it (including deletions), commits, and pushes.
#
# Run from anywhere:
#   powershell -File tools/publish-dist.ps1 -DryRun
#   powershell -File tools/publish-dist.ps1 -Message "release v0.1.0"
#
# The gate (check-public-docs.ps1) must pass on both the source tree and the
# mirror before anything is pushed; -DryRun stops after staging and prints the
# would-be commit.
param(
    [string]$Message = "",
    [string]$Remote = "https://github.com/Sockney89/aegis-dist.git",
    [string]$Branch = "main",
    [string]$WorkDir = (Join-Path ([IO.Path]::GetTempPath()) "aegis-dist-publish"),
    [switch]$DryRun
)

# Native tools (git) write progress to stderr; under PowerShell 5.1 that would
# be a terminating error with ErrorActionPreference=Stop. Use Continue and check
# exit codes explicitly instead.
$ErrorActionPreference = "Continue"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$dist = Join-Path $root "dist-repo"

if (-not (Test-Path -LiteralPath $dist)) { throw "dist-repo/ missing" }
if (Test-Path -LiteralPath (Join-Path $dist ".git")) {
    throw "dist-repo/ is itself a git repo; expected a plain mirror directory"
}

Write-Output "== gen-llms-txt.ps1 =="
& (Join-Path $root "tools\gen-llms-txt.ps1")
if (-not $?) { throw "gen-llms-txt.ps1 failed" }

Write-Output "== check-public-docs.ps1 (source) =="
& (Join-Path $root "tools\check-public-docs.ps1")
if (-not $?) { throw "public-docs gate failed; refusing to publish" }

Write-Output "== sync-dist-docs.ps1 =="
& (Join-Path $root "tools\sync-dist-docs.ps1")
if (-not $?) { throw "sync-dist-docs.ps1 failed" }

Write-Output "== check-public-docs.ps1 (mirror) =="
& (Join-Path $root "tools\check-public-docs.ps1") -Mirror $dist
if (-not $?) { throw "mirror gate failed; refusing to publish" }

if (Test-Path -LiteralPath $WorkDir) {
    if (Test-Path -LiteralPath (Join-Path $WorkDir ".git")) {
        Write-Output "== git fetch (existing clone) =="
        & git -C $WorkDir fetch --prune origin
        if ($LASTEXITCODE -ne 0) { throw "git fetch failed" }
        & git -C $WorkDir checkout -B $Branch "origin/$Branch"
        if ($LASTEXITCODE -ne 0) { throw "git checkout failed" }
        & git -C $WorkDir reset --hard "origin/$Branch"
        if ($LASTEXITCODE -ne 0) { throw "git reset failed" }
    } else {
        throw "work dir '$WorkDir' exists but is not a git clone; remove it and retry"
    }
} else {
    Write-Output "== git clone =="
    & git clone --branch $Branch $Remote $WorkDir
    if ($LASTEXITCODE -ne 0) { throw "git clone failed ($LASTEXITCODE)" }
}

Write-Output "== mirror dist-repo -> clone =="
& git -C $WorkDir config core.autocrlf false
& git -C $WorkDir config core.eol lf
& robocopy $dist $WorkDir /MIR /XD ".git" /NFL /NDL /NJH /NJS /NP
$rc = $LASTEXITCODE
if ($rc -ge 8) { throw "robocopy mirror failed (exit $rc)" }

Write-Output "== git status =="
& git -C $WorkDir add -A
if ($LASTEXITCODE -ne 0) { throw "git add failed ($LASTEXITCODE)" }

$changes = (& git -C $WorkDir status --porcelain)
if (-not $changes) {
    Write-Output "no changes: public repo already up to date"
    return
}

Write-Output $changes

if (-not $Message) {
    $stamp = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd")
    $Message = "sync from aegis main ($stamp)"
}

if ($DryRun) {
    Write-Output ""
    Write-Output "dry run: would commit '$Message' and push to $Remote ($Branch)"
    return
}

& git -C $WorkDir commit -m $Message
if ($LASTEXITCODE -ne 0) { throw "git commit failed" }

& git -C $WorkDir push origin "HEAD:$Branch"
if ($LASTEXITCODE -ne 0) { throw "git push failed" }

Write-Output ""
Write-Output "published to $Remote ($Branch): $Message"
