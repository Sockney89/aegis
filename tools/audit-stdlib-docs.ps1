# Audit the public stdlib docs against the real stdlib surface.
#
#   .\tools\audit-stdlib-docs.ps1          # report only
#   .\tools\audit-stdlib-docs.ps1 -Strict  # fail on drift
#
# MISSING: a stdlib function that carries a comment in the source (hover text)
#          but is not mentioned anywhere under public-docs/.
# STALE:   a `name(...)` code span in a stdlib doc page that names no stdlib
#          function and no compiler-known symbol.

param(
    [switch]$Strict
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$stdlibDir = Join-Path $root "stdlib"
$docsDir = Join-Path $root "public-docs\src"
$mapFile = Join-Path $root "tools\stdlib-doc-map.txt"

$map = @()
foreach ($line in Get-Content $mapFile) {
    $t = $line.Trim()
    if ($t -eq "" -or $t.StartsWith("#")) { continue }
    $idx = $t.IndexOf("=")
    if ($idx -lt 1) { continue }
    $mod = $t.Substring(0, $idx).Trim()
    $page = $t.Substring($idx + 1).Trim()
    if ($page -eq "INTERNAL") { continue }
    $map += ,@($mod, $page)
}

$docParts = @()
foreach ($f in Get-ChildItem $docsDir -Recurse -Filter *.md) {
    $docParts += (Get-Content -Raw $f.FullName)
}
$allDocs = $docParts -join "`n"

function Find-ModuleFile([string]$name) {
    $p = Join-Path $stdlibDir $name
    if (Test-Path $p) { return $p }
    $p = Join-Path (Join-Path $stdlibDir "db") $name
    if (Test-Path $p) { return $p }
    return $null
}

$known = @{}
$ignored = @{}
$ignoreFile = Join-Path $PSScriptRoot "stdlib-docs-ignore.txt"
if (Test-Path $ignoreFile) {
    foreach ($line in Get-Content $ignoreFile) {
        $t = $line.Trim()
        if ($t -eq "" -or $t.StartsWith("#")) { continue }
        $ignored[$t] = $true
    }
}
$missing = @()
foreach ($entry in $map) {
    $mod = $entry[0]
    $page = $entry[1]
    $file = Find-ModuleFile $mod
    if (-not $file) {
        Write-Host "MISSING MODULE $mod (mapped to $page)"
        continue
    }
    $lines = Get-Content $file
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $t = $lines[$i].Trim()
        if ($t.StartsWith("extern ")) { continue }
        if ($t -notmatch '^(?:pub\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)') { continue }
        $name = $Matches[1]
        $known[$name] = $true
        $documented = $false
        $j = $i
        while ($j -gt 0) {
            $j--
            $prev = $lines[$j].Trim()
            if ($prev.StartsWith("//")) { $documented = $true; break }
            if ($prev.StartsWith("requires ") -or $prev.StartsWith("ensures ") -or $prev.StartsWith("@")) { continue }
            break
        }
        if (-not $documented) { continue }
        $key = "$mod`: $name"
        if ($ignored.ContainsKey($key)) { continue }
        if ($allDocs -notmatch ("\b" + [regex]::Escape($name) + "\b")) {
            $missing += $key
        }
    }
}

$compilerParts = @()
foreach ($f in Get-ChildItem (Join-Path $root "compiler\src") -Recurse -Include *.rs) {
    $compilerParts += (Get-Content -Raw $f.FullName)
}
foreach ($f in Get-ChildItem (Join-Path $root "compiler\runtime") -Recurse -Include *.c, *.h) {
    $compilerParts += (Get-Content -Raw $f.FullName)
}
$compilerText = $compilerParts -join "`n"

$stale = @()
$stdlibDocsDir = Join-Path $docsDir "stdlib"
if (Test-Path $stdlibDocsDir) {
    foreach ($f in Get-ChildItem $stdlibDocsDir -Filter *.md) {
        $text = Get-Content -Raw $f.FullName
        foreach ($m in [regex]::Matches($text, '`([A-Za-z_][A-Za-z0-9_]*)\s*\([^`]*`')) {
            $name = $m.Groups[1].Value
            if ($known.ContainsKey($name)) { continue }
            if ($compilerText -match ("\b" + [regex]::Escape($name) + "\b")) { continue }
            $stale += "$($f.Name): $name"
        }
    }
}
$stale = $stale | Sort-Object -Unique

Write-Host ""
Write-Host "== stdlib functions documented in source but absent from public docs =="
if ($missing.Count -eq 0) {
    Write-Host "none"
} else {
    $missing | ForEach-Object { Write-Host "  $_" }
}
Write-Host ""
Write-Host "== doc call-sites with no stdlib or compiler symbol =="
if ($stale.Count -eq 0) {
    Write-Host "none"
} else {
    $stale | ForEach-Object { Write-Host "  $_" }
}
Write-Host ""

if ($Strict -and ($missing.Count -gt 0 -or $stale.Count -gt 0)) {
    Write-Host "STDLIB DOCS DRIFT: $($missing.Count) missing, $($stale.Count) stale"
    exit 1
}
Write-Host "STDLIB DOCS OK ($($known.Keys.Count) functions checked)"
exit 0
