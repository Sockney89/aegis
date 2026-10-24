# Emit a sha256sum-style checksums file (sorted) for the given artifacts.
#
#   & .\tools\checksums.ps1 -Paths (Get-ChildItem dist\assets -File).FullName `
#                           -Out dist\assets\aegis-checksums.txt
param(
    [Parameter(Mandatory = $true)][string[]]$Paths,
    [string]$Out = "checksums.txt"
)

$ErrorActionPreference = "Stop"

$lines = foreach ($p in $Paths) {
    if (-not (Test-Path -LiteralPath $p)) { throw "missing artifact: $p" }
    $hash = (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash.ToLower()
    $name = Split-Path -Leaf $p
    "$hash  $name"
}
$lines = @($lines | Sort-Object)

$dir = Split-Path -Parent $Out
if ($dir -and -not (Test-Path -LiteralPath $dir)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}
$content = ($lines -join "`n") + "`n"
[IO.File]::WriteAllText($Out, $content, [Text.Encoding]::ASCII)
Write-Output "wrote $Out ($($lines.Count) file(s))"
