# Builds the Windows release assets for one version into dist\assets:
#   aegis-x86_64-pc-windows-msvc.zip   the toolchain archive (bin/ at the root)
#   release.json                       version, target, build time
#   aegis-checksums.txt                sha256 of every asset above
#
#   & .\tools\make-release.ps1 -Version 0.1.0 [-Build]
param(
    [string]$Version = "",
    [switch]$Build,
    [switch]$SkipSmoke,
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$root  = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Version) {
    $cargo = Get-Content (Join-Path $root "compiler\Cargo.toml") -Raw
    if ($cargo -match 'version\s*=\s*"([^"]+)"') { $Version = $Matches[1] } else { throw "no version in Cargo.toml" }
}
& (Join-Path $root "tools\check-version-sync.ps1")
if ($LASTEXITCODE -ne 0) { throw "version sync gate failed" }

$out   = if ($OutDir) { $OutDir } else { Join-Path $root "dist\assets" }
$stage = Join-Path $root "dist\stage-aegis"

if (Test-Path -LiteralPath $out) { Remove-Item -LiteralPath $out -Recurse -Force }
New-Item -ItemType Directory -Path $out -Force | Out-Null

if ($Build) {
    Push-Location (Join-Path $root "compiler")
    try {
        cmd /c "cargo build --release 2>&1"
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    } finally { Pop-Location }
}

& (Join-Path $root "tools\package.ps1") -Version $Version -SkipZip -StageDir $stage
if ($LASTEXITCODE -ne 0) { throw "package.ps1 failed" }

$asset = Join-Path $out "aegis-x86_64-pc-windows-msvc.zip"
Add-Type -AssemblyName System.IO.Compression
$zipStream = [System.IO.File]::Open($asset, [System.IO.FileMode]::CreateNew)
$zip = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($f in Get-ChildItem -LiteralPath $stage -Recurse -File) {
        $rel = $f.FullName.Substring($stage.Length).TrimStart('\', '/').Replace('\', '/')
        $entry = $zip.CreateEntry($rel, [System.IO.Compression.CompressionLevel]::Optimal)
        $src = [System.IO.File]::OpenRead($f.FullName)
        $dst = $entry.Open()
        try { $src.CopyTo($dst) } finally { $dst.Dispose(); $src.Dispose() }
    }
} finally { $zip.Dispose(); $zipStream.Dispose() }

$release = [ordered]@{
    version = $Version
    target  = "x86_64-pc-windows-msvc"
    built   = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
}
$releaseJson = Join-Path $out "release.json"
$release | ConvertTo-Json | Set-Content -LiteralPath $releaseJson -Encoding ASCII

$paths = @(Get-ChildItem -LiteralPath $out -File | ForEach-Object { $_.FullName })
& (Join-Path $root "tools\checksums.ps1") -Paths $paths -Out (Join-Path $out "aegis-checksums.txt")

Write-Output "release assets in $out"
Get-ChildItem -LiteralPath $out -File | ForEach-Object { "  {0,-42} {1,12} bytes" -f $_.Name, $_.Length }

if (-not $SkipSmoke) {
    Write-Output "== package-smoke.ps1 =="
    & (Join-Path $root "tools\package-smoke.ps1") -AssetsDir $out
    if ($LASTEXITCODE -ne 0) { throw "package-smoke.ps1 failed" }
}
