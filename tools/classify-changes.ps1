# classify-changes.ps1 - suggest a semver bump level based on git diff since last tag.
param([string]$Base = "")
$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $Base) {
        $Base = (git describe --tags --abbrev=0 2>$null)
        if (-not $Base) {
            $Base = (git rev-list --max-parents=0 HEAD 2>$null | Select-Object -First 1)
            if (-not $Base) { $Base = "HEAD~1" }
        }
    }
    $changed = git diff --name-only "$Base..HEAD" 2>$null
    if (-not $changed) { $changed = @() }
    $level = "patch"
    $reasons = @()
    foreach ($f in $changed) {
        if ($f -match 'compiler/src/(parser|ast|semantic|codegen)\.rs') {
            $level = "minor"; $reasons += "compiler frontend/backend changed ($f)"
        }
        if ($f -match 'stdlib/.*\.aegis' -and $f -notmatch 'tests/') {
            $level = "minor"; $reasons += "stdlib module changed/added ($f)"
        }
        if ($f -match '^compiler/runtime/runtime\.c') {
            $level = "minor"; $reasons += "runtime changed ($f)"
        }
    }
    # breaking: removed files or renamed public symbols -> major, but never auto.
    # A deleted module whose file name still exists elsewhere under stdlib/ is a
    # move (e.g. stdlib/db.aegis -> stdlib/db/db.aegis), not a removal.
    $deleted = git diff --name-status "$Base..HEAD" 2>$null |
        Where-Object { $_ -match '^D\s+stdlib/' } |
        Where-Object {
            $rel = ($_ -replace '^D\s+', '')
            $leaf = Split-Path $rel -Leaf
            -not (Get-ChildItem (Join-Path $root 'stdlib') -Recurse -Filter $leaf -File -ErrorAction SilentlyContinue)
        }
    if ($deleted) {
        Write-Output "SUGGESTED LEVEL: major (deleted stdlib module) - REQUIRES USER APPROVAL"
        $deleted | ForEach-Object { Write-Output "  $_" }
        exit 0
    }
    Write-Output "SUGGESTED LEVEL: $level"
    $reasons | Select-Object -Unique | ForEach-Object { Write-Output "  - $_" }
    Write-Output "Base: $Base"
} finally { Pop-Location }
exit 0