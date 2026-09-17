# Packages the Aegis toolchain into a relocatable distribution:
#
#   dist/Aegis-<version>/
#     bin/            compiler.exe, aegis-daemon.exe, aegis-ws.exe, aegis-mcp.exe
#     runtime/        runtime.c (the C runtime, compiled into each exe at link time)
#     stdlib/         the in-Aegis seed modules
#     docs/src/       markdown spec (the MCP --docs resource tree)
#     llms.txt
#     llms-full.txt   the AI corpus at the install root
#     README.txt
#     register-opencode.ps1
#
# The four binaries are self contained (static LLVM + static CRT) and the MCP
# server resolves docs/docs+stdlib+llms relative to its own exe, so the layout
# above works from anywhere with no flags: the registered opencode command is
# just <root>/bin/aegis-mcp.exe.
#
# Usage: & .\tools\package.ps1 [-Version 0.1.0] [-Build] [-SkipZip]

param(
    [string]$Version = "0.1.0",
    [switch]$Build,
    [switch]$SkipZip
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$dist = Join-Path $root "dist"
$stage = Join-Path $dist "Aegis-$Version"

if ($Build) {
    Push-Location (Join-Path $root "compiler")
    try { cargo build --release } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
}

function Copy-Required($src, $dst) {
    if (-not (Test-Path -LiteralPath $src)) { throw "missing: $src" }
    $parent = Split-Path -Parent $dst
    if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
    Copy-Item -LiteralPath $src -Destination $dst -Recurse -Force
}

$bins = @("compiler", "aegis-daemon", "aegis-ws", "aegis-mcp")

if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }

foreach ($b in $bins) {
    Copy-Required (Join-Path $root "compiler\target\release\$b.exe") (Join-Path $stage "bin\$b.exe")
}

Copy-Required (Join-Path $root "compiler\runtime\runtime.c") (Join-Path $stage "runtime\runtime.c")
Copy-Required (Join-Path $root "stdlib") (Join-Path $stage "stdlib")
Copy-Required (Join-Path $root "docs\src") (Join-Path $stage "docs\src")
Copy-Required (Join-Path $root "llms.txt") (Join-Path $stage "llms.txt")
Copy-Required (Join-Path $root "llms-full.txt") (Join-Path $stage "llms-full.txt")
Copy-Required (Join-Path $root "tools\register-opencode.ps1") (Join-Path $stage "register-opencode.ps1")

@"
Aegis $Version - portable toolchain

Layout
  bin/            compiler, aegis-daemon (WS streaming server), aegis-ws (its
                  thin client), aegis-mcp (MCP stdio server for AI agents)
  runtime/        runtime.c, compiled into every executable at link time
  stdlib/         in-Aegis seed modules (mathstr, stack, set, queue)
  docs/src, llms.txt, llms-full.txt   the language corpus; aegis-mcp serves
                  them as MCP resources (aegis://docs/*, aegis://stdlib/*,
                  aegis://llms.txt, aegis://llms-full.txt)

Requirements
  Windows x64 only. The binaries statically embed LLVM and the CRT, so there is
  no LLVM.dll or VC redist to install.

  The one external need is a clang-compatible C compiler to build runtime.c at
  the final link step (--emit-exe / the MCP link_object tool). It is selected
  via the AEGIS_CC environment variable, e.g. C:\LLVM\bin\clang.exe.

Quick start (batch)
  bin\compiler.exe hello.aegis --emit-exe hello.exe
  .\hello.exe

Quick start (agentic / opencode)
  Run register-opencode.ps1 to wire aegis-mcp into an opencode.json:
    .\register-opencode.ps1                          # project config in the
                                                     # current directory
    .\register-opencode.ps1 -Global                  # every project on this
                                                     # machine (no admin)
    .\register-opencode.ps1 -Cc C:\LLVM\bin\clang.exe -Runtime C:\LLVM\...
                                                     # also set link env vars
  Then restart opencode; the aegis tools and resources appear automatically.
"@ | Set-Content -LiteralPath (Join-Path $stage "README.txt") -Encoding ASCII

if (-not $SkipZip) {
    $zip = Join-Path $dist "Aegis-$Version.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
    Write-Output "packaged: $zip"
} else {
    Write-Output "staged: $stage"
}