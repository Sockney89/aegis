# Public-documentation gate: guarantees that only safe, user-facing Markdown can
# reach the published book, the shipped archive, and the AI corpus.
#
#   & .\tools\check-public-docs.ps1
#   & .\tools\check-public-docs.ps1 -Mirror dist-repo
#
# Two layers:
#   1. Allowlist. The page set that publishes is exactly the pages linked from
#      public-docs\src\SUMMARY.md. Any other *.md under public-docs\src is a
#      hard error, so a new internal page cannot slip into the archive/corpus.
#   2. Denylist. Every allowlisted page is scanned with the rules in
#      tools\public-docs-denylist.txt; any match fails the gate with path:line.
#
# With -Mirror <dir>, the generated copy is also scanned: <dir>\docs\src\** and
# <dir>\llms*.txt. Run it before packaging and before publishing.
param(
    [string]$Docs = "",
    [string]$Rules = "",
    [string]$Mirror = ""
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Docs)  { $Docs  = Join-Path $root "public-docs\src" }
if (-not $Rules) { $Rules = Join-Path $root "tools\public-docs-denylist.txt" }

if (-not (Test-Path -LiteralPath $Docs))  { throw "docs dir not found: $Docs" }
if (-not (Test-Path -LiteralPath $Rules)) { throw "rules file not found: $Rules" }

$ruleSet = @()
foreach ($line in [IO.File]::ReadAllLines($Rules)) {
    $t = $line.Trim()
    if ($t -eq "" -or $t.StartsWith("#")) { continue }
    $ruleSet += [pscustomobject]@{ Pattern = $t; Rx = [regex]::new($t) }
}

$summary = Join-Path $Docs "SUMMARY.md"
if (-not (Test-Path -LiteralPath $summary)) { throw "SUMMARY.md not found in $Docs" }

$allow = [System.Collections.Generic.List[string]]::new()
foreach ($m in [regex]::Matches([IO.File]::ReadAllText($summary), '\]\(([^)]+\.md)\)')) {
    $p = $m.Groups[1].Value.Replace('/', '\')
    if ($p -notmatch '^(https?:|#)') { if (-not $allow.Contains($p)) { $allow.Add($p) } }
}

$problems = [System.Collections.Generic.List[string]]::new()

$onDisk = @(Get-ChildItem -LiteralPath $Docs -Recurse -File -Filter *.md)
foreach ($f in $onDisk) {
    $rel = $f.FullName.Substring($Docs.Length).TrimStart('\', '/')
    if ($rel -eq "SUMMARY.md") { continue }
    if (-not $allow.Contains($rel)) { $problems.Add("unlisted page would publish (not in SUMMARY.md): $rel") }
}

$scanned = 0
foreach ($rel in ($allow | Sort-Object)) {
    $full = Join-Path $Docs $rel
    if (-not (Test-Path -LiteralPath $full)) { $problems.Add("SUMMARY.md links a missing page: $rel"); continue }
    $scanned++
    $n = 0
    foreach ($line in [IO.File]::ReadAllLines($full)) {
        $n++
        foreach ($r in $ruleSet) {
            if ($r.Rx.IsMatch($line)) {
                $problems.Add("$rel`:$n [$($r.Pattern)] $($line.Trim())")
            }
        }
    }
}

if ($Mirror) {
    $mir = if ([IO.Path]::IsPathRooted($Mirror)) { $Mirror } else { Join-Path $root $Mirror }
    $mirDocs = Join-Path $mir "docs\src"
    $targets = @()
    if (Test-Path -LiteralPath $mirDocs) { $targets += @(Get-ChildItem -LiteralPath $mirDocs -Recurse -File -Filter *.md) }
    foreach ($c in "llms.txt", "llms-full.txt") {
        $f = Join-Path $mir $c
        if (Test-Path -LiteralPath $f) { $targets += Get-Item -LiteralPath $f }
    }
    foreach ($f in $targets) {
        $n = 0
        foreach ($line in [IO.File]::ReadAllLines($f.FullName)) {
            $n++
            foreach ($r in $ruleSet) {
                if ($r.Rx.IsMatch($line)) {
                    $short = $f.FullName.Replace($mir, '').TrimStart('\', '/')
                    $problems.Add("mirror $short`:$n [$($r.Pattern)] $($line.Trim())")
                }
            }
        }
    }
}

# Stdlib coverage: every stdlib/*.aegis must be mapped to a published page.
$mapFile = Join-Path $root "tools\stdlib-doc-map.txt"
if (Test-Path -LiteralPath $mapFile) {
    $map = @{}
    foreach ($line in [IO.File]::ReadAllLines($mapFile)) {
        $t = $line.Trim()
        if ($t -eq "" -or $t.StartsWith("#")) { continue }
        $parts = $t.Split('=')
        if ($parts.Count -eq 2) { $map[$parts[0].Trim()] = $parts[1].Trim() }
    }
    $stdlibDir = Join-Path $root "stdlib"
    foreach ($f in (Get-ChildItem -LiteralPath $stdlibDir -File -Filter *.aegis)) {
        if (-not $map.ContainsKey($f.Name)) {
            $problems.Add("stdlib module has no doc-map entry: $($f.Name) (add to tools/stdlib-doc-map.txt)")
            continue
        }
        $page = $map[$f.Name]
        if ($page -eq "INTERNAL") { continue }
        $pageRel = "stdlib\$page"
        if (-not $allow.Contains($pageRel)) {
            $problems.Add("stdlib doc page not listed in SUMMARY.md: $pageRel (for $($f.Name))")
        }
        $pageFull = Join-Path $Docs $pageRel
        if (-not (Test-Path -LiteralPath $pageFull)) {
            $problems.Add("stdlib doc page missing on disk: $pageRel (for $($f.Name))")
        }
    }
}

if ($problems.Count -gt 0) {
    Write-Output "PUBLIC DOCS FAILED ($($problems.Count) problem(s))"
    $problems | ForEach-Object { Write-Output "  FAIL $_" }
    exit 1
}

Write-Output "PUBLIC DOCS OK ($scanned page(s), $($ruleSet.Count) rule(s)$(if ($Mirror) { ', mirror scanned' }))"

exit 0
