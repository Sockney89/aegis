# Registers the aegis-mcp server in an opencode config by adding/overwriting
# the `mcp.aegis` block. The server is relocatable: it resolves its resource
# corpus (docs, stdlib, llms) relative to its own executable, so the registered
# command is just the exe path with no flags.
#
# Usage (run from the distribution root; the script lives there):
#   .\register-opencode.ps1                              # project config: <pwd>\opencode.json
#   .\register-opencode.ps1 -Config ..\my\opencode.json  # explicit project config
#   .\register-opencode.ps1 -Global                      # ~/.config/opencode/opencode.json
#   .\register-opencode.ps1 -Global -Cc C:\LLVM\bin\clang.exe
#
# Optional: -Cc fills the server's AEGIS_CC env (the C compiler for the final
# link step). -Runtime is only needed for a source tree: a packaged distribution
# links against the bundled runtime/prebuilt/ objects instead.

param(
    [string]$Config = "",
    [switch]$Global,
    [string]$Cc = "",
    [string]$Runtime = ""
)

$ErrorActionPreference = "Stop"

$installRoot = (Resolve-Path (Split-Path -Parent $MyInvocation.MyCommand.Path)).Path
$bin = Join-Path $installRoot "bin\aegis-mcp.exe"
if (-not (Test-Path -LiteralPath $bin)) { throw "aegis-mcp.exe not found at $bin" }

function To-Forward($p) { return $p.Replace('\', '/') }

$command = @(To-Forward $bin)

if ($Global) {
    $cfgPath = Join-Path $env:USERPROFILE ".config\opencode\opencode.json"
} elseif ($Config -ne "") {
    $cfgPath = $Config
} else {
    $cfgPath = Join-Path $PWD "opencode.json"
}

$cfg = @{}
if (Test-Path -LiteralPath $cfgPath) {
    $cfg = Get-Content -LiteralPath $cfgPath -Raw | ConvertFrom-Json -AsHashtable
}

$environment = @{}
if ($Cc -ne "") { $environment.AEGIS_CC = To-Forward $Cc }
if ($Runtime -ne "") { $environment.AEGIS_RUNTIME = To-Forward $Runtime }

$cfg["`$schema"] = "https://opencode.ai/config.json"
if (-not $cfg.ContainsKey("mcp")) { $cfg["mcp"] = @{} }
$cfg["mcp"]["aegis"] = @{
    type        = "local"
    command     = $command
    enabled     = $true
    environment = $environment
}

$parent = Split-Path -Parent $cfgPath
if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
$cfg | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $cfgPath -Encoding UTF8
Write-Output "wrote aegis mcp registration to $cfgPath"
Write-Output "restart opencode for the change to take effect."