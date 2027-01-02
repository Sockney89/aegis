# Post-package smoke test: prove a built release archive installs and behaves.
#
# It does NOT trust the build tree. It works only from the release asset:
#   1. verifies every asset's sha256 against aegis-checksums.txt,
#   2. extracts the Windows zip and checks the shipped layout,
#   3. compiles + links + runs a program from the extracted bin/ (so the
#      exe-relative runtime resolution is exercised),
#   4. runs `aegis init` for every supported host and checks the configs,
#   5. drives the full MCP loop (create_session -> ... -> run_object) over stdio,
#   6. runs the real install.ps1 against a local file:// base URL,
#      then restores the user PATH / AEGIS_CC it mutates.
#
# Usage: & .\tools\package-smoke.ps1 [-AssetsDir dist\assets] [-SkipInstall] [-SkipLink]
param(
    [string]$AssetsDir = "",
    [string]$InstallScript = "",
    [string]$Cc = "",
    [switch]$SkipInstall,
    [switch]$SkipLink
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$assets = if ($AssetsDir) { (Resolve-Path -LiteralPath $AssetsDir).Path } else { Join-Path $root "dist\assets" }
$installScript = if ($InstallScript) { (Resolve-Path -LiteralPath $InstallScript).Path } else { Join-Path $root "tools\install.ps1" }

$triple = "x86_64-pc-windows-msvc"
$assetName = "aegis-$triple.zip"
$sumName = "aegis-checksums.txt"
$assetPath = Join-Path $assets $assetName
$sumPath = Join-Path $assets $sumName

$problems = New-Object System.Collections.Generic.List[string]
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("aegis-smoke-" + [guid]::NewGuid().ToString("N"))

function Ok($m) { Write-Host "  ok   $m" }
function Fail($m) { Write-Host "  FAIL $m"; $problems.Add($m) }
function Need($cond, $m) { if ($cond) { Ok $m } else { Fail $m } }
function Section($m) { Write-Host "== $m ==" }

$hello = @"
struct App { }
impl App {
  fn main(self) {
    println("smoke ok")
  }
}
"@

function Invoke-Captured($exe, [string[]]$exeArgs, [string]$cwd) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
    $psi.Arguments = ($exeArgs | ForEach-Object { '"' + ($_ -replace '"', '\"') + '"' }) -join ' '
    $psi.WorkingDirectory = $cwd
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    $errTask = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit(120000) | Out-Null
    if (-not $p.HasExited) { try { $p.Kill() } catch {} }
    return @{ Out = $out; Err = $errTask.GetAwaiter().GetResult(); Code = $p.ExitCode }
}

function Invoke-Mcp([string]$exe, [string]$cwd, [string[]]$lines, [hashtable]$env) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $exe
    $psi.Arguments = "mcp"
    $psi.WorkingDirectory = $cwd
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($k in $env.Keys) { $psi.EnvironmentVariables[$k] = $env[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    foreach ($l in $lines) { $p.StandardInput.WriteLine($l) }
    $p.StandardInput.Close()
    $out = $p.StandardOutput.ReadToEnd()
    $err = $p.StandardError.ReadToEnd()
    $p.WaitForExit(120000) | Out-Null
    if (-not $p.HasExited) { try { $p.Kill() } catch {} }
    return @{ Out = $out; Err = $err; Code = $p.ExitCode }
}

function Req($id, $method, $params) {
    return (@{ jsonrpc = "2.0"; id = $id; method = $method; params = $params } | ConvertTo-Json -Compress -Depth 10)
}
function Notify($method, $params) {
    return (@{ jsonrpc = "2.0"; method = $method; params = $params } | ConvertTo-Json -Compress -Depth 10)
}

$cc = if ($Cc) { $Cc } elseif ($env:AEGIS_CC) { $env:AEGIS_CC } elseif (Test-Path -LiteralPath "C:\LLVM\bin\clang.exe") { "C:\LLVM\bin\clang.exe" } else { "" }

try {
    # -------------------------------------------------------------------
    Section "checksums"
    Need (Test-Path -LiteralPath $assetPath) "asset present: $assetName"
    Need (Test-Path -LiteralPath $sumPath) "checksums present: $sumName"
    if ((Test-Path -LiteralPath $sumPath) -and (Test-Path -LiteralPath $assets)) {
        $sums = @{}
        foreach ($line in Get-Content -LiteralPath $sumPath) {
            if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') { $sums[$Matches[2]] = $Matches[1].ToLower() }
        }
        Need ($sums.Count -gt 0) "checksums file parsed ($($sums.Count) entries)"
        Need ($sums.ContainsKey($assetName)) "$assetName is listed in checksums"
        foreach ($name in @($sums.Keys)) {
            $f = Join-Path $assets $name
            if (-not (Test-Path -LiteralPath $f)) { Fail "checksum lists missing file: $name"; continue }
            $h = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLower()
            Need ($h -eq $sums[$name]) "sha256 matches for $name"
        }
    }

    # -------------------------------------------------------------------
    Section "archive layout"
    New-Item -ItemType Directory -Path $tmp -Force | Out-Null
    $ex = Join-Path $tmp "win"
    if (Test-Path -LiteralPath $assetPath) {
        Expand-Archive -LiteralPath $assetPath -DestinationPath $ex -Force
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [System.IO.Compression.ZipFile]::OpenRead($assetPath)
        $entryNames = @($zip.Entries | ForEach-Object { $_.FullName })
        $zip.Dispose()
        Need (@($entryNames | Where-Object { $_ -like '*\*' }).Count -eq 0) "zip entry names use '/' separators"
        foreach ($rel in @("bin/compiler.exe", "bin/aegis.exe", "bin/aegis-mcp.exe", "bin/aegis-daemon.exe", "bin/aegis-ws.exe",
                           "runtime/runtime.c", "runtime/unicode_case.inc", "llms.txt", "llms-full.txt", "LICENSE", "LICENSE-DOCS", "NOTICE")) {
            Need (Test-Path -LiteralPath (Join-Path $ex ($rel -replace '/', '\'))) "packaged $rel"
        }
        Need (Test-Path -LiteralPath (Join-Path $ex "docs\src")) "packaged docs/src"
        Need (Test-Path -LiteralPath (Join-Path $ex "stdlib")) "packaged stdlib"
    }

    $bin = Join-Path $ex "bin"
    $ws = Join-Path $tmp "ws"
    New-Item -ItemType Directory -Path $ws -Force | Out-Null
    $src = Join-Path $ws "hello.aegis"
    Set-Content -LiteralPath $src -Value $hello -Encoding ASCII

    # -------------------------------------------------------------------
    Section "compiler (link + run from the archive)"
    Need ($cc -ne "") "C compiler for the link step (AEGIS_CC=$cc)"
    if ($cc -ne "" -and -not $SkipLink) {
        $env:AEGIS_CC = $cc
        $r = Invoke-Captured (Join-Path $bin "compiler.exe") @($src, "--main", "App::main", "--emit-exe", (Join-Path $ws "hello.exe")) $ws
        Need ($r.Code -eq 0) "compiler --emit-exe exit 0 (got $($r.Code))"
        Need (Test-Path -LiteralPath (Join-Path $ws "hello.exe")) "hello.exe produced"
        if (Test-Path -LiteralPath (Join-Path $ws "hello.exe")) {
            $run = Invoke-Captured (Join-Path $ws "hello.exe") @() $ws
            Need ($run.Out -match 'smoke ok') "linked program prints 'smoke ok'"
        }
    }

    Section "aegis front-end"
    if (Test-Path -LiteralPath (Join-Path $bin "aegis.exe")) {
        $v = Invoke-Captured (Join-Path $bin "aegis.exe") @("version") $ws
        Need ($v.Out -match '^aegis \d') "aegis version: $($v.Out.Trim())"
        if ($cc -ne "" -and -not $SkipLink) {
            $r = Invoke-Captured (Join-Path $bin "aegis.exe") @($src, "--main", "App::main", "--emit-exe", (Join-Path $ws "passthru.exe")) $ws
            Need ($r.Code -eq 0) "aegis <args> forwards to the compiler (exit $($r.Code))"
            Need (Test-Path -LiteralPath (Join-Path $ws "passthru.exe")) "aegis passthrough produced passthru.exe"
        }
    }

    # -------------------------------------------------------------------
    Section "aegis init"
    $proj = Join-Path $tmp "proj"
    New-Item -ItemType Directory -Path $proj -Force | Out-Null
    $aegis = Join-Path $bin "aegis.exe"
    if (Test-Path -LiteralPath $aegis) {
        $initArgs = @("init", "--tool", "all")
        if ($cc -ne "") { $initArgs += @("--cc", $cc) }
        $r = Invoke-Captured $aegis $initArgs $proj
        Need ($r.Code -eq 0) "aegis init --tool all exit 0 (got $($r.Code))"
        foreach ($rel in @("opencode.json", ".mcp.json", ".cursor\mcp.json", ".vscode\mcp.json", "mcp_config.json", ".codex\config.toml")) {
            Need (Test-Path -LiteralPath (Join-Path $proj $rel)) "wrote $rel"
        }
        $oc = Get-Content -LiteralPath (Join-Path $proj "opencode.json") -Raw | ConvertFrom-Json
        Need (@($oc.mcp.aegis.command)[0] -match 'aegis-mcp\.exe') "opencode.json mcp.aegis.command -> aegis-mcp.exe"
        Need ($oc.'$schema' -eq 'https://opencode.ai/config.json') 'opencode.json $schema present'
        if ($cc -ne "") { Need ($oc.mcp.aegis.environment.AEGIS_CC) "opencode.json records AEGIS_CC" }
        $cl = Get-Content -LiteralPath (Join-Path $proj ".mcp.json") -Raw | ConvertFrom-Json
        Need ($cl.mcpServers.aegis.command -match 'aegis-mcp\.exe') ".mcp.json mcpServers.aegis.command"
        $vs = Get-Content -LiteralPath (Join-Path $proj ".vscode\mcp.json") -Raw | ConvertFrom-Json
        Need ($vs.servers.aegis.type -eq 'stdio') ".vscode/mcp.json servers.aegis.type=stdio"
        $codex = Get-Content -LiteralPath (Join-Path $proj ".codex\config.toml") -Raw
        Need ($codex -match '\[mcp_servers\.aegis\]') ".codex/config.toml [mcp_servers.aegis]"

        # merge-preservation: an unrelated server and top-level key survive
        $merge = Join-Path $tmp "merge"
        New-Item -ItemType Directory -Path $merge -Force | Out-Null
        '{"custom":{"keep":true},"mcp":{"other":{"type":"local","command":["x"]}}}' | Set-Content -LiteralPath (Join-Path $merge "opencode.json") -Encoding ASCII
        $r = Invoke-Captured $aegis @("init", "--tool", "opencode") $merge
        $mj = Get-Content -LiteralPath (Join-Path $merge "opencode.json") -Raw | ConvertFrom-Json
        Need ($mj.custom.keep -eq $true) "merge kept unrelated top-level key"
        Need ($mj.mcp.other.type -eq 'local') "merge kept unrelated mcp server"
        Need ($mj.mcp.aegis) "merge added aegis server"

        # detection: a .cursor/ dir selects cursor without --tool
        $det = Join-Path $tmp "det"
        New-Item -ItemType Directory -Path (Join-Path $det ".cursor") -Force | Out-Null
        $r = Invoke-Captured $aegis @("init") $det
        Need (Test-Path -LiteralPath (Join-Path $det ".cursor\mcp.json")) "init detects .cursor/ and writes .cursor/mcp.json"
    }

    # -------------------------------------------------------------------
    Section "MCP loop (aegis mcp)"
    if (Test-Path -LiteralPath $aegis) {
        $mcpWs = Join-Path $tmp "mcpws"
        New-Item -ItemType Directory -Path $mcpWs -Force | Out-Null
        $wsFwd = $mcpWs -replace '\\', '/'
        $lines = @(
            (Req 1 "initialize" @{ protocolVersion = "2025-06-18" }),
            (Notify "notifications/initialized" @{}),
            (Req 2 "tools/list" @{}),
            (Req 3 "resources/list" @{}),
            (Req 4 "tools/call" @{ name = "create_session"; arguments = @{ workspace = $wsFwd; emit_obj = "app.o"; main = "App::main" } }),
            (Req 5 "tools/call" @{ name = "stream_source"; arguments = @{ session_id = "mcp-1"; source = "struct App { }" } }),
            (Req 6 "tools/call" @{ name = "stream_source"; arguments = @{ session_id = "mcp-1"; source = 'impl App { fn main(self) { println("smoke ok") } }' } }),
            (Req 7 "tools/call" @{ name = "eos"; arguments = @{ session_id = "mcp-1" } }),
            (Req 8 "tools/call" @{ name = "link_object"; arguments = @{ session_id = "mcp-1"; object = "app.o"; exe = "app.exe" } }),
            (Req 9 "tools/call" @{ name = "run_object"; arguments = @{ exe = "app.exe" } }),
            (Req 10 "resources/read" @{ uri = "aegis://llms.txt" })
        )
        $envh = @{}
        if ($cc -ne "") { $envh["AEGIS_CC"] = $cc }
        $res = Invoke-Mcp $aegis $mcpWs $lines $envh
        $byId = @{}
        foreach ($l in ($res.Out -split "`n")) {
            $t = $l.Trim()
            if ($t.StartsWith('{')) { try { $o = $t | ConvertFrom-Json; $byId[[int]$o.id] = $o } catch {} }
        }
        Need ($byId.ContainsKey(1)) "initialize replied"
        if ($byId.ContainsKey(1)) { Need ($byId[1].result.serverInfo.name -eq 'aegis-mcp') "serverInfo.name = aegis-mcp" }
        if ($byId.ContainsKey(2)) {
            $names = @($byId[2].result.tools | ForEach-Object { $_.name })
            foreach ($want in @("create_session", "stream_source", "eos", "link_object", "run_object", "close_session")) {
                Need ($names -contains $want) "tool exposed: $want"
            }
        }
        if ($byId.ContainsKey(3)) {
            $uris = @($byId[3].result.resources | ForEach-Object { $_.uri })
            Need (@($uris | Where-Object { $_ -like 'aegis://docs/*' }).Count -gt 0) "resource aegis://docs/* listed"
            Need ($uris -contains 'aegis://llms.txt') "resource aegis://llms.txt listed"
        }
        if ($byId.ContainsKey(4)) { Need ($byId[4].result.content[0].text -match 'mcp-1') "create_session -> mcp-1" }
        if ($byId.ContainsKey(7)) { Need ($byId[7].result.isError -eq $false) "eos ok" }
        if (-not $SkipLink -and $cc -ne "") {
            if ($byId.ContainsKey(8)) { Need (-not $byId[8].result.isError) "link_object ok" }
            if ($byId.ContainsKey(9)) {
                $t = $byId[9].result.content[0].text
                Need ($t -match 'smoke ok') "run_object captured program output"
                Need ($t -match 'exit 0') "run_object exit 0"
            }
        }
        if ($byId.ContainsKey(10)) { Need ($byId[10].result.contents[0].text.Length -gt 0) "resources/read aegis://llms.txt returned content" }
    }

    # -------------------------------------------------------------------
    Section "install.ps1 (real installer, file:// base)"
    if (-not $SkipInstall) {
        $oldUserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $oldUserCc = [Environment]::GetEnvironmentVariable("AEGIS_CC", "User")
        $oldEnvPath = $env:Path
        $oldEnvCc = $env:AEGIS_CC
        $installDir = Join-Path $tmp "install"
        $baseUrl = "file:///" + ($assets -replace '\\', '/')
        try {
            $r = Invoke-Captured "powershell" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $installScript, "-BaseUrl", $baseUrl, "-Dir", $installDir) $tmp
            Write-Host ($r.Out.Trim() -split "`n" | ForEach-Object { "       | $_" } | Out-String)
            if ($r.Err.Trim()) { Write-Host ($r.Err.Trim() -split "`n" | ForEach-Object { "       ! $_" } | Out-String) }
            Need ($r.Code -eq 0) "install.ps1 exit 0 (got $($r.Code))"
            Need (Test-Path -LiteralPath (Join-Path $installDir "bin\compiler.exe")) "installed bin/compiler.exe"
            Need (Test-Path -LiteralPath (Join-Path $installDir "bin\aegis.exe")) "installed bin/aegis.exe"
            if (Test-Path -LiteralPath (Join-Path $installDir "bin\aegis.exe")) {
                $v = Invoke-Captured (Join-Path $installDir "bin\aegis.exe") @("version") $installDir
                Need ($v.Out -match '^aegis ') "installed aegis runs: $($v.Out.Trim())"
                # Compile and run a trivial program from the installed toolchain.
                $src = Join-Path $installDir "smoke.aegis"
                Set-Content -LiteralPath $src -Value "struct App {}`nimpl App {`n  fn main(self) { println(`"installed ok`") }`n}`n" -Encoding ASCII
                $out = Join-Path $installDir "smoke.exe"
                $b = Invoke-Captured (Join-Path $installDir "bin\aegis.exe") @($src, "--main", "App::main", "--emit-exe", $out) $installDir
                Need ($b.Code -eq 0) "installed aegis builds (got $($b.Code))"
                if (Test-Path -LiteralPath $out) {
                    $run = Invoke-Captured $out @() $installDir
                    Need ($run.Code -eq 0 -and $run.Out -match "installed ok") "installed executable runs: $($run.Out.Trim())"
                    Ok "installed toolchain compiles and runs an application"
                }
            }
            $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
            Need (@($userPath -split ';') -contains (Join-Path $installDir "bin")) "installer added bin to user PATH"
        } finally {
            [Environment]::SetEnvironmentVariable("Path", $oldUserPath, "User")
            if ($null -eq $oldUserCc) { [Environment]::SetEnvironmentVariable("AEGIS_CC", $null, "User") } else { [Environment]::SetEnvironmentVariable("AEGIS_CC", $oldUserCc, "User") }
            $env:Path = $oldEnvPath
            if ($null -eq $oldEnvCc) { Remove-Item Env:\AEGIS_CC -ErrorAction SilentlyContinue } else { $env:AEGIS_CC = $oldEnvCc }
            Ok "restored user PATH / AEGIS_CC"
        }
    }
}
finally {
    Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host ""
if ($problems.Count -gt 0) {
    Write-Host "PACKAGE SMOKE FAILED ($($problems.Count) problem(s)):"
    $problems | ForEach-Object { Write-Host "  - $_" }
    exit 1
}
Write-Host "PACKAGE SMOKE PASSED ($triple)"
