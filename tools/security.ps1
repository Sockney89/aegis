# Security / supply-chain gate for the Aegis toolchain.
#
# Runs entirely with the cargo already on the box. It applies the closed-source
# license policy directly from `cargo metadata`, so it works even when
# cargo-deny / cargo-audit are not installed; when those tools ARE present it
# also runs `cargo deny check` and `cargo audit`.
#
# Checks:
#   1. License policy   - every dependency license is on the allow-list.
#   2. Third-party list - NOTICE crate table matches compiler/Cargo.lock.
#   3. cargo-deny       - licenses / bans / advisories / sources (if installed).
#   4. cargo-audit      - RUSTSEC advisories (if installed).
#   5. Leak scan        - a staged dist contains no dev-only tooling.
#
# Usage: & .\tools\security.ps1 [-StageDir C:\aegis] [-RequireTools]
#   -StageDir      scan a packaged distribution for dev-tool leakage
#   -RequireTools  fail (instead of warn) when cargo-deny/cargo-audit are absent

param(
    [string]$StageDir = "",
    [switch]$RequireTools
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$compiler = Join-Path $root "compiler"
$notice = Join-Path $root "NOTICE"

$allow = @(
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unlicense",
    "0BSD", "CC0-1.0", "Unicode-3.0"
)

$problems = New-Object System.Collections.Generic.List[string]

function Test-LicenseLeaf($leaf) {
    foreach ($a in $allow) { if ($leaf.Trim() -ieq $a) { return $true } }
    return $false
}

$script:ltokens = @()
$script:li = 0

function Get-LicenseTokens($expr) {
    $e = $expr -replace '\(', ' ( ' -replace '\)', ' ) '
    return @($e -split '\s+' | Where-Object { $_ -ne '' })
}

function Peek-LicToken { if ($script:li -lt $script:ltokens.Count) { return $script:ltokens[$script:li] } return $null }

function Read-LicToken {
    $t = Peek-LicToken
    $script:li++
    return $t
}

function Parse-LicAtom {
    $t = Read-LicToken
    if ((Peek-LicToken) -ieq 'WITH') {
        Read-LicToken | Out-Null
        $ex = Read-LicToken
        return "$t WITH $ex"
    }
    return $t
}

function Parse-LicFactor {
    if ((Peek-LicToken) -eq '(') {
        Read-LicToken | Out-Null
        $v = Parse-LicOr
        if ((Peek-LicToken) -ne ')') { throw "unbalanced license expression" }
        Read-LicToken | Out-Null
        return $v
    }
    return (Test-LicenseLeaf (Parse-LicAtom))
}

function Parse-LicAnd {
    $v = Parse-LicFactor
    while ((Peek-LicToken) -ieq 'AND') {
        Read-LicToken | Out-Null
        $v2 = Parse-LicFactor
        $v = $v -and $v2
    }
    return $v
}

function Parse-LicOr {
    $v = Parse-LicAnd
    while ((Peek-LicToken) -ieq 'OR') {
        Read-LicToken | Out-Null
        $v2 = Parse-LicAnd
        $v = $v -or $v2
    }
    return $v
}

function Test-LicenseExpr($expr) {
    if ([string]::IsNullOrWhiteSpace($expr)) { return $false }
    $script:ltokens = @(Get-LicenseTokens $expr)
    $script:li = 0
    try {
        $r = Parse-LicOr
        if ($script:li -ne $script:ltokens.Count) { return $false }
        return [bool]$r
    } catch {
        return $false
    }
}

Write-Output "== license policy =="
$meta = cargo metadata --format-version=1 --manifest-path (Join-Path $compiler "Cargo.toml") 2>$null | ConvertFrom-Json
$pkgs = $meta.packages | Where-Object { $_.name -ne "compiler" }
foreach ($p in $pkgs) {
    if ([string]::IsNullOrWhiteSpace($p.license)) {
        if ($p.publish -contains $false) { continue }
        $problems.Add("no license: $($p.name) $($p.version)")
        Write-Output "  MISSING  $($p.name) $($p.version)"
        continue
    }
    if (Test-LicenseExpr $p.license) {
        Write-Output "  ok       $($p.name) $($p.version)  [$($p.license)]"
    } else {
        $problems.Add("disallowed license: $($p.name) $($p.version) [$($p.license)]")
        Write-Output "  DENIED   $($p.name) $($p.version)  [$($p.license)]"
    }
}

Write-Output "== NOTICE freshness =="
if (-not (Test-Path -LiteralPath $notice)) {
    $problems.Add("missing NOTICE file")
    Write-Output "  MISSING  NOTICE"
} else {
    $noticeText = Get-Content -LiteralPath $notice -Raw
    $seen = @{}
    foreach ($line in ($noticeText -split "`n")) {
        if ($line -match '^\s{2}([a-z0-9][a-z0-9_-]*)\s{2,}(.+)$') {
            $seen[$Matches[1]] = $Matches[2].Trim()
        }
    }
    foreach ($p in $pkgs) {
        if (-not $seen.ContainsKey($p.name)) {
            $problems.Add("NOTICE missing crate: $($p.name)")
            Write-Output "  MISSING  $($p.name)"
        }
    }
    foreach ($name in $seen.Keys) {
        if (-not ($pkgs | Where-Object { $_.name -eq $name })) {
            $problems.Add("NOTICE lists stale crate: $name")
            Write-Output "  STALE    $name"
        }
    }
    if (-not $problems) { Write-Output "  ok       NOTICE matches Cargo.lock" }
}

function Invoke-Tool($name, $toolArgs) {
    $cmd = Get-Command $name -ErrorAction SilentlyContinue
    if (-not $cmd) {
        if ($RequireTools) { $problems.Add("required tool missing: $name") }
        else { Write-Output "  SKIP     $name not installed" }
        return
    }
    Write-Output "  running  $name $toolArgs"
    $prev = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $toolOut = & $name @toolArgs 2>&1
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
    $toolOut | ForEach-Object { Write-Output ([string]$_) }
    if ($code -ne 0) { $problems.Add("$name reported problems") }
}

Write-Output "== cargo-deny =="
Invoke-Tool "cargo-deny" @("--manifest-path", (Join-Path $compiler "Cargo.toml"), "check", "licenses", "bans", "sources")

Write-Output "== cargo-audit =="
Invoke-Tool "cargo-audit" @("audit", "--file", (Join-Path $compiler "Cargo.lock"))

if ($StageDir -ne "") {
    Write-Output "== dist leak scan =="
    $devTools = @("deny", "audit", "fuzz", "nextest", "about", "flamegraph", "samply",
                  "valgrind", "perf", "heaptrack", "dhat", "cargo-tarpaulin", "miri",
                  "criterion", "dr memory", "appverif")
    if (-not (Test-Path -LiteralPath $StageDir)) {
        $problems.Add("stage dir does not exist: $StageDir")
    } else {
        $hits = @()
        Get-ChildItem -LiteralPath $StageDir -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension -ine '.md' } | ForEach-Object {
            foreach ($t in $devTools) {
                if ($_.Name -like "*$t*") { $hits += $_.FullName; break }
            }
        }
        if ($hits.Count -gt 0) {
            foreach ($h in $hits) { $problems.Add("dev tool leaked into dist: $h") }
            $hits | ForEach-Object { Write-Output "  LEAK     $_" }
        } else {
            Write-Output "  ok       no dev-only tooling in $StageDir"
        }
        foreach ($required in @("LICENSE", "NOTICE")) {
            if (-not (Test-Path -LiteralPath (Join-Path $StageDir $required))) {
                $problems.Add("dist missing $required")
                Write-Output "  MISSING  $required"
            } else {
                Write-Output "  ok       $required present"
            }
        }
    }
}

Write-Output ""
if ($problems.Count -gt 0) {
    Write-Output "SECURITY FAILED ($($problems.Count) problem(s)):"
    $problems | ForEach-Object { Write-Output "  - $_" }
    exit 1
}
Write-Output "SECURITY PASSED"
