# Packages the Aegis toolchain into a relocatable distribution:
#
#   dist/Aegis-<version>/
#     bin/            compiler.exe, aegis-daemon.exe, aegis-ws.exe, aegis-mcp.exe
#     runtime/prebuilt/  runtime-<triple>.obj|o (the C runtime, prebuilt per
#                     target; no C source ships, so the toolchain is closed-source)
#     stdlib/         the in-Aegis seed modules
#     docs/src/       markdown spec (the MCP --docs resource tree)
#     llms.txt
#     llms-full.txt   the AI corpus at the install root
#     opencode.sample.json  copy into a project root to use the MCP server
#     README.txt
#     register-opencode.ps1
#     LICENSE, NOTICE  proprietary license + third-party attribution
#
# The binaries are self contained (static LLVM + static CRT), and both the MCP
# server (docs/stdlib/llms) and the compiler (runtime/prebuilt) resolve their
# resources relative to their own executable, so the layout works from anywhere
# with no flags: the registered opencode command is just <root>/bin/aegis-mcp.exe.
#
# Usage: & .\tools\package.ps1 [-Version 0.1.0] [-Build] [-SkipZip]
#                              [-TargetDir C:\path\to\release] [-StageDir C:\aegis]

param(
    [string]$Version = "0.1.0",
    [switch]$Build,
    [switch]$SkipZip,
    [string]$TargetDir = "",
    [string]$StageDir = ""
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
& (Join-Path $root "tools\check-version-sync.ps1")
if ($LASTEXITCODE -ne 0) { throw "version sync gate failed" }

# Documentation freshness gate: never ship stale docs.
& (Join-Path $root "tools\check-docs-sync.ps1")
if ($LASTEXITCODE -ne 0) { throw "docs sync gate failed" }
$dist = Join-Path $root "dist"
$stage = if ($StageDir -ne "") { $StageDir } else { Join-Path $dist "Aegis-$Version" }
$release = if ($TargetDir -ne "") { $TargetDir } else { Join-Path $root "compiler\target\release" }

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

$bins = @("aegis", "compiler", "aegis-daemon", "aegis-ws", "aegis-mcp", "aegis-lsp")

if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }

foreach ($b in $bins) {
    Copy-Required (Join-Path $release "$b.exe") (Join-Path $stage "bin\$b.exe")
}

Copy-Required (Join-Path $root "compiler\runtime\prebuilt") (Join-Path $stage "runtime\prebuilt")
Copy-Required (Join-Path $root "stdlib") (Join-Path $stage "stdlib")
Copy-Required (Join-Path $root "public-docs\src") (Join-Path $stage "docs\src")
Copy-Required (Join-Path $root "llms.txt") (Join-Path $stage "llms.txt")
Copy-Required (Join-Path $root "llms-full.txt") (Join-Path $stage "llms-full.txt")
Copy-Required (Join-Path $root "tools\register-opencode.ps1") (Join-Path $stage "register-opencode.ps1")
Copy-Required (Join-Path $root "LICENSE") (Join-Path $stage "LICENSE")
Copy-Required (Join-Path $root "NOTICE") (Join-Path $stage "NOTICE")
Copy-Required (Join-Path $root "EULA") (Join-Path $stage "EULA")

@"
Aegis $Version - portable toolchain

Layout
  bin/            aegis (front-end: init/mcp/daemon/ws + compiler), compiler,
                  aegis-daemon (WS streaming server), aegis-ws (its thin
                  client), aegis-mcp (MCP stdio server for AI agents)
  runtime/prebuilt/  runtime-<triple>.obj|o - the C runtime, prebuilt per target.
                  The compiler links against these, so no C source ships and the
                  toolchain stays closed-source.
  stdlib/         in-Aegis seed modules (mathstr, stack, set, queue)
  docs/src, llms.txt, llms-full.txt   the language corpus; aegis-mcp serves
                  them as MCP resources (aegis://docs/*, aegis://stdlib/*,
                  aegis://llms.txt, aegis://llms-full.txt)

Requirements
  Windows x64 only. The binaries statically embed LLVM and the CRT, so there is
  no LLVM.dll or VC redist to install.

  The one external need is a clang-compatible C compiler for the final link
  step (--emit-exe / the MCP link_object tool). It is selected via the AEGIS_CC
  environment variable, e.g. C:\LLVM\bin\clang.exe.

Quick start (batch)
  bin\compiler.exe hello.aegis --emit-exe hello.exe
  .\hello.exe

Quick start (agentic)
  Register the MCP server with your agent host (opencode, Claude Code, Cursor,
  VS Code, Windsurf, Codex) from your project root:
    aegis init --tool opencode    # or claude/cursor/vscode/windsurf/codex/all
  Then restart the host. register-opencode.ps1 remains for opencode-only setups:
    .\register-opencode.ps1 -Cc C:\LLVM\bin\clang.exe
"@ | Set-Content -LiteralPath (Join-Path $stage "README.txt") -Encoding ASCII

$fw = $stage.Replace('\', '/')
$cc = if ($env:AEGIS_CC) { $env:AEGIS_CC.Replace('\', '/') } else { "C:/LLVM/bin/clang.exe" }
@"
{
  "`$schema": "https://opencode.ai/config.json",
  "mcp": {
    "aegis": {
      "type": "local",
      "command": ["$fw/bin/aegis-mcp.exe", "--compiler", "$fw/bin/compiler.exe"],
      "enabled": true,
      "environment": {
        "AEGIS_CC": "$cc"
      }
    }
  }
}
"@ | Set-Content -LiteralPath (Join-Path $stage "opencode.sample.json") -Encoding UTF8

& (Join-Path $PSScriptRoot "security.ps1") -StageDir $stage
if ($LASTEXITCODE -ne 0) { throw "security gate failed for $stage" }

if (-not $SkipZip) {
    $zip = Join-Path $dist "Aegis-$Version.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
    Write-Output "packaged: $zip"
} else {
    Write-Output "staged: $stage"
}