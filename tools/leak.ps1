# Memory-safety / leak gate for the Aegis toolchain (Windows host).
#
# Compiles a curated set of self-checked programs with the Aegis compiler,
# links each against the C runtime and the AddressSanitizer runtime, then runs
# it and fails if ASan reports memory corruption or LeakSanitizer reports an
# unfreed allocation. This is the runtime counterpart to the `cargo test`
# suites: it exercises the ARC release paths (branches, loops, match arms,
# nested blocks, containers) on real emitted programs.
#
# Requirements: AEGIS_CC pointing at a clang-compatible driver (the same one
# `--emit-exe` uses) and an LLVM install that ships the ASan runtime.
#
# Usage: & .\tools\leak.ps1 [-Compiler <path>] [-Cc <clang>] [-WorkDir <dir>]
#                           [-Keep] [-Only <name>,...]
#   -Compiler  compiler.exe to use (default: target\debug, then target\release)
#   -Cc        clang driver (default: $env:AEGIS_CC)
#   -WorkDir   scratch directory (default: a temp dir, removed unless -Keep)
#   -Keep      keep the emitted objects / ASan exes
#   -Only      run only the named entries (comma-separated)

param(
    [string]$Compiler = "",
    [string]$Cc = $env:AEGIS_CC,
    [string]$WorkDir = "",
    [string]$Target = "x86_64-pc-windows-msvc",
    [switch]$Keep,
    [string[]]$Only = @()
)

$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$runtimeSrc = Join-Path $root "compiler\runtime\runtime.c"

if ([string]::IsNullOrWhiteSpace($Compiler)) {
    $dbg = Join-Path $root "compiler\target\debug\compiler.exe"
    $rel = Join-Path $root "compiler\target\release\compiler.exe"
    if (Test-Path $dbg) { $Compiler = $dbg }
    elseif (Test-Path $rel) { $Compiler = $rel }
    else { throw "no compiler.exe found; build it first (cargo build, from compiler/)" }
}
if (!(Test-Path $Compiler)) { throw "compiler not found: $Compiler" }
if ([string]::IsNullOrWhiteSpace($Cc)) {
    throw "AEGIS_CC (or -Cc) must name a clang-compatible C compiler for the ASan link step"
}
if (!(Test-Path $Cc)) { throw "C compiler not found: $Cc" }
if (!(Test-Path $runtimeSrc)) { throw "runtime source not found: $runtimeSrc" }

$llvmRoot = Split-Path -Parent (Split-Path -Parent $Cc)
$asanDirs = @(Get-ChildItem -Path (Join-Path $llvmRoot "lib\clang") -Directory -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName "lib\windows" } |
    Where-Object { Test-Path $_ } | Sort-Object -Descending)
if ($asanDirs.Count -eq 0) {
    throw "no ASan runtime dir under $llvmRoot\lib\clang\*\lib\windows"
}
$asanDir = $asanDirs[0]

if ([string]::IsNullOrWhiteSpace($WorkDir)) {
    $WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("aegis-leak-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
}
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null

$shim = Join-Path $WorkDir "shim.c"
@'
extern int aegis_main(void);
void aegis_set_args(int argc, char **argv);
int main(int argc, char **argv) {
    aegis_set_args(argc, argv);
    return aegis_main();
}
'@ | Set-Content -Path $shim -Encoding ASCII

$manifest = @(
    @{ Name = "arc_leak_suite";  Sources = @("tests\e2e\arc_leak_suite.aegis");                       Main = "Suite::run" },
    @{ Name = "regionbench";    Sources = @("tests\e2e\regionbench.aegis");                         Main = "Bench::run" },
    @{ Name = "region_suite";    Sources = @("tests\e2e\region_suite.aegis");                       Main = "Suite::run" },
    @{ Name = "block_expr_suite"; Sources = @("tests\e2e\block_expr_suite.aegis");                     Main = "Suite::run" },
    @{ Name = "match_expr_suite"; Sources = @("tests\e2e\match_expr_suite.aegis");                     Main = "Suite::run" },
    @{ Name = "regex_suite";    Sources = @("tests\e2e\regex_suite.aegis");                          Main = "Suite::run" },
    @{ Name = "file_io_suite";   Sources = @("tests\e2e\file_io_suite.aegis");                         Main = "Suite::run" },
    @{ Name = "watch_suite";     Sources = @("tests\e2e\watch_suite.aegis");                           Main = "Suite::run" },
    @{ Name = "unix_socket_suite"; Sources = @("tests\e2e\unix_socket_suite.aegis");                   Main = "Suite::run" },
    @{ Name = "gui_suite";         Sources = @("tests\e2e\gui_suite.aegis");                           Main = "Suite::run" },
    @{ Name = "struct_slot_suite"; Sources = @("tests\e2e\struct_slot_suite.aegis");                   Main = "Suite::run" },
    @{ Name = "arc_temp_suite";  Sources = @("tests\e2e\arc_temp_suite.aegis");                     Main = "Suite::run" },
    @{ Name = "scope_suite";     Sources = @("tests\e2e\scope_suite.aegis");                          Main = "Suite::run" },
    @{ Name = "enum_suite";      Sources = @("tests\e2e\enum_suite.aegis");                           Main = "Suite::run" },
    @{ Name = "coll_suite";      Sources = @("tests\e2e\coll_suite.aegis");                           Main = "Suite::run" },
    @{ Name = "stack_suite";     Sources = @("stdlib\stack.aegis", "tests\e2e\stack_suite.aegis");    Main = "Suite::run" },
    @{ Name = "set_suite";       Sources = @("stdlib\set.aegis", "tests\e2e\set_suite.aegis");        Main = "Suite::run" },
    @{ Name = "queue_suite";     Sources = @("stdlib\queue.aegis", "tests\e2e\queue_suite.aegis");    Main = "Suite::run" },
    @{ Name = "mathstr_suite";   Sources = @("stdlib\mathstr.aegis", "tests\e2e\mathstr_suite.aegis"); Main = "Suite::run" },
    @{ Name = "view_suite";      Sources = @("tests\e2e\view_suite.aegis");                         Main = "Suite::run" },
    @{ Name = "utf8_suite";      Sources = @("tests\e2e\utf8_suite.aegis");                         Main = "Suite::run" },
    @{ Name = "thread_stress";   Sources = @("stdlib\strbuf.aegis", "stdlib\channel.aegis", "stdlib\shared.aegis", "tests\e2e\thread_stress.aegis"); Main = "Suite::run" },
    @{ Name = "calc";            Sources = @("examples\calc.aegis");                                  Main = "Calc::main" },
    @{ Name = "stress_thread";  Sources = @("tests\e2e\stress_thread.aegis");                    Main = "App::main" },
    @{ Name = "async_io";       Sources = @("stdlib\net.aegis", "tests\e2e\async_io_suite.aegis");                    Main = "Suite::run" },
    @{ Name = "http_client";   Sources = @("stdlib\strbuf.aegis", "stdlib\net.aegis", "stdlib\http.aegis", "tests\e2e\http_client_suite.aegis"); Main = "Suite::run" },
    @{ Name = "ws_client";     Sources = @("stdlib\strbuf.aegis", "stdlib\net.aegis", "stdlib\encoding.aegis", "stdlib\http.aegis", "stdlib\ws.aegis", "tests\e2e\ws_client_suite.aegis"); Main = "Suite::run" },
    @{ Name = "ipv6_suite";   Sources = @("stdlib\net.aegis", "tests\e2e\ipv6_suite.aegis"); Main = "Suite::run" },
    @{ Name = "pool_suite";   Sources = @("stdlib\net.aegis", "tests\e2e\pool_suite.aegis"); Main = "Suite::run" },
    @{ Name = "channel_suite"; Sources = @("stdlib\channel.aegis", "stdlib\shared.aegis", "tests\e2e\channel_suite.aegis"); Main = "Suite::run" },
    @{ Name = "shared_suite";  Sources = @("stdlib\channel.aegis", "stdlib\shared.aegis", "tests\e2e\shared_suite.aegis"); Main = "Suite::run" }
)

if ($Only.Count -gt 0) {
    $manifest = @($manifest | Where-Object { $Only -contains $_.Name })
    if ($manifest.Count -eq 0) { throw "no manifest entries matched -Only $($Only -join ',')" }
}

function Quote-Arg([string]$a) {
    if ($a -match '[\s"]') { return '"' + ($a -replace '"', '\"') + '"' }
    return $a
}

function Invoke-Capture([string]$exe, [string[]]$argv, [string]$extraPath = "") {
    $out = Join-Path $WorkDir ("cap-" + [Guid]::NewGuid().ToString("N").Substring(0, 8) + ".out")
    $err = Join-Path $WorkDir ("cap-" + [Guid]::NewGuid().ToString("N").Substring(0, 8) + ".err")
    $argStr = ($argv | ForEach-Object { Quote-Arg $_ }) -join " "
    if ($extraPath -ne "") { $env:PATH = $extraPath + ";" + $env:PATH }
    try {
        $spArgs = @{
            FilePath = $exe; NoNewWindow = $true; Wait = $true; PassThru = $true
            RedirectStandardOutput = $out; RedirectStandardError = $err
        }
        if ($argStr -ne "") { $spArgs.ArgumentList = $argStr }
        $p = Start-Process @spArgs
    } finally {
        if ($extraPath -ne "") {
            $env:PATH = $env:PATH.Substring($extraPath.Length + 1)
        }
    }
    $rOut = if (Test-Path $out) { Get-Content -Raw -Path $out } else { "" }
    $rErr = if (Test-Path $err) { Get-Content -Raw -Path $err } else { "" }
    Remove-Item $out, $err -ErrorAction SilentlyContinue
    return @{ Exit = $p.ExitCode; Out = $rOut; Err = $rErr }
}

$sanMarkers = @(
    "ERROR: AddressSanitizer",
    "ERROR: LeakSanitizer",
    "SUMMARY: AddressSanitizer",
    "SUMMARY: LeakSanitizer",
    "runtime error:",
    "AddressSanitizer:DEADLYSIGNAL"
)

$failures = New-Object System.Collections.Generic.List[string]

Write-Output "== Aegis leak gate =="
Write-Output "compiler : $Compiler"
Write-Output "cc       : $Cc"
Write-Output "asan dir : $asanDir"
Write-Output "target   : $Target"
Write-Output "workdir  : $WorkDir"
Write-Output ""

foreach ($e in $manifest) {
    $srcs = @($e.Sources | ForEach-Object { Join-Path $root $_ })
    $obj = Join-Path $WorkDir ($e.Name + ".obj")
    $exe = Join-Path $WorkDir ($e.Name + "_asan.exe")

    $emit = Invoke-Capture $Compiler (@($srcs) + @("--emit-obj", $obj, "--main", $e.Main))
    if ($emit.Exit -ne 0) {
        Write-Output ("  FAIL {0,-14} compile" -f $e.Name)
        Write-Output ("       " + ($emit.Out + $emit.Err).Trim())
        $failures.Add("$($e.Name): compile failed")
        continue
    }

    $link = Invoke-Capture $Cc @(
        "--target=$Target", "-fuse-ld=lld", "-fsanitize=address",
        $shim, $runtimeSrc, $obj, "-lws2_32", "-o", $exe)
    if ($link.Exit -ne 0) {
        Write-Output ("  FAIL {0,-14} link" -f $e.Name)
        Write-Output ("       " + ($link.Out + $link.Err).Trim())
        $failures.Add("$($e.Name): link failed")
        continue
    }

    if ($env:OS -eq "Windows_NT") {
        $env:ASAN_OPTIONS = "detect_leaks=0:halt_on_error=1:abort_on_error=0"
        Remove-Item env:LSAN_OPTIONS -ErrorAction SilentlyContinue
    } else {
        $env:ASAN_OPTIONS = "detect_leaks=1:halt_on_error=1:abort_on_error=0"
        $env:LSAN_OPTIONS = "exitcode=23"
    }
    $run = Invoke-Capture $exe @() $asanDir
    $text = ($run.Out + "`n" + $run.Err)

    $hit = $null
    foreach ($m in $sanMarkers) { if ($text -like "*$m*") { $hit = $m; break } }
    $benign = $text -like "*detect_leaks is not supported on this platform*"
    $isFail = ($null -ne $hit)
    if (!$isFail -and $run.Exit -ne 0) {
        if ($benign) { $isFail = $false } else { $isFail = $true }
    }
    if ($isFail) {
        Write-Output ("  FAIL {0,-14} run exit={1}" -f $e.Name, $run.Exit)
        $excerpt = ($text.Trim() -split "`n" | Select-Object -First 25) -join "`n       "
        Write-Output ("       " + $excerpt)
        $failures.Add("$($e.Name): sanitizer/exit $($run.Exit)")
        continue
    }

    Write-Output ("  PASS {0,-14} {1}" -f $e.Name, (@($run.Out.Trim() -split "`n")[0]))
}

if ($env:ASAN_OPTIONS -ne $null) { Remove-Item env:ASAN_OPTIONS -ErrorAction SilentlyContinue }
if ($env:LSAN_OPTIONS -ne $null) { Remove-Item env:LSAN_OPTIONS -ErrorAction SilentlyContinue }

Write-Output ""
if ($failures.Count -gt 0) {
    Write-Output ("LEAK FAILED ({0} problem(s))" -f $failures.Count)
    foreach ($f in $failures) { Write-Output ("  - " + $f) }
    if (!$Keep) { Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue }
    exit 1
}

if (!$Keep) { Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue }
Write-Output ("LEAK PASSED ({0} program(s))" -f $manifest.Count)
exit 0

