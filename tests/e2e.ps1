$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$compilerDir = Join-Path $root "compiler"
$tmp = Join-Path $env:TEMP "aegis-e2e"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
Remove-Item (Join-Path $tmp "aegis_e2e.exe") -ErrorAction SilentlyContinue

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
if (-not $env:LLVM_SYS_221_PREFIX) {
    $env:LLVM_SYS_221_PREFIX = if ($env:LLVM_PREFIX) { $env:LLVM_PREFIX } else { "C:\LLVM" }
}
$compiler = Join-Path $compilerDir "target\debug\compiler.exe"

if (-not (Test-Path $compiler)) {
    Push-Location $compilerDir; try { cargo build 2>&1 | Out-Null } finally { Pop-Location }
}

$obj = Join-Path $tmp "demo.o"
& $compiler (Join-Path $root "examples\demo.aegis") --emit-obj $obj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "compiler\runtime\runtime.c") -o (Join-Path $tmp "runtime.obj")
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\main.c") -o (Join-Path $tmp "main.obj")
if ($LASTEXITCODE -ne 0) { throw "clang compile failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "main.obj") $obj -o (Join-Path $tmp "aegis_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed" }

$exe = Join-Path $tmp "aegis_e2e.exe"
& $exe
if ($LASTEXITCODE -ne 0) { throw "e2e positive run failed with exit $LASTEXITCODE" }

& $exe "fail-requires"
$failCode = $LASTEXITCODE
if ($failCode -eq 90) { throw "requires contract did not abort the call" }

# --- second scenario: state machine + match + List/Str features (test.aegis) ---

$obj2 = Join-Path $tmp "test.o"
& $compiler (Join-Path $root "tests\e2e\test.aegis") --emit-obj $obj2 | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile (test.aegis) failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\testmain.c") -o (Join-Path $tmp "testmain.obj")
if ($LASTEXITCODE -ne 0) { throw "clang compile (testmain.c) failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "testmain.obj") $obj2 -o (Join-Path $tmp "test_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed (test.e2e)" }

$exe2 = Join-Path $tmp "test_e2e.exe"
& $exe2
if ($LASTEXITCODE -ne 0) { throw "e2e (test.aegis) failed with exit $LASTEXITCODE" }

# --- third scenario: event loop with a --main entry point (loop.aegis) ---

$obj3 = Join-Path $tmp "loop.o"
& $compiler (Join-Path $root "tests\e2e\loop.aegis") --main Pip::run --emit-obj $obj3 | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile (loop.aegis) failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\loopmain.c") -o (Join-Path $tmp "loopmain.obj")
if ($LASTEXITCODE -ne 0) { throw "clang compile (loopmain.c) failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "loopmain.obj") $obj3 -o (Join-Path $tmp "loop_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed (loop.e2e)" }

$exe3 = Join-Path $tmp "loop_e2e.exe"
& $exe3
if ($LASTEXITCODE -ne 0) { throw "e2e (loop.aegis) failed with exit $LASTEXITCODE" }

$obj4 = Join-Path $tmp "loopbad.o"
& $compiler (Join-Path $root "tests\e2e\loopbad.aegis") --main Pip::run --emit-obj $obj4 | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis compile (loopbad.aegis) failed" }

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") (Join-Path $tmp "loopmain.obj") $obj4 -o (Join-Path $tmp "loopbad_e2e.exe")
if ($LASTEXITCODE -ne 0) { throw "link failed (loopbad.e2e)" }

& (Join-Path $tmp "loopbad_e2e.exe")
$loopBadCode = $LASTEXITCODE
if ($loopBadCode -eq 0) { throw "loopbad requires violation did not abort (exit 0)" }

# --- L1 scenario: observable programs, ONE compiler command, zero hand-written C ---

$env:AEGIS_CC = (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe")

$helloExe = Join-Path $tmp "hello.exe"
Remove-Item $helloExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\hello.aegis") --emit-exe $helloExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (hello.aegis) failed" }
$helloOut = & $helloExe
if ($LASTEXITCODE -ne 0) { throw "hello.exe failed with exit $LASTEXITCODE" }
if (($helloOut | Select-Object -First 1) -ne "hello from aegis") { throw "hello.exe unexpected output: $helloOut" }

$fizzExe = Join-Path $tmp "fizzbuzz.exe"
Remove-Item $fizzExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\fizzbuzz.aegis") --emit-exe $fizzExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (fizzbuzz.aegis) failed" }
$fizzOut = & $fizzExe
if ($LASTEXITCODE -ne 0) { throw "fizzbuzz.exe failed with exit $LASTEXITCODE" }
$fizz = ($fizzOut -join ",")
if ($fizz -ne "1,2,Fizz,4,Buzz,Fizz,7,8,Fizz,Buzz,11,Fizz,13,14,FizzBuzz") {
    throw "fizzbuzz.exe unexpected output: $fizz"
}

# --- L2 scenario: word-count (string iteration) + graph/range/while traversal ---

$wcExe = Join-Path $tmp "wordcount.exe"
Remove-Item $wcExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\wordcount.aegis") --emit-exe $wcExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (wordcount.aegis) failed" }
$wcOut = & $wcExe
if ($LASTEXITCODE -ne 0) { throw "wordcount.exe failed with exit $LASTEXITCODE" }
if ($wcOut -ne "words=9") { throw "wordcount.exe unexpected output: $wcOut" }

$gExe = Join-Path $tmp "graph.exe"
Remove-Item $gExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\graph.aegis") --emit-exe $gExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (graph.aegis) failed" }
$gOut = & $gExe
if ($LASTEXITCODE -ne 0) { throw "graph.exe failed with exit $LASTEXITCODE" }
$g = ($gOut -join ",")
if ($g -ne "even<10 sum=20,down from 5=5,max=9") { throw "graph.exe unexpected output: $g" }

# --- L2 scenario: sum types ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â ok/err + some/none destructuring and `?` propagation ---

$optExe = Join-Path $tmp "optiondemo.exe"
Remove-Item $optExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\optiondemo.aegis") --emit-exe $optExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (optiondemo.aegis) failed" }
$optOut = & $optExe
if ($LASTEXITCODE -ne 0) { throw "optiondemo.exe failed with exit $LASTEXITCODE" }
$opt = ($optOut -join ",")
if ($opt -ne "present=1,absent,even=8,not-even:odd,present=8,found=7 even=10") {
    throw "optiondemo.exe unexpected output: $opt"
}

# --- L3 scenario: closures + higher-order list methods (hof.aegis) ---

$hofExe = Join-Path $tmp "hof.exe"
Remove-Item $hofExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "examples\hof.aegis") --main HoF::run --emit-exe $hofExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (hof.aegis) failed" }
$hofOut = & $hofExe
if ($LASTEXITCODE -ne 0) { throw "hof.exe failed with exit $LASTEXITCODE" }
$hof = ($hofOut -join ",")
if ($hof -ne "doubled sum=56,even count=2,total=28,sorted=[1,2,3,5,8,9],mul=3 tri[0]=15,inc(10)=11,inc2(41)=42,classify(4)=1 classify(3)=0") {
    throw "hof.exe unexpected output: $hof"
}

# --- L3 negative: container captures must be rejected at semantic analysis ---

$hofbadObj = Join-Path $tmp "hofbad.o"
& $compiler (Join-Path $root "tests\e2e\hofbad.aegis") --emit-obj $hofbadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "hofbad.aegis (container capture) must NOT compile" }

# --- L3 stdlib seed: math + string methods on sealed builtins (stdlib\mathstr.aegis) ---

$stdlibFile = Join-Path $root "stdlib\mathstr.aegis"
$suiteFile = Join-Path $root "tests\e2e\mathstr_suite.aegis"
$badFile = Join-Path $root "tests\e2e\mathstrbad.aegis"

# (a) the stdlib compiles standalone to an object file
$mathStdObj = Join-Path $tmp "mathstr_std.o"
& $compiler $stdlibFile --emit-obj $mathStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\mathstr.aegis) failed" }

# (b) stdlib + its self-test suite compile and run green
$mathCombo = Join-Path $tmp "mathstr_combined.aegis"
$noBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($mathCombo, ([System.IO.File]::ReadAllText($stdlibFile) + "`n" + [System.IO.File]::ReadAllText($suiteFile)), $noBom)
$mathExe = Join-Path $tmp "mathstr.exe"
Remove-Item $mathExe -ErrorAction SilentlyContinue
& $compiler $mathCombo --main Suite::run --emit-exe $mathExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + mathstr_suite) failed" }
$mathOut = & $mathExe
if ($LASTEXITCODE -ne 0) { throw "mathstr.exe failed with exit $LASTEXITCODE" }
if (($mathOut -join ",") -ne "mathstr stdlib suite OK") {
    throw "mathstr.exe unexpected output: $mathOut"
}

# (c) negative: wrong arg type for a sealed-builtin method must fail semantic analysis
$mathBadObj = Join-Path $tmp "mathstrbad.o"
& $compiler $badFile --emit-obj $mathBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "mathstrbad.aegis (arg type mismatch) must NOT compile" }

# (d) M1 negative: math builtin arg types (pow exponent must be a Float)
$powBadObj = Join-Path $tmp "mathbad.o"
& $compiler (Join-Path $root "tests\e2e\mathbad.aegis") --emit-obj $powBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "mathbad.aegis (pow exponent type) must NOT compile" }

# --- M3 file IO: write_file/read_file/file_exists (scratch path via argv[1]) ---
$ioSuite = Join-Path $root "tests\e2e\io_suite.aegis"
$ioExe = Join-Path $tmp "io.exe"
$ioData = Join-Path $tmp "io_data.txt"
Remove-Item $ioExe -ErrorAction SilentlyContinue
Remove-Item $ioData -ErrorAction SilentlyContinue
& $compiler $ioSuite --main Suite::run --emit-exe $ioExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (io_suite.aegis) failed" }
$ioOut = & $ioExe $ioData
if ($LASTEXITCODE -ne 0) { throw "io.exe failed with exit $LASTEXITCODE" }
if (($ioOut -join ",") -ne "io suite OK") { throw "io.exe unexpected output: $ioOut" }
& $compiler (Join-Path $root "tests\e2e\iobad.aegis") --emit-obj (Join-Path $tmp "iobad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "iobad.aegis (read_file arg type) must NOT compile" }

# --- M7 dir listing: list_dir builtin (scratch dir via argv[1], missing via argv[2]) ---
$ldSuite = Join-Path $root "tests\e2e\listdir_suite.aegis"
$ldExe = Join-Path $tmp "listdir.exe"
$ldDir = Join-Path $tmp "listdir_data"
$ldMissing = Join-Path $ldDir "does_not_exist"
Remove-Item $ldExe -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $ldDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $ldDir | Out-Null
[System.IO.File]::WriteAllText((Join-Path $ldDir "alpha.txt"), "a", $noBom)
[System.IO.File]::WriteAllText((Join-Path $ldDir "bravo.txt"), "b", $noBom)
New-Item -ItemType Directory -Path (Join-Path $ldDir "subdir") | Out-Null
& $compiler $ldSuite --main Suite::run --emit-exe $ldExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (listdir_suite.aegis) failed" }
$ldOut = & $ldExe $ldDir $ldMissing
if ($LASTEXITCODE -ne 0) { throw "listdir.exe failed with exit $LASTEXITCODE" }
if (($ldOut -join ",") -ne "list_dir suite OK") { throw "listdir.exe unexpected output: $ldOut" }
& $compiler (Join-Path $root "tests\e2e\listdirbad.aegis") --emit-obj (Join-Path $tmp "listdirbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "listdirbad.aegis (list_dir arg type) must NOT compile" }

# --- M4 time + randomness: seeded PRNG reproducible; now_ms monotonic ---
$randSuite = Join-Path $root "tests\e2e\rand_suite.aegis"
$randExe = Join-Path $tmp "rand.exe"
Remove-Item $randExe -ErrorAction SilentlyContinue
& $compiler $randSuite --main Suite::run --emit-exe $randExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (rand_suite.aegis) failed" }
$randOut = & $randExe
if ($LASTEXITCODE -ne 0) { throw "rand.exe failed with exit $LASTEXITCODE" }
if (($randOut -join ",") -ne "rand suite OK") { throw "rand.exe unexpected output: $randOut" }
& $compiler (Join-Path $root "tests\e2e\randbad.aegis") --emit-obj (Join-Path $tmp "randbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "randbad.aegis (rand_int bound type) must NOT compile" }

# --- M5 collections: list slice + map keys/values/get_or ---
$collSuite = Join-Path $root "tests\e2e\coll_suite.aegis"
$collExe = Join-Path $tmp "coll.exe"
Remove-Item $collExe -ErrorAction SilentlyContinue
& $compiler $collSuite --main Suite::run --emit-exe $collExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (coll_suite.aegis) failed" }
$collOut = & $collExe
if ($LASTEXITCODE -ne 0) { throw "coll.exe failed with exit $LASTEXITCODE" }
if (($collOut -join ",") -ne "coll suite OK") { throw "coll.exe unexpected output: $collOut" }
& $compiler (Join-Path $root "tests\e2e\collbad.aegis") --emit-obj (Join-Path $tmp "collbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "collbad.aegis (slice bound type) must NOT compile" }

# --- else-if chains: parser desugars to nested else { if }, formatter prints it back ---
$elifSuite = Join-Path $root "tests\e2e\elif_suite.aegis"
$elifExe = Join-Path $tmp "elif.exe"
Remove-Item $elifExe -ErrorAction SilentlyContinue
& $compiler $elifSuite --main Suite::run --emit-exe $elifExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (elif_suite.aegis) failed" }
$elifOut = & $elifExe
if ($LASTEXITCODE -ne 0) { throw "elif.exe failed with exit $LASTEXITCODE" }
if (($elifOut -join ",") -ne "elif suite OK") { throw "elif.exe unexpected output: $elifOut" }

# --- block scoping: branch/loop locals are block-local, inner lets shadow ---
$scopeSuite = Join-Path $root "tests\e2e\scope_suite.aegis"
$scopeExe = Join-Path $tmp "scope.exe"
Remove-Item $scopeExe -ErrorAction SilentlyContinue
& $compiler $scopeSuite --main Suite::run --emit-exe $scopeExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (scope_suite.aegis) failed" }
$scopeOut = & $scopeExe
if ($LASTEXITCODE -ne 0) { throw "scope.exe failed with exit $LASTEXITCODE" }
if (($scopeOut -join ",") -ne "scope suite OK") { throw "scope.exe unexpected output: $scopeOut" }
& $compiler (Join-Path $root "tests\e2e\scope_ifbad.aegis") --emit-obj (Join-Path $tmp "scope_ifbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "scope_ifbad.aegis (if-branch let used after the branch) must NOT compile" }
& $compiler (Join-Path $root "tests\e2e\scope_loopbad.aegis") --emit-obj (Join-Path $tmp "scope_loopbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "scope_loopbad.aegis (loop-body let used after the loop) must NOT compile" }

# --- ARC leak suite (runtime release paths) ---
$arcLeakSuite = Join-Path $root "tests\e2e\arc_leak_suite.aegis"
$arcLeakExe = Join-Path $tmp "arc_leak_suite.exe"
Remove-Item $arcLeakExe -ErrorAction SilentlyContinue
& $compiler $arcLeakSuite --main Suite::run --emit-exe $arcLeakExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (arc_leak_suite.aegis) failed" }
$arcLeakOut = & $arcLeakExe
if ($LASTEXITCODE -ne 0) { throw "arc_leak_suite.exe failed with exit $LASTEXITCODE" }
if (($arcLeakOut -join ",") -ne "arc leak suite OK") { throw "arc_leak_suite.exe unexpected output: $arcLeakOut" }

# --- region statement (R-5.2): the arena pops on every exit path ---
$regionSuite = Join-Path $root "tests\e2e\region_suite.aegis"
$regionExe = Join-Path $tmp "region_suite.exe"
Remove-Item $regionExe -ErrorAction SilentlyContinue
& $compiler $regionSuite --main Suite::run --emit-exe $regionExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (region_suite.aegis) failed" }
$regionOut = & $regionExe
if ($LASTEXITCODE -ne 0) { throw "region_suite.exe failed with exit $LASTEXITCODE" }
if (($regionOut -join ",") -ne "region suite OK") { throw "region_suite.exe unexpected output: $regionOut" }
& $compiler (Join-Path $root "tests\e2e\regionbad.aegis") --emit-obj (Join-Path $tmp "regionbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "regionbad.aegis (region value escape) must NOT compile" }

# --- match expressions (M1): match as a value with guards and payloads ---
$matchExprSuite = Join-Path $root "tests\e2e\match_expr_suite.aegis"
$matchExprExe = Join-Path $tmp "match_expr_suite.exe"
Remove-Item $matchExprExe -ErrorAction SilentlyContinue
& $compiler $matchExprSuite --main Suite::run --emit-exe $matchExprExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (match_expr_suite.aegis) failed" }
$matchExprOut = & $matchExprExe
if ($LASTEXITCODE -ne 0) { throw "match_expr_suite.exe failed with exit $LASTEXITCODE" }
if (($matchExprOut -join ",") -ne "match expr suite OK") { throw "match_expr_suite.exe unexpected output: $matchExprOut" }
& $compiler (Join-Path $root "tests\e2e\match_exprbad.aegis") --emit-obj (Join-Path $tmp "match_exprbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "match_exprbad.aegis (arm type mismatch) must NOT compile" }

# --- block expressions (option C): if/match/region value forms ---
$blockExprSuite = Join-Path $root "tests\e2e\block_expr_suite.aegis"
$blockExprExe = Join-Path $tmp "block_expr_suite.exe"
Remove-Item $blockExprExe -ErrorAction SilentlyContinue
& $compiler $blockExprSuite --main Suite::run --emit-exe $blockExprExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (block_expr_suite.aegis) failed" }
$blockExprOut = & $blockExprExe
if ($LASTEXITCODE -ne 0) { throw "block_expr_suite.exe failed with exit $LASTEXITCODE" }
if (($blockExprOut -join ",") -ne "block expr suite OK") { throw "block_expr_suite.exe unexpected output: $blockExprOut" }
& $compiler (Join-Path $root "tests\e2e\blockexprbad.aegis") --emit-obj (Join-Path $tmp "blockexprbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "blockexprbad.aegis (if branch type mismatch) must NOT compile" }

# --- W6.2: buffered file handles ---
$fileIoSuite = Join-Path $root "tests\e2e\file_io_suite.aegis"
$fileIoExe = Join-Path $tmp "file_io_suite.exe"
Remove-Item $fileIoExe -ErrorAction SilentlyContinue
& $compiler $fileIoSuite --main Suite::run --emit-exe $fileIoExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (file_io_suite.aegis) failed" }
$fileIoOut = & $fileIoExe
if ($LASTEXITCODE -ne 0) { throw "file_io_suite.exe failed with exit $LASTEXITCODE" }
if (($fileIoOut -join ",") -ne "file io suite OK") { throw "file_io_suite.exe unexpected output: $fileIoOut" }

# --- W6.3: filesystem watching ---
$watchSuite = Join-Path $root "tests\e2e\watch_suite.aegis"
$watchExe = Join-Path $tmp "watch_suite.exe"
Remove-Item $watchExe -ErrorAction SilentlyContinue
& $compiler $watchSuite --main Suite::run --emit-exe $watchExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (watch_suite.aegis) failed" }
$watchOut = & $watchExe
if ($LASTEXITCODE -ne 0) { throw "watch_suite.exe failed with exit $LASTEXITCODE" }
if (($watchOut -join ",") -ne "watch suite OK") { throw "watch_suite.exe unexpected output: $watchOut" }

# --- W9: CLI framework ---
$cliFwSuite = Join-Path $root "tests\e2e\cli_framework_suite.aegis"
$cliFwExe = Join-Path $tmp "cli_framework_suite.exe"
Remove-Item $cliFwExe -ErrorAction SilentlyContinue
& $compiler $cliFwSuite --main Suite::run --emit-exe $cliFwExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (cli_framework_suite.aegis) failed" }
$cliFwOut = & $cliFwExe
if ($LASTEXITCODE -ne 0) { throw "cli_framework_suite.exe failed with exit $LASTEXITCODE" }
if (($cliFwOut -join ",") -ne "cli framework suite OK") { throw "cli_framework_suite.exe unexpected output: $cliFwOut" }

# --- quick wins: property-based testing and structured logging ---
$pbtSuite = Join-Path $root "tests\e2e\pbt_suite.aegis"
$pbtExe = Join-Path $tmp "pbt_suite.exe"
Remove-Item $pbtExe -ErrorAction SilentlyContinue
& $compiler $pbtSuite --main Suite::run --emit-exe $pbtExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (pbt_suite.aegis) failed" }
$pbtOut = & $pbtExe
if ($LASTEXITCODE -ne 0) { throw "pbt_suite.exe failed with exit $LASTEXITCODE" }
if (($pbtOut -join ",") -notmatch "pbt suite OK") { throw "pbt_suite.exe unexpected output: $pbtOut" }
$logSuite = Join-Path $root "tests\e2e\log_suite.aegis"
$logExe = Join-Path $tmp "log_suite.exe"
Remove-Item $logExe -ErrorAction SilentlyContinue
& $compiler $logSuite --main Suite::run --emit-exe $logExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (log_suite.aegis) failed" }
$logOut = & $logExe
if ($LASTEXITCODE -ne 0) { throw "log_suite.exe failed with exit $LASTEXITCODE" }
if (($logOut -join ",") -notmatch "log suite OK") { throw "log_suite.exe unexpected output: $logOut" }

# --- W5.4: @derive(JsonCodec, CsvCodec) ---
$deriveSuite = Join-Path $root "tests\e2e\derive_suite.aegis"
$deriveExe = Join-Path $tmp "derive_suite.exe"
Remove-Item $deriveExe -ErrorAction SilentlyContinue
& $compiler $deriveSuite --main Suite::run --emit-exe $deriveExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (derive_suite.aegis) failed" }
$deriveOut = & $deriveExe
if ($LASTEXITCODE -ne 0) { throw "derive_suite.exe failed with exit $LASTEXITCODE" }
if (($deriveOut -join ",") -ne "derive suite OK") { throw "derive_suite.exe unexpected output: $deriveOut" }
& $compiler (Join-Path $root "tests\e2e\derivebad.aegis") --emit-obj (Join-Path $tmp "derivebad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "derivebad.aegis (unsupported field type) must NOT compile" }

# --- W6.3b: Unix domain sockets ---
$unixSuite = Join-Path $root "tests\e2e\unix_socket_suite.aegis"
$unixExe = Join-Path $tmp "unix_socket_suite.exe"
Remove-Item $unixExe -ErrorAction SilentlyContinue
& $compiler $unixSuite --main Suite::run --emit-exe $unixExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (unix_socket_suite.aegis) failed" }
$unixOut = & $unixExe
if ($LASTEXITCODE -ne 0) { throw "unix_socket_suite.exe failed with exit $LASTEXITCODE" }
if (($unixOut -join ",") -notmatch "unix socket suite OK") { throw "unix_socket_suite.exe unexpected output: $unixOut" }

# --- crypto: hashes, JWT, platform primitives ---
$cryptoSuite = Join-Path $root "tests\e2e\crypto_suite.aegis"
$cryptoExe = Join-Path $tmp "crypto_suite.exe"
Remove-Item $cryptoExe -ErrorAction SilentlyContinue
& $compiler $cryptoSuite --main Suite::run --emit-exe $cryptoExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (crypto_suite.aegis) failed" }
$cryptoOut = & $cryptoExe
if ($LASTEXITCODE -ne 0) { throw "crypto_suite.exe failed with exit $LASTEXITCODE" }
if (($cryptoOut -join ",") -notmatch "crypto suite OK") { throw "crypto_suite.exe unexpected output: $cryptoOut" }

# --- oauth: PKCE, URL/form builders, OIDC ---
$oauthSuite = Join-Path $root "tests\e2e\oauth_suite.aegis"
$oauthExe = Join-Path $tmp "oauth_suite.exe"
Remove-Item $oauthExe -ErrorAction SilentlyContinue
& $compiler $oauthSuite --main Suite::run --emit-exe $oauthExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (oauth_suite.aegis) failed" }
$oauthOut = & $oauthExe
if ($LASTEXITCODE -ne 0) { throw "oauth_suite.exe failed with exit $LASTEXITCODE" }
if (($oauthOut -join ",") -notmatch "oauth suite OK") { throw "oauth_suite.exe unexpected output: $oauthOut" }

# --- gui: canvas, font, image encoders (headless) ---
$guiSuite = Join-Path $root "tests\e2e\gui_suite.aegis"
$guiExe = Join-Path $tmp "gui_suite.exe"
Remove-Item $guiExe -ErrorAction SilentlyContinue
& $compiler $guiSuite --main Suite::run --emit-exe $guiExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (gui_suite.aegis) failed" }
$guiOut = & $guiExe
if ($LASTEXITCODE -ne 0) { throw "gui_suite.exe failed with exit $LASTEXITCODE" }
if (($guiOut -join ",") -notmatch "gui suite OK") { throw "gui_suite.exe unexpected output: $guiOut" }

# --- struct field of struct type from a parameter (insertvalue regression) ---
$sfSuite = Join-Path $root "tests\e2e\struct_field_suite.aegis"
$sfExe = Join-Path $tmp "struct_field_suite.exe"
Remove-Item $sfExe -ErrorAction SilentlyContinue
& $compiler $sfSuite --main Suite::run --emit-exe $sfExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (struct_field_suite.aegis) failed" }
$sfOut = & $sfExe
if ($LASTEXITCODE -ne 0) { throw "struct_field_suite.exe failed with exit $LASTEXITCODE" }
if (($sfOut -join ",") -notmatch "struct field suite OK") { throw "struct_field_suite.exe unexpected output: $sfOut" }

# --- dead code after a terminator (IR emission regression) ---
$dcSuite = Join-Path $root "tests\e2e\dead_code_suite.aegis"
$dcExe = Join-Path $tmp "dead_code_suite.exe"
Remove-Item $dcExe -ErrorAction SilentlyContinue
& $compiler $dcSuite --main Suite::run --emit-exe $dcExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (dead_code_suite.aegis) failed" }
$dcOut = & $dcExe
if ($LASTEXITCODE -ne 0) { throw "dead_code_suite.exe failed with exit $LASTEXITCODE" }
if (($dcOut -join ",") -notmatch "dead code suite OK") { throw "dead_code_suite.exe unexpected output: $dcOut" }

# --- struct values in boxed slots (use-after-free regression) ---
$ssSuite = Join-Path $root "tests\e2e\struct_slot_suite.aegis"
$ssExe = Join-Path $tmp "struct_slot_suite.exe"
Remove-Item $ssExe -ErrorAction SilentlyContinue
& $compiler $ssSuite --main Suite::run --emit-exe $ssExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (struct_slot_suite.aegis) failed" }
$ssOut = & $ssExe
if ($LASTEXITCODE -ne 0) { throw "struct_slot_suite.exe failed with exit $LASTEXITCODE" }
if (($ssOut -join ",") -notmatch "struct slot suite OK") { throw "struct_slot_suite.exe unexpected output: $ssOut" }

# --- enum with struct payload in a slot (copy-glue regression) ---
$esSuite = Join-Path $root "tests\e2e\enum_slot_suite.aegis"
$esExe = Join-Path $tmp "enum_slot_suite.exe"
Remove-Item $esExe -ErrorAction SilentlyContinue
& $compiler $esSuite --main Suite::run --emit-exe $esExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (enum_slot_suite.aegis) failed" }
$esOut = & $esExe
if ($LASTEXITCODE -ne 0) { throw "enum_slot_suite.exe failed with exit $LASTEXITCODE" }
if (($esOut -join ",") -notmatch "enum slot suite OK") { throw "enum_slot_suite.exe unexpected output: $esOut" }

# --- gui window backend: the demo compiles (no window is opened) ---
$guiDemo = Join-Path $root "examples\gui_demo.aegis"
$guiApp = Join-Path $root "examples\gui_app.aegis"
& $compiler $guiApp $guiDemo --main Demo::main --emit-obj (Join-Path $tmp "gui_demo.o") | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (gui_demo.aegis) failed" }

# --- gui golden frame: renders a fixed form and compares its hash ---
$ggSuite = Join-Path $root "tests\e2e\gui_golden_suite.aegis"
$ggExe = Join-Path $tmp "gui_golden_suite.exe"
Remove-Item $ggExe -ErrorAction SilentlyContinue
& $compiler $ggSuite --main Suite::run --emit-exe $ggExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (gui_golden_suite.aegis) failed" }
$ggOut = & $ggExe
if ($LASTEXITCODE -ne 0) { throw "gui_golden_suite.exe failed with exit $LASTEXITCODE" }
if (($ggOut -join ",") -notmatch "gui golden suite OK") { throw "gui_golden_suite.exe unexpected output: $ggOut" }

# --- gui app golden: the demo app driven by a scenario, frame hashes gated ---
$gaSuite = Join-Path $root "tests\e2e\gui_app_golden_suite.aegis"
$gaExe = Join-Path $tmp "gui_app_golden_suite.exe"
Remove-Item $gaExe -ErrorAction SilentlyContinue
& $compiler $guiApp $gaSuite --main Suite::run --emit-exe $gaExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (gui_app_golden_suite.aegis) failed" }
$gaOut = & $gaExe
if ($LASTEXITCODE -ne 0) { Write-Output "gui_app_golden_suite output: $($gaOut -join ', ')"; throw "gui_app_golden_suite.exe failed with exit $LASTEXITCODE" }
if (($gaOut -join ",") -notmatch "gui app golden suite OK") { Write-Output "gui_app_golden_suite output: $($gaOut -join ', ')"; throw "gui_app_golden_suite.exe unexpected output: $gaOut" }

# --- W5.4: regex engine (groups, captures, replace/split) ---
$regexSuite = Join-Path $root "tests\e2e\regex_suite.aegis"
$regexExe = Join-Path $tmp "regex_suite.exe"
Remove-Item $regexExe -ErrorAction SilentlyContinue
& $compiler $regexSuite --main Suite::run --emit-exe $regexExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (regex_suite.aegis) failed" }
$regexOut = & $regexExe
if ($LASTEXITCODE -ne 0) { throw "regex_suite.exe failed with exit $LASTEXITCODE" }
if (($regexOut -join ",") -ne "regex suite OK") { throw "regex_suite.exe unexpected output: $regexOut" }

# --- M6 flagship: stdlib-spliced text adventure, deterministic argv script ---
$dunCombo = Join-Path $tmp "dungeon_combined.aegis"
$dunNoBom = [System.Text.UTF8Encoding]::new($false)
$dunText = ""
foreach ($f in @("stdlib\mathstr.aegis", "stdlib\stack.aegis", "stdlib\set.aegis", "examples\dungeon.aegis")) {
    $dunText += [System.IO.File]::ReadAllText((Join-Path $root $f)) + "`n"
}
[System.IO.File]::WriteAllText($dunCombo, $dunText, $dunNoBom)
$dunExe = Join-Path $tmp "dungeon.exe"
Remove-Item $dunExe -ErrorAction SilentlyContinue
& $compiler $dunCombo --main Dungeon::run --emit-exe $dunExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (dungeon.aegis) failed" }
Push-Location $tmp
$dunOut = & $dunExe "go north" "go north" "take" "go south" "go east" "attack" "go north" "open" "look"
Pop-Location
if ($LASTEXITCODE -ne 0) { throw "dungeon.exe failed with exit $LASTEXITCODE" }
$dunAll = $dunOut -join "`n"
if ($dunAll -notmatch "the gate opens") { throw "dungeon.exe gate did not open: $dunAll" }
if ($dunAll -notmatch "gold=100 hp=26 rooms=5 steps=9") { throw "dungeon.exe unexpected summary: $dunAll" }
if ($dunAll -notmatch "dungeon done") { throw "dungeon.exe did not finish: $dunAll" }

# --- reference calculator example + behavior cases ---
$calcSrc = Join-Path $root "examples\calc.aegis"
$calcExe = Join-Path $tmp "calc.exe"
Remove-Item $calcExe -ErrorAction SilentlyContinue
& $compiler $calcSrc --main Calc::main --emit-exe $calcExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (examples\calc.aegis) failed" }
foreach ($case in @(
    @("1 + 2 * 3", "7"),
    @("sqrt(16) + 2^10", "1028"),
    @("2^3^2", "512"),
    @("-2^2", "-4"),
    @("10 / 4", "2.5")
)) {
    $argv = @($case[0] -split '\s+')
    $out = ((& $calcExe @argv 2>&1) | Out-String).Trim()
    if ($out -ne $case[1]) { throw "calc.exe '$($case[0])' -> '$out' (want $($case[1]))" }
}

# --- struct arguments passed by value (pointee-pointer ABI) ---
$saSuite = Join-Path $root "tests\e2e\struct_arg_suite.aegis"
$saExe = Join-Path $tmp "structarg.exe"
Remove-Item $saExe -ErrorAction SilentlyContinue
& $compiler $saSuite --main Suite::run --emit-exe $saExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (struct_arg_suite.aegis) failed" }
$saOut = & $saExe
if ($LASTEXITCODE -ne 0) { throw "structarg.exe failed with exit $LASTEXITCODE" }
if (($saOut -join ",") -ne "struct arg suite OK") { throw "structarg.exe unexpected output: $saOut" }

# --- L3c stdlib: string split/join/trim builtins + an Aegis Stack collection ---

# (a) string builtins self-test (no external deps): split/join/trim
$strSuite = Join-Path $root "tests\e2e\strutils_suite.aegis"
$strExe = Join-Path $tmp "strutils.exe"
Remove-Item $strExe -ErrorAction SilentlyContinue
& $compiler $strSuite --main Suite::run --emit-exe $strExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (strutils_suite.aegis) failed" }
$strOut = & $strExe
if ($LASTEXITCODE -ne 0) { throw "strutils.exe failed with exit $LASTEXITCODE" }
if (($strOut -join ",") -ne "strutils stdlib suite OK") {
    throw "strutils.exe unexpected output: $strOut"
}

# --- L3f sealed-builtin stdlib methods: List membership/shape + String case/repeat ---
$builtinSuite = Join-Path $root "tests\e2e\builtin_suite.aegis"
$builtinExe = Join-Path $tmp "builtin.exe"
Remove-Item $builtinExe -ErrorAction SilentlyContinue
& $compiler $builtinSuite --main Suite::run --emit-exe $builtinExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (builtin_suite.aegis) failed" }
$builtinOut = & $builtinExe
if ($LASTEXITCODE -ne 0) { throw "builtin.exe failed with exit $LASTEXITCODE" }
if (($builtinOut -join ",") -ne "builtin stdlib suite OK") {
    throw "builtin.exe unexpected output: $builtinOut"
}
& $compiler (Join-Path $root "tests\e2e\builtinbad.aegis") --emit-obj (Join-Path $tmp "builtinbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "builtinbad.aegis (repeat count type) must NOT compile" }

# --- S6.2: zero-copy string views (substring/trim/split borrow parent bytes) ---
$viewSuite = Join-Path $root "tests\e2e\view_suite.aegis"
$viewExe = Join-Path $tmp "view.exe"
Remove-Item $viewExe -ErrorAction SilentlyContinue
& $compiler $viewSuite --main Suite::run --emit-exe $viewExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (view_suite.aegis) failed" }
$viewOut = & $viewExe
if ($LASTEXITCODE -ne 0) { throw "view.exe failed with exit $LASTEXITCODE" }
$viewText = $viewOut -join "`n"
if ($viewText -notlike "*view suite OK*" -or $viewText -notlike "*answer*") {
    throw "view.exe unexpected output: $viewOut"
}

# --- S7: UTF-8 aware string methods (char_count/char_at/byte_index_of_char/case) ---
$utf8Suite = Join-Path $root "tests\e2e\utf8_suite.aegis"
$utf8Exe = Join-Path $tmp "utf8.exe"
Remove-Item $utf8Exe -ErrorAction SilentlyContinue
& $compiler $utf8Suite --main Suite::run --emit-exe $utf8Exe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (utf8_suite.aegis) failed" }
$utf8Out = & $utf8Exe
if ($LASTEXITCODE -ne 0) { throw "utf8.exe failed with exit $LASTEXITCODE" }
if (($utf8Out -join ",") -ne "utf8 suite OK") {
    throw "utf8.exe unexpected output: $utf8Out"
}

# --- L4a generic methods: type args in the method name, monomorphized clones ---
$gmSuite = Join-Path $root "tests\e2e\generic_method_suite.aegis"
$gmExe = Join-Path $tmp "genericmethod.exe"
Remove-Item $gmExe -ErrorAction SilentlyContinue
& $compiler $gmSuite --main Suite::run --emit-exe $gmExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (generic_method_suite.aegis) failed" }
$gmOut = & $gmExe
if ($LASTEXITCODE -ne 0) { throw "genericmethod.exe failed with exit $LASTEXITCODE" }
if (($gmOut -join ",") -ne "generic methods suite OK") {
    throw "genericmethod.exe unexpected output: $gmOut"
}
& $compiler (Join-Path $root "tests\e2e\generic_methodbad.aegis") --emit-obj (Join-Path $tmp "genericmethodbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "generic_methodbad.aegis (bad generic arity) must NOT compile" }

# --- L4a generic traits: traits with type parameters pinned by impls ---
$gtSuite = Join-Path $root "tests\e2e\generic_trait_suite.aegis"
$gtExe = Join-Path $tmp "generictrait.exe"
Remove-Item $gtExe -ErrorAction SilentlyContinue
& $compiler $gtSuite --main Suite::run --emit-exe $gtExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (generic_trait_suite.aegis) failed" }
$gtOut = & $gtExe
if ($LASTEXITCODE -ne 0) { throw "generictrait.exe failed with exit $LASTEXITCODE" }
if (($gtOut -join ",") -ne "generic trait suite OK") {
    throw "generictrait.exe unexpected output: $gtOut"
}
& $compiler (Join-Path $root "tests\e2e\generic_traitbad.aegis") --emit-obj (Join-Path $tmp "generic_traitbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "generic_traitbad.aegis (bad generic trait) must NOT compile" }

# --- L4a trait bounds: type parameters can require traits ---
$tbSuite = Join-Path $root "tests\e2e\trait_bounds_suite.aegis"
$tbExe = Join-Path $tmp "traitbounds.exe"
Remove-Item $tbExe -ErrorAction SilentlyContinue
& $compiler $tbSuite --main Suite::run --emit-exe $tbExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (trait_bounds_suite.aegis) failed" }
$tbOut = & $tbExe
if ($LASTEXITCODE -ne 0) { throw "traitbounds.exe failed with exit $LASTEXITCODE" }
if (($tbOut -join ",") -ne "trait bounds suite OK") {
    throw "traitbounds.exe unexpected output: $tbOut"
}
& $compiler (Join-Path $root "tests\e2e\trait_boundsbad.aegis") --emit-obj (Join-Path $tmp "trait_boundsbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "trait_boundsbad.aegis (bound violation) must NOT compile" }

# --- L3 trait objects: dynamic dispatch through trait references ---
$toSuite = Join-Path $root "tests\e2e\trait_objects_suite.aegis"
$toExe = Join-Path $tmp "traitobjects.exe"
Remove-Item $toExe -ErrorAction SilentlyContinue
& $compiler $toSuite --main Suite::run --emit-exe $toExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (trait_objects_suite.aegis) failed" }
$toOut = & $toExe
if ($LASTEXITCODE -ne 0) { throw "traitobjects.exe failed with exit $LASTEXITCODE" }
if (($toOut -join ",") -ne "trait objects suite OK") {
    throw "traitobjects.exe unexpected output: $toOut"
}

# --- L3 contract subsumption: impl contracts must subsume trait contracts ---
$csSuite = Join-Path $root "tests\e2e\contract_subsumption_suite.aegis"
$csExe = Join-Path $tmp "contractsubsumption.exe"
Remove-Item $csExe -ErrorAction SilentlyContinue
& $compiler $csSuite --main Suite::run --emit-exe $csExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (contract_subsumption_suite.aegis) failed" }
$csOut = & $csExe
if ($LASTEXITCODE -ne 0) { throw "contractsubsumption.exe failed with exit $LASTEXITCODE" }
if (($csOut -join ",") -ne "contract subsumption suite OK") {
    throw "contractsubsumption.exe unexpected output: $csOut"
}
& $compiler (Join-Path $root "tests\e2e\contract_subsumptionbad.aegis") --emit-obj (Join-Path $tmp "contract_subsumptionbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "contract_subsumptionbad.aegis (invalid subsumption) must NOT compile" }

# --- L5 static contract verification ---
$vSuite = Join-Path $root "tests\e2e\verify_suite.aegis"
$vExe = Join-Path $tmp "verify.exe"
Remove-Item $vExe -ErrorAction SilentlyContinue
& $compiler $vSuite --verify --main Suite::run --emit-exe $vExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --verify --emit-exe (verify_suite.aegis) failed" }
$vOut = & $vExe
if ($LASTEXITCODE -ne 0) { throw "verify.exe failed with exit $LASTEXITCODE" }
if (($vOut -join ",") -ne "verify suite OK") {
    throw "verify.exe unexpected output: $vOut"
}
& $compiler (Join-Path $root "tests\e2e\verifybad.aegis") --verify --emit-obj (Join-Path $tmp "verifybad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "verifybad.aegis (contradictory requires) must NOT verify" }

# (b) the Stack stdlib compiles standalone to an object file
$stackStdlib = Join-Path $root "stdlib\stack.aegis"
$stackStdObj = Join-Path $tmp "stack_std.o"
& $compiler $stackStdlib --emit-obj $stackStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\stack.aegis) failed" }

# (c) stack stdlib + its self-test suite compile and run green
$stackCombo = Join-Path $tmp "stack_combined.aegis"
[System.IO.File]::WriteAllText($stackCombo, ([System.IO.File]::ReadAllText($stackStdlib) + "`n" + [System.IO.File]::ReadAllText((Join-Path $root "tests\e2e\stack_suite.aegis"))), $noBom)
$stackExe = Join-Path $tmp "stack.exe"
Remove-Item $stackExe -ErrorAction SilentlyContinue
& $compiler $stackCombo --main Suite::run --emit-exe $stackExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + stack_suite) failed" }
$stackOut = & $stackExe
if ($LASTEXITCODE -ne 0) { throw "stack.exe failed with exit $LASTEXITCODE" }
if (($stackOut -join ",") -ne "stack stdlib suite OK") {
    throw "stack.exe unexpected output: $stackOut"
}

# (d) negatives: split delimiter type + pop-on-immutable-list must fail
& $compiler (Join-Path $root "tests\e2e\strutilsbad.aegis") --emit-obj (Join-Path $tmp "strutilsbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "strutilsbad.aegis (split delimiter type) must NOT compile" }
& $compiler (Join-Path $root "tests\e2e\listpopbad.aegis") --emit-obj (Join-Path $tmp "listpopbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "listpopbad.aegis (pop on immutable list) must NOT compile" }

# --- L3d collections: Set (Map-backed), Queue (List-backed), Deque (two-stack) ---

foreach ($coll in @("set", "queue", "deque")) {
    # (a) the collection stdlib compiles standalone to an object file
    $collStdlib = Join-Path $root "stdlib\$coll.aegis"
    $collStdObj = Join-Path $tmp "${coll}_std.o"
    & $compiler $collStdlib --emit-obj $collStdObj | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\$coll.aegis) failed" }

    # (b) stdlib + its self-test suite compile and run green
    $collCombo = Join-Path $tmp "${coll}_combined.aegis"
    [System.IO.File]::WriteAllText($collCombo, ([System.IO.File]::ReadAllText($collStdlib) + "`n" + [System.IO.File]::ReadAllText((Join-Path $root "tests\e2e\${coll}_suite.aegis"))), $noBom)
    $collExe = Join-Path $tmp "$coll.exe"
    Remove-Item $collExe -ErrorAction SilentlyContinue
    & $compiler $collCombo --main Suite::run --emit-exe $collExe | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + ${coll}_suite) failed" }
    $collOut = & $collExe
    if ($LASTEXITCODE -ne 0) { throw "${coll}.exe failed with exit $LASTEXITCODE" }
    if (($collOut -join ",") -ne "${coll} stdlib suite OK") {
        throw "${coll}.exe unexpected output: $collOut"
    }
}

# (c) negative: Map.remove on an immutable map must fail
& $compiler (Join-Path $root "tests\e2e\mapremovebad.aegis") --emit-obj (Join-Path $tmp "mapremovebad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "mapremovebad.aegis (remove on immutable map) must NOT compile" }

# --- L3e traits: named method sets with contract specs, static dispatch ---

# (a) two structs implement the same trait; calls resolve statically and run green
$traitSuite = Join-Path $root "tests\e2e\trait_suite.aegis"
$traitExe = Join-Path $tmp "trait.exe"
Remove-Item $traitExe -ErrorAction SilentlyContinue
& $compiler $traitSuite --main Suite::run --emit-exe $traitExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (trait_suite.aegis) failed" }
$traitOut = & $traitExe
if ($LASTEXITCODE -ne 0) { throw "trait.exe failed with exit $LASTEXITCODE" }
if (($traitOut -join ",") -ne "trait suite OK") {
    throw "trait.exe unexpected output: $traitOut"
}

# (b) negative: an impl omitting a required trait method must fail
& $compiler (Join-Path $root "tests\e2e\traitbad.aegis") --emit-obj (Join-Path $tmp "traitbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "traitbad.aegis (missing trait method) must NOT compile" }

# --- L3c string interpolation: first-class {expr} holes in string literals ---

$interpSuite = Join-Path $root "tests\e2e\interp_suite.aegis"
$interpExe = Join-Path $tmp "interp.exe"
Remove-Item $interpExe -ErrorAction SilentlyContinue
& $compiler $interpSuite --main Suite::run --emit-exe $interpExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (interp_suite.aegis) failed" }
$interpOut = & $interpExe
if ($LASTEXITCODE -ne 0) { throw "interp.exe failed with exit $LASTEXITCODE" }
if (($interpOut -join ",") -ne "interp suite OK") {
    throw "interp.exe unexpected output: $interpOut"
}
& $compiler (Join-Path $root "tests\e2e\interpbad.aegis") --emit-obj (Join-Path $tmp "interpbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "interpbad.aegis (container interpolation) must NOT compile" }

# --- L3 gateway: map/filter/reduce pipeline runs end-to-end through stdlib collections ---

$pipelineExe = Join-Path $tmp "pipeline.exe"
Remove-Item $pipelineExe -ErrorAction SilentlyContinue
# the pipeline reaches into Set, Queue and Stack, so the stdlib seed modules are concatenated in front
$noBom = (New-Object System.Text.UTF8Encoding($false))
$pipelineSrc = ([System.IO.File]::ReadAllText((Join-Path $root "stdlib\set.aegis")) + "`n" +
                [System.IO.File]::ReadAllText((Join-Path $root "stdlib\queue.aegis")) + "`n" +
                [System.IO.File]::ReadAllText((Join-Path $root "stdlib\stack.aegis")) + "`n" +
                [System.IO.File]::ReadAllText((Join-Path $root "tests\e2e\pipeline_suite.aegis")))
$pipelineCombo = Join-Path $tmp "pipeline_combo.aegis"
[System.IO.File]::WriteAllText($pipelineCombo, $pipelineSrc, $noBom)
& $compiler $pipelineCombo --main Suite::run --emit-exe $pipelineExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + pipeline_suite) failed" }
$pipelineOut = & $pipelineExe
if ($LASTEXITCODE -ne 0) { throw "pipeline.exe failed with exit $LASTEXITCODE" }
if (($pipelineOut -join ",") -ne "pipeline suite OK") {
    throw "pipeline.exe unexpected output: $pipelineOut"
}

# --- L4 generics: user-defined generic structs with monomorphization ---

# (a) positive: generic struct instantiated with different type arguments
$genericExe = Join-Path $tmp "generic.exe"
Remove-Item $genericExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\generic_suite.aegis") --main Suite::run --emit-exe $genericExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (generic_suite.aegis) failed" }
$genericOut = & $genericExe
if ($LASTEXITCODE -ne 0) { throw "generic.exe failed with exit $LASTEXITCODE" }
if (($genericOut -join ",") -ne "generics suite OK") {
    throw "generic.exe unexpected output: $genericOut"
}

# (b) negative: generic struct with wrong number of type arguments must fail
& $compiler (Join-Path $root "tests\e2e\genericbad.aegis") --emit-obj (Join-Path $tmp "genericbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "genericbad.aegis (wrong arity) must NOT compile" }

# (b2) negative: generic impl with wrong arity must fail
& $compiler (Join-Path $root "tests\e2e\generic_implbad.aegis") --emit-obj (Join-Path $tmp "generic_implbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "generic_implbad.aegis (wrong impl arity) must NOT compile" }

# (c) positive: nested generic instantiations
$nestedExe = Join-Path $tmp "nested.exe"
Remove-Item $nestedExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\nested_generics.aegis") --main Suite::run --emit-exe $nestedExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (nested_generics.aegis) failed" }
$nestedOut = & $nestedExe
if ($LASTEXITCODE -ne 0) { throw "nested.exe failed with exit $LASTEXITCODE" }
if (($nestedOut -join ",") -ne "nested generics OK") {
    throw "nested.exe unexpected output: $nestedOut"
}

# --- L4b modules: multi-file compilation ---

# (a) positive: compile multiple source files together
$modulesExe = Join-Path $tmp "modules.exe"
Remove-Item $modulesExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\modules\lib.aegis") (Join-Path $root "tests\e2e\modules\main.aegis") --main MainSuite::run --emit-exe $modulesExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (multi-file modules) failed" }
$modulesOut = & $modulesExe
if ($LASTEXITCODE -ne 0) { throw "modules.exe failed with exit $LASTEXITCODE" }
if (($modulesOut -join ",") -ne "modules suite OK") {
    throw "modules.exe unexpected output: $modulesOut"
}

# (b) positive: pub struct/fields/methods usable across modules (visibility)
$visExe = Join-Path $tmp "visibility.exe"
Remove-Item $visExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\visibility.aegis") --main VisApp::run --emit-exe $visExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (visibility.aegis) failed" }
$visOut = & $visExe
if ($LASTEXITCODE -ne 0) { throw "visibility.exe failed with exit $LASTEXITCODE" }
if (($visOut -join ",") -ne "visibility suite OK") {
    throw "visibility.exe unexpected output: $visOut"
}

# (c) negative: private struct / private field must not cross modules
& $compiler (Join-Path $root "tests\e2e\visibilitybad.aegis") --emit-obj (Join-Path $tmp "visbad1.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "visibilitybad.aegis (private struct) must NOT compile" }
& $compiler (Join-Path $root "tests\e2e\visbad_field.aegis") --emit-obj (Join-Path $tmp "visbad2.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "visbad_field.aegis (private field) must NOT compile" }

# --- L4 archive linking: --emit-archive + archive/object link mode ---

$archiveLib = Join-Path $tmp "archive_suite.a"
$archiveExe = Join-Path $tmp "archive_suite.exe"
$archiveObj = Join-Path $tmp "archive_suite.o"
$archiveObjExe = Join-Path $tmp "archive_suite_obj.exe"
Remove-Item $archiveLib, $archiveExe, $archiveObj, $archiveObjExe -ErrorAction SilentlyContinue

# (a) compile sources to a static archive
& $compiler (Join-Path $root "tests\e2e\archive_suite.aegis") --main ArchiveSuite::run --emit-archive $archiveLib | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-archive (archive_suite.aegis) failed" }
if (-not (Test-Path $archiveLib)) { throw "archive not produced: $archiveLib" }

# (b) link the archive alone into an executable
& $compiler $archiveLib --emit-exe $archiveExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis archive --emit-exe failed" }
$archiveOut = & $archiveExe
if ($LASTEXITCODE -ne 0) { throw "archive_suite.exe failed with exit $LASTEXITCODE" }
if (($archiveOut -join ",") -ne "archive suite OK") {
    throw "archive_suite.exe unexpected output: $archiveOut"
}

# (c) object linking: compile to .o, then link the object alone into an exe
& $compiler (Join-Path $root "tests\e2e\archive_suite.aegis") --main ArchiveSuite::run --emit-obj $archiveObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (archive_suite.aegis) failed" }
& $compiler $archiveObj --emit-exe $archiveObjExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis object --emit-exe failed" }
$archiveObjOut = & $archiveObjExe
if ($LASTEXITCODE -ne 0) { throw "archive_suite_obj.exe failed with exit $LASTEXITCODE" }
if (($archiveObjOut -join ",") -ne "archive suite OK") {
    throw "archive_suite_obj.exe unexpected output: $archiveObjOut"
}

# (d) negative: mixing sources with objects without --emit-exe is a usage error
& $compiler (Join-Path $root "tests\e2e\archive_suite.aegis") $archiveObj --emit-obj (Join-Path $tmp "mixed.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "mixing .aegis with object inputs without --emit-exe must be rejected" }

# --- L4c FFI: extern "C" function declarations ---

# (a) positive: call C functions from Aegis
$externC = Join-Path $tmp "extern_test.o"
$externAegis = Join-Path $tmp "extern_suite.o"
$externMain = Join-Path $tmp "extern_main.o"
$externExe = Join-Path $tmp "extern_suite.exe"
Remove-Item $externC, $externAegis, $externMain, $externExe -ErrorAction SilentlyContinue

# Compile C functions
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\extern_test.c") -o $externC
if ($LASTEXITCODE -ne 0) { throw "clang compile (extern_test.c) failed" }

# Compile Aegis to object
& $compiler (Join-Path $root "tests\e2e\extern_suite.aegis") --emit-obj $externAegis | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (extern_suite.aegis) failed" }

# Compile main driver
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\extern_main.c") -o $externMain
if ($LASTEXITCODE -ne 0) { throw "clang compile (extern_main.c) failed" }

# Link everything
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld (Join-Path $tmp "runtime.obj") $externC $externAegis $externMain -o $externExe
if ($LASTEXITCODE -ne 0) { throw "link (extern suite) failed" }

$externOut = & $externExe
if ($LASTEXITCODE -ne 0) { throw "extern_suite.exe failed with exit $LASTEXITCODE" }
if (($externOut -join ",") -ne "extern suite OK") {
    throw "extern_suite.exe unexpected output: $externOut"
}

# (b) I7: one command links aegis sources + C sources into an executable
$singleExe = Join-Path $tmp "extern_single.exe"
& $compiler (Join-Path $root "tests\e2e\extern_suite.aegis") (Join-Path $root "tests\e2e\extern_test.c") --main Suite::run --emit-exe $singleExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis single-command extern link failed" }
$singleOut = & $singleExe
if ($LASTEXITCODE -ne 0) { throw "extern_single.exe failed with exit $LASTEXITCODE" }
if (($singleOut -join ",") -ne "extern suite OK") {
    throw "extern_single.exe unexpected output: $singleOut"
}

# (c) I7: one command links aegis sources + an object file
$mixObjExe = Join-Path $tmp "extern_mixobj.exe"
& $compiler (Join-Path $root "tests\e2e\extern_suite.aegis") $externC --main Suite::run --emit-exe $mixObjExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis mixed (source + object) link failed" }
$mixObjOut = & $mixObjExe
if ($LASTEXITCODE -ne 0) { throw "extern_mixobj.exe failed with exit $LASTEXITCODE" }
if (($mixObjOut -join ",") -ne "extern suite OK") {
    throw "extern_mixobj.exe unexpected output: $mixObjOut"
}

# (c) I2: opaque handles. Aegis holds a C pointer it never dereferences,
# checks it for null, compares it for identity, and the C side sees the value.
$handleExe = Join-Path $tmp "handle_suite.exe"
& $compiler (Join-Path $root "tests\e2e\handle_suite.aegis") (Join-Path $root "tests\e2e\handle_test.c") --main Suite::run --emit-exe $handleExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis handle suite link failed" }
$handleOut = & $handleExe
if ($LASTEXITCODE -ne 0) { throw "handle_suite.exe failed with exit $LASTEXITCODE" }
$handleJoined = $handleOut -join ","
if ($handleJoined -notlike "*handle suite OK*") {
    throw "handle_suite.exe unexpected output: $handleOut"
}
if ($handleJoined -notlike "ok: live handle is not null*") {
    throw "handle_suite.exe missing live-handle check: $handleOut"
}
if ($handleJoined -notlike "*ok: null handle*") {
    throw "handle_suite.exe missing null check: $handleOut"
}

# a handle is opaque: no field read through it
$handleBadObj = Join-Path $tmp "handlebad.o"
& $compiler (Join-Path $root "tests\e2e\handlebad.aegis") --emit-obj $handleBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "handlebad.aegis compiled but a handle must be opaque" }

# (c2) I3: out params. `out name: T` means `T*` ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â the compiler allocates a
# slot, passes its address, and binds the callee's write as a fresh local.
$outExe = Join-Path $tmp "out_suite.exe"
& $compiler (Join-Path $root "tests\e2e\out_suite.aegis") (Join-Path $root "tests\e2e\out_host.c") --main Suite::run --emit-exe $outExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis out suite link failed" }
$outOut = & $outExe
if ($LASTEXITCODE -ne 0) { throw "out_suite.exe failed with exit $LASTEXITCODE" }
$outJoined = $outOut -join ","
if ($outJoined -notlike "*out suite OK*") {
    throw "out_suite.exe unexpected output: $outOut"
}
if ($outJoined -notlike "*ok: out Str write-back is boom*") {
    throw "out_suite.exe missing Str write-back check: $outOut"
}

# an out param cannot be filled by an ordinary value
$outBadObj = Join-Path $tmp "outbad.o"
& $compiler (Join-Path $root "tests\e2e\outbad.aegis") --emit-obj $outBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "outbad.aegis compiled but an out param needs an 'out name' argument" }

# (c3) I4: C-string marshaling. `-> Str` extern returns and out-Str readbacks
# are snapshotted into owned Aegis Strings (NULL C strings read back as ""),
# and aegis_str_cstr (the declared intrinsic) snapshots an Aegis Str.
$cstrExe = Join-Path $tmp "cstr_suite.exe"
& $compiler (Join-Path $root "tests\e2e\cstr_suite.aegis") (Join-Path $root "tests\e2e\cstr_host.c") --main Suite::run --emit-exe $cstrExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis cstr suite link failed" }
$cstrOut = & $cstrExe
if ($LASTEXITCODE -ne 0) { throw "cstr_suite.exe failed with exit $LASTEXITCODE" }
$cstrJoined = $cstrOut -join ","
if ($cstrJoined -notlike "*cstr suite OK*") {
    throw "cstr_suite.exe unexpected output: $cstrOut"
}

# (c4) I5: C callbacks. An extern fn may take a C function pointer; Aegis
# closures marshal to a generated C-ABI thunk (aegis.cb.N) whose registry
# keeps captured env blocks alive across (and after) the C call.
$cbExe = Join-Path $tmp "cb_suite.exe"
& $compiler (Join-Path $root "tests\e2e\cb_suite.aegis") (Join-Path $root "tests\e2e\cb_host.c") --main Suite::run --emit-exe $cbExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis cb suite link failed" }
$cbOut = & $cbExe
if ($LASTEXITCODE -ne 0) { throw "cb_suite.exe failed with exit $LASTEXITCODE" }
$cbJoined = $cbOut -join ","
if ($cbJoined -notlike "*cb suite OK*") {
    throw "cb_suite.exe unexpected output: $cbOut"
}

# callback closure signature must match the declared fn type
$cbBadObj = Join-Path $tmp "cbbad.o"
& $compiler (Join-Path $root "tests\e2e\cbbad.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "cbbad.aegis compiled but the cb closure signature must match" }

# a callback param takes a lambda literal, not a closure value
& $compiler (Join-Path $root "tests\e2e\cbbad2.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "cbbad2.aegis compiled but a cb param needs a closure literal" }

# callback signatures are C-scalar/Str-only
& $compiler (Join-Path $root "tests\e2e\cbbad3.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "cbbad3.aegis compiled but cb signatures are scalar/Str-only" }

# (c5) I6: extern structs. C-layout structs cross the boundary by value as
# params, by pointer through `out name`, and (I9) by value as a return.
$csExe = Join-Path $tmp "struct_abi.exe"
& $compiler (Join-Path $root "tests\e2e\struct_abi.aegis") (Join-Path $root "tests\e2e\struct_host.c") --main Suite::run --emit-exe $csExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis extern struct suite link failed" }
$csOut = & $csExe
if ($LASTEXITCODE -ne 0) { throw "struct_abi.exe failed with exit $LASTEXITCODE" }
$csJoined = $csOut -join ","
if ($csJoined -notlike "*extern struct suite OK*") {
    throw "struct_abi.exe unexpected output: $csOut"
}

# extern struct fields are C data only
& $compiler (Join-Path $root "tests\e2e\structbad.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "structbad.aegis compiled but extern struct fields are C data only" }

# a non-C Aegis struct may not be returned by value from an extern fn
& $compiler (Join-Path $root "tests\e2e\structbad2.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "structbad2.aegis compiled but a non-C struct return needs an 'out' param" }

# extern struct fields may not be mut/pub (layout modifiers are meaningless)
& $compiler (Join-Path $root "tests\e2e\structbad3.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "structbad3.aegis compiled but extern struct fields may not be mut/pub" }

# an Aegis struct cannot sit inside an extern struct
& $compiler (Join-Path $root "tests\e2e\structbad4.aegis") --emit-obj $cbBadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "structbad4.aegis compiled but nested fields must be extern structs" }

# (d) I7: -L/-l resolve a static archive at the final link
$helperLib = Join-Path $tmp "helper.lib"
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\llvm-ar.exe") rcs $helperLib $externC
if ($LASTEXITCODE -ne 0) { throw "llvm-ar rcs (helper.lib) failed" }
$archExe = Join-Path $tmp "extern_arch.exe"
& $compiler (Join-Path $root "tests\e2e\extern_suite.aegis") --main Suite::run -L $tmp -l helper --emit-exe $archExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis -L/-l link failed" }
$archOut = & $archExe
if ($LASTEXITCODE -ne 0) { throw "extern_arch.exe failed with exit $LASTEXITCODE" }
if (($archOut -join ",") -ne "extern suite OK") {
    throw "extern_arch.exe unexpected output: $archOut"
}

# (e) I7: AEGIS_LIBRARY_PATH supplies -L dirs for -l at the final link
$envExe = Join-Path $tmp "extern_env.exe"
$env:AEGIS_LIBRARY_PATH = $tmp
& $compiler (Join-Path $root "tests\e2e\extern_suite.aegis") --main Suite::run -l helper --emit-exe $envExe | Out-Null
$envAegisExit = $LASTEXITCODE
Remove-Item Env:\AEGIS_LIBRARY_PATH
if ($envAegisExit -ne 0) { throw "aegis AEGIS_LIBRARY_PATH link failed" }
$envOut = & $envExe
if ($LASTEXITCODE -ne 0) { throw "extern_env.exe failed with exit $LASTEXITCODE" }
if (($envOut -join ",") -ne "extern suite OK") {
    throw "extern_env.exe unexpected output: $envOut"
}

# --- I8 export fn + C library emission: --emit-lib / --emit-dylib ---

$expHelper = Join-Path $tmp "export_helper.o"
$expHost = Join-Path $tmp "export_host.o"
$staticLib = Join-Path $tmp "export_static.lib"
$expStaticExe = Join-Path $tmp "export_static.exe"
$expDylib = Join-Path $tmp "export_lib.dll"
$expImportLib = Join-Path $tmp "export_lib.lib"
$expHostExe = Join-Path $tmp "export_dylib.exe"
Remove-Item $expHelper, $expHost, $staticLib, $expStaticExe, $expDylib, $expImportLib, $expHostExe -ErrorAction SilentlyContinue

# (a) --emit-lib writes a static archive holding the Aegis object
& $compiler (Join-Path $root "tests\e2e\export_lib.aegis") --emit-lib $staticLib | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-lib (export_lib.aegis) failed" }
if (-not (Test-Path $staticLib)) { throw "static lib not produced: $staticLib" }

# (b) a C host links the static lib (it supplies main + runtime) and calls the exports
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\extern_test.c") -o $expHelper
if ($LASTEXITCODE -ne 0) { throw "clang compile (extern_test.c) failed" }
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\export_lib_host.c") -o $expHost
if ($LASTEXITCODE -ne 0) { throw "clang compile (export_lib_host.c) failed" }
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld $expHost $staticLib $expHelper (Join-Path $tmp "runtime.obj") -o $expStaticExe
if ($LASTEXITCODE -ne 0) { throw "link (static export lib host) failed" }
$expStaticOut = & $expStaticExe
if ($LASTEXITCODE -ne 0) { throw "export_static.exe failed with exit $LASTEXITCODE" }
if (($expStaticOut -join ",") -ne "export lib OK") {
    throw "export_static.exe unexpected output: $expStaticOut"
}

# (c) --emit-dylib links runtime.c in and writes a DLL plus an import library
# named after the DLL base (<base>.lib)
& $compiler (Join-Path $root "tests\e2e\export_lib.aegis") (Join-Path $root "tests\e2e\extern_test.c") --emit-dylib $expDylib | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-dylib (export_lib.aegis) failed" }
if (-not (Test-Path $expDylib)) { throw "dylib not produced: $expDylib" }
if (-not (Test-Path $expImportLib)) { throw "import lib not produced next to $expDylib" }

# (d) a C host links the import library and calls through the DLL at load time
$env:PATH = "$tmp;$env:PATH"
& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -fuse-ld=lld $expHost $expImportLib -o $expHostExe
if ($LASTEXITCODE -ne 0) { throw "link (dylib import lib host) failed" }
$expDylibOut = & $expHostExe
if ($LASTEXITCODE -ne 0) { throw "export_dylib.exe failed with exit $LASTEXITCODE" }
if (($expDylibOut -join ",") -ne "export lib OK") {
    throw "export_dylib.exe unexpected output: $expDylibOut"
}

# (e) negative: a non-scalar export param must NOT compile
& $compiler (Join-Path $root "tests\e2e\exportbad.aegis") --emit-lib (Join-Path $tmp "exportbad.lib") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "exportbad.aegis (String export param) must NOT compile" }

# --- I1 widths: sized ints/floats + exact FFI boundary (uint32_t) ---

# (a) positive: widths, conversions, and a u32 extern round-trip
$widthC = Join-Path $tmp "width_test.o"
$widthObj = Join-Path $tmp "width_suite.o"
$widthExe = Join-Path $tmp "width_suite.exe"
Remove-Item $widthC, $widthObj, $widthExe -ErrorAction SilentlyContinue

& (Join-Path $env:LLVM_SYS_221_PREFIX "bin\clang.exe") --target=x86_64-pc-windows-msvc -c (Join-Path $root "tests\e2e\width_test.c") -o $widthC
if ($LASTEXITCODE -ne 0) { throw "clang compile (width_test.c) failed" }

& $compiler (Join-Path $root "tests\e2e\width_suite.aegis") --main WidthSuite::run --emit-obj $widthObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (width_suite.aegis) failed" }

& $compiler $widthObj $widthC --emit-exe $widthExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis link (width_suite) failed" }
$widthOut = & $widthExe
if ($LASTEXITCODE -ne 0) { throw "width_suite.exe failed with exit $LASTEXITCODE" }
if (($widthOut -join ",") -ne "width suite OK") {
    throw "width_suite.exe unexpected output: $widthOut"
}

# (b) negative: mixing widths without an explicit conversion must NOT compile
& $compiler (Join-Path $root "tests\e2e\widthbad.aegis") --emit-obj (Join-Path $tmp "widthbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "widthbad.aegis (i32 + i16) must NOT compile" }

# --- L6b bitwise operators: & | ^ ~ << >> with C/Rust precedence ---

# (a) positive: masks, shifts, not, compound assigns, width adoption
$bwExe = Join-Path $tmp "bitwise.exe"
Remove-Item $bwExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\bitwise_suite.aegis") --main Suite::run --emit-exe $bwExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (bitwise_suite.aegis) failed" }
$bwOut = & $bwExe
if ($LASTEXITCODE -ne 0) { throw "bitwise.exe failed with exit $LASTEXITCODE" }
if (($bwOut -join ",") -ne "bitwise suite OK") {
    throw "bitwise.exe unexpected output: $bwOut"
}

# (b) negative: a bitwise op on floats must NOT compile
& $compiler (Join-Path $root "tests\e2e\bitwise_bad.aegis") --emit-obj (Join-Path $tmp "bitwisebad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "bitwise_bad.aegis (f32 & f32) must NOT compile" }

# --- M5 stdlib net + http: loopback TCP and a minimal HTTP/1.1 exchange ---

$netFile = Join-Path $root "stdlib\net.aegis"
$httpFile = Join-Path $root "stdlib\http.aegis"
$encodingFile = Join-Path $root "stdlib\encoding.aegis"

# (a) both modules compile standalone
$netStdObj = Join-Path $tmp "net_std.o"
& $compiler $netFile --emit-obj $netStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\net.aegis) failed" }
$httpStdObj = Join-Path $tmp "http_std.o"
$strbufFile = Join-Path $root "stdlib\strbuf.aegis"
$pathFile = Join-Path $root "stdlib\path.aegis"
& $compiler $strbufFile $netFile $httpFile --emit-obj $httpStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\net.aegis + http.aegis) failed" }

# (b) end-to-end: bind an ephemeral port, connect through the listen backlog,
#     then serve one request and assert the wire response (200/404/400).
$httpExe = Join-Path $tmp "http_smoke.exe"
Remove-Item $httpExe -ErrorAction SilentlyContinue
& $compiler $strbufFile $netFile $httpFile (Join-Path $root "tests\e2e\http_smoke.aegis") --main Suite::run --emit-exe $httpExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (net + http + http_smoke) failed" }
$httpOut = & $httpExe
if ($LASTEXITCODE -ne 0) { throw "http_smoke.exe failed with exit $LASTEXITCODE" }
if (($httpOut -join ",") -ne "http smoke OK") {
    throw "http_smoke.exe unexpected output: $httpOut"
}

# (c) server suite: routing, keep-alive, static file, SSE (H-Kit gate)
$httpServerExe = Join-Path $tmp "http_server_suite.exe"
Remove-Item $httpServerExe -ErrorAction SilentlyContinue
& $compiler $strbufFile (Join-Path $root "stdlib\os.aegis") $netFile $httpFile (Join-Path $root "tests\e2e\http_server_suite.aegis") --main Suite::run --emit-exe $httpServerExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (net + http + http_server_suite) failed" }
$httpServerOut = & $httpServerExe
if ($LASTEXITCODE -ne 0) { throw "http_server_suite.exe failed with exit $LASTEXITCODE" }
if (($httpServerOut -join ",") -ne "http server suite OK") {
    throw "http_server_suite.exe unexpected output: $httpServerOut"
}

# (c) negative: a handler that is not fn(Request) -> Response must NOT compile
& $compiler $netFile $httpFile (Join-Path $root "tests\e2e\httpbad.aegis") --emit-obj (Join-Path $tmp "httpbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "httpbad.aegis (wrong handler type) must NOT compile" }

# --- Async I/O reactor smoke ---
$asyncIoExe = Join-Path $tmp "async_io.exe"
Remove-Item $asyncIoExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "stdlib\net.aegis") (Join-Path $root "tests\e2e\async_io_suite.aegis") --main Suite::run --emit-exe $asyncIoExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (async_io_suite) failed" }
$asyncIoOut = & $asyncIoExe
if ($LASTEXITCODE -ne 0) { throw "async_io.exe failed with exit $LASTEXITCODE" }
if (($asyncIoOut -join ",") -ne "async io OK") { throw "async_io.exe unexpected output: $asyncIoOut" }

# --- Channel suite ---
$channelExe = Join-Path $tmp "channel.exe"
Remove-Item $channelExe -ErrorAction SilentlyContinue
& $compiler $strbufFile (Join-Path $root "stdlib\channel.aegis") (Join-Path $root "stdlib\shared.aegis") (Join-Path $root "tests\e2e\channel_suite.aegis") --main Suite::run --emit-exe $channelExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (channel_suite) failed" }
$channelOut = & $channelExe
if ($LASTEXITCODE -ne 0) { throw "channel.exe failed with exit $LASTEXITCODE" }
if (($channelOut -join ",") -notmatch "channel OK") { throw "channel.exe unexpected output: $channelOut" }

# --- Shared suite ---
$sharedExe = Join-Path $tmp "shared.exe"
Remove-Item $sharedExe -ErrorAction SilentlyContinue
& $compiler $strbufFile (Join-Path $root "stdlib\channel.aegis") (Join-Path $root "stdlib\shared.aegis") (Join-Path $root "tests\e2e\shared_suite.aegis") --main Suite::run --emit-exe $sharedExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (shared_suite) failed" }
$sharedOut = & $sharedExe
if ($LASTEXITCODE -ne 0) { throw "shared.exe failed with exit $LASTEXITCODE" }
if (($sharedOut -join ",") -notmatch "shared OK") { throw "shared.exe unexpected output: $sharedOut" }

# --- W3.3: MT5 - plain mutable state rejected only in threaded builds ---
& $compiler (Join-Path $root "tests\e2e\threadbad.aegis") --emit-obj (Join-Path $tmp "threadbad_default.o") | Out-Null
if ($LASTEXITCODE -ne 0) { throw "threadbad.aegis must compile without --threads" }
& $compiler (Join-Path $root "tests\e2e\threadbad.aegis") --threads 2 --emit-obj (Join-Path $tmp "threadbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "threadbad.aegis (--threads 2) must NOT compile" }

# --- W3.3: threaded builds accept capturing the shared wrappers mutably ---
$threadokExe = Join-Path $tmp "threadok.exe"
Remove-Item $threadokExe -ErrorAction SilentlyContinue
& $compiler $strbufFile (Join-Path $root "stdlib\channel.aegis") (Join-Path $root "stdlib\shared.aegis") (Join-Path $root "tests\e2e\threadok.aegis") --threads 2 --main App::main --emit-exe $threadokExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --threads 2 --emit-exe (threadok.aegis) failed" }
$threadokOut = & $threadokExe
if ($LASTEXITCODE -ne 0) { throw "threadok.exe failed with exit $LASTEXITCODE" }
if (($threadokOut -join ",") -notmatch "threadok OK") { throw "threadok.exe unexpected output: $threadokOut" }

# --- W3.4: threaded stress (multi-producer lost-update detectors, bounded waits) ---
$stressExe = Join-Path $tmp "thread_stress.exe"
Remove-Item $stressExe -ErrorAction SilentlyContinue
& $compiler $strbufFile (Join-Path $root "stdlib\channel.aegis") (Join-Path $root "stdlib\shared.aegis") (Join-Path $root "tests\e2e\thread_stress.aegis") --main Suite::run --emit-exe $stressExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (thread_stress.aegis) failed" }
$stressOut = & $stressExe
if ($LASTEXITCODE -ne 0) { throw "thread_stress.exe failed with exit $LASTEXITCODE" }
if (($stressOut -join ",") -notmatch "thread stress OK") { throw "thread_stress.exe unexpected output: $stressOut" }

# --- W3.4: thread_spawn closure-lifetime stress (also in the leak gates) ---
$stExe = Join-Path $tmp "stress_thread.exe"
Remove-Item $stExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\stress_thread.aegis") --main App::main --emit-exe $stExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stress_thread.aegis) failed" }
$stOut = & $stExe
if ($LASTEXITCODE -ne 0) { throw "stress_thread.exe failed with exit $LASTEXITCODE" }
if (($stOut -join ",") -notmatch "stress ok") { throw "stress_thread.exe unexpected output: $stOut" }

# --- IPv6 suite ---
$ipv6Exe = Join-Path $tmp "ipv6.exe"
Remove-Item $ipv6Exe -ErrorAction SilentlyContinue
& $compiler $netFile (Join-Path $root "tests\e2e\ipv6_suite.aegis") --main Suite::run --emit-exe $ipv6Exe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (ipv6_suite) failed" }
$ipv6Out = & $ipv6Exe
if ($LASTEXITCODE -ne 0) { throw "ipv6.exe failed with exit $LASTEXITCODE" }
if (($ipv6Out -join ",") -notmatch "ipv6 OK") { throw "ipv6.exe unexpected output: $ipv6Out" }

# --- Pool suite ---
$poolExe = Join-Path $tmp "pool.exe"
Remove-Item $poolExe -ErrorAction SilentlyContinue
& $compiler $netFile (Join-Path $root "tests\e2e\pool_suite.aegis") --main Suite::run --emit-exe $poolExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (pool_suite) failed" }
$poolOut = & $poolExe
if ($LASTEXITCODE -ne 0) { throw "pool.exe failed with exit $LASTEXITCODE" }
if (($poolOut -join ",") -notmatch "pool OK") { throw "pool.exe unexpected output: $poolOut" }

# --- WebSocket client suite ---
$wsClientExe = Join-Path $tmp "ws_client.exe"
Remove-Item $wsClientExe -ErrorAction SilentlyContinue
& $compiler $strbufFile $netFile $encodingFile $httpFile (Join-Path $root "stdlib\ws.aegis") (Join-Path $root "tests\e2e\ws_client_suite.aegis") --main Suite::run --emit-exe $wsClientExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (ws_client_suite) failed" }
$wsClientOut = & $wsClientExe
if ($LASTEXITCODE -ne 0) { throw "ws_client.exe failed with exit $LASTEXITCODE" }
if (($wsClientOut -join ",") -notmatch "ws client OK") { throw "ws_client.exe unexpected output: $wsClientOut" }

# --- TLS (Phase F): ephemeral TLS listener, wrong-root rejection, verified GET ---
# Two processes: the server publishes its ephemeral port through a file, the
# client rejects an unrelated CA, then performs one verified HTTPS exchange.

$tlsDir = Join-Path $root "tests\e2e\tls"
$tlsServerExe = Join-Path $tmp "tls_server.exe"
$tlsClientExe = Join-Path $tmp "tls_client.exe"
$tlsScratch = Join-Path $tmp "tls_scratch"
Remove-Item $tlsServerExe, $tlsClientExe -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $tlsScratch -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $tlsScratch | Out-Null

& $compiler $strbufFile $netFile $httpFile (Join-Path $root "tests\e2e\tls_server.aegis") --main Suite::run --emit-exe $tlsServerExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (net + http + tls_server) failed" }
& $compiler $strbufFile $netFile $httpFile (Join-Path $root "tests\e2e\tls_client.aegis") --main Suite::run --emit-exe $tlsClientExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (net + http + tls_client) failed" }

$tlsPortFile = Join-Path $tlsScratch "port.txt"
$tlsOut = Join-Path $tlsScratch "server.out"
$tlsErr = Join-Path $tlsScratch "server.err"
$tlsServer = Start-Process -FilePath $tlsServerExe `
    -ArgumentList @($tlsPortFile, (Join-Path $tlsDir "localhost.pfx"), (Join-Path $tlsDir "localhost.pfx")) `
    -RedirectStandardOutput $tlsOut -RedirectStandardError $tlsErr -PassThru
$tlsDeadline = (Get-Date).AddSeconds(20)
while (-not (Test-Path $tlsPortFile) -and -not $tlsServer.HasExited -and (Get-Date) -lt $tlsDeadline) {
    Start-Sleep -Milliseconds 100
}
if (-not (Test-Path $tlsPortFile)) {
    if (-not $tlsServer.HasExited) { $tlsServer.Kill() }
    throw "tls_server.exe did not publish a port (see $tlsOut and $tlsErr)"
}

$tlsClientOut = & $tlsClientExe $tlsPortFile (Join-Path $tlsDir "localhost-ca.pem") (Join-Path $tlsDir "other-ca.pem")
$tlsClientCode = $LASTEXITCODE
if (-not $tlsServer.WaitForExit(20000)) {
    $tlsServer.Kill()
    throw "tls_server.exe did not exit after serving"
}
$tlsServer.WaitForExit()
$tlsServer.Refresh()
$tlsServerCode = $tlsServer.ExitCode
if ($null -eq $tlsServerCode) { $tlsServerCode = 0 }
if ($tlsClientCode -ne 0) { throw "tls_client.exe failed with exit $tlsClientCode : $tlsClientOut" }
if (($tlsClientOut -join ",") -ne "tls client OK") { throw "tls_client.exe unexpected output: $tlsClientOut" }
if ($tlsServerCode -ne 0) { throw "tls_server.exe failed with exit $tlsServerCode" }
$tlsServerOut = Get-Content $tlsOut -ErrorAction SilentlyContinue
if (($tlsServerOut -join ",") -ne "tls server OK") { throw "tls_server.exe unexpected output: $tlsServerOut" }


# --- L8 stdlib os: environment, filesystem, metadata, process execution ---

$osFile = Join-Path $root "stdlib\os.aegis"

# (a) the os module compiles standalone to an object file
$osStdObj = Join-Path $tmp "os_std.o"
& $compiler $osFile --emit-obj $osStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\os.aegis) failed" }

# (b) os + its self-test suite run green against a scratch directory
$osExe = Join-Path $tmp "os_suite.exe"
$osScratch = Join-Path $tmp "os_scratch"
Remove-Item $osExe -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $osScratch -ErrorAction SilentlyContinue
& $compiler $osFile (Join-Path $root "tests\e2e\os_suite.aegis") --main Suite::run --emit-exe $osExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (os + os_suite) failed" }
$osOut = & $osExe $osScratch
if ($LASTEXITCODE -ne 0) { throw "os_suite.exe failed with exit $LASTEXITCODE" }
if (($osOut -join ",") -ne "os suite OK") {
    throw "os_suite.exe unexpected output: $osOut"
}

# (c) negative: an Int path argument must NOT compile
& $compiler $osFile (Join-Path $root "tests\e2e\osbad.aegis") --emit-obj (Join-Path $tmp "osbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "osbad.aegis (mkdir arg type) must NOT compile" }

# (d) the shipped example runs green
$osDemoExe = Join-Path $tmp "os_demo.exe"
$osDemoScratch = Join-Path $tmp "os_demo_scratch"
Remove-Item $osDemoExe -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $osDemoScratch -ErrorAction SilentlyContinue
& $compiler $osFile (Join-Path $root "examples\os_demo.aegis") --main Demo::main --emit-exe $osDemoExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (examples\os_demo.aegis) failed" }
$osDemoOut = & $osDemoExe $osDemoScratch
if ($LASTEXITCODE -ne 0) { throw "os_demo.exe failed with exit $LASTEXITCODE" }
if (($osDemoOut -join ",") -notmatch "os demo ok") {
    throw "os_demo.exe unexpected output: $osDemoOut"
}

# --- L5a timers: scheduled events with 'after' keyword ---

$timerExe = Join-Path $tmp "timer.exe"
Remove-Item $timerExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\timer_suite.aegis") --main Timer::start --emit-exe $timerExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (timer_suite.aegis) failed" }
$timerOut = & $timerExe
if ($LASTEXITCODE -ne 0) { throw "timer.exe failed with exit $LASTEXITCODE" }
if (($timerOut -join ",") -notmatch "timer suite OK") {
    throw "timer.exe unexpected output: $timerOut"
}

# --- L5b actors: spawn, message events via send, on captures self ---

# (a) positive: independent actor instances
$actorExe = Join-Path $tmp "actor.exe"
Remove-Item $actorExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\actor_suite.aegis") --main Harness::run --emit-exe $actorExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (actor_suite.aegis) failed" }
$actorOut = & $actorExe
if ($LASTEXITCODE -ne 0) { throw "actor.exe failed with exit $LASTEXITCODE" }
if (($actorOut -join ",") -ne "spawned false,counter 0 + 1,counter 1 + 2,counter 10 + 3,actor suite OK") {
    throw "actor.exe unexpected output: $actorOut"
}

# (b) negative: emitting an actor message (must use send) must not compile
& $compiler (Join-Path $root "tests\e2e\bad_actor_message.aegis") --emit-obj (Join-Path $tmp "badactor.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "bad_actor_message.aegis (plain emit of actor message) must NOT compile" }

# --- L6a multi-line literals: newlines inside struct/list/map literals ---

$mlExe = Join-Path $tmp "multiline_lit.exe"
Remove-Item $mlExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\multiline_lit_suite.aegis") --main Suite::run --emit-exe $mlExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (multiline_lit_suite.aegis) failed" }
$mlOut = & $mlExe
if ($LASTEXITCODE -ne 0) { throw "multiline_lit.exe failed with exit $LASTEXITCODE" }
if (($mlOut -join ",") -ne "multi-line literals OK") {
    throw "multiline_lit.exe unexpected output: $mlOut"
}

# --- L6 format specifiers: {expr:spec} in interpolation + Float.format/Int.pad ---

# (a) positive: fixed-decimal, width/alignment, zero-pad, stdlib builtins
$fmtExe = Join-Path $tmp "fmt.exe"
Remove-Item $fmtExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\fmt_suite.aegis") --main Suite::run --emit-exe $fmtExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (fmt_suite.aegis) failed" }
$fmtOut = & $fmtExe
if ($LASTEXITCODE -ne 0) { throw "fmt.exe failed with exit $LASTEXITCODE" }
if (($fmtOut -join ",") -ne "format specifiers OK") {
    throw "fmt.exe unexpected output: $fmtOut"
}

# (b) negative: format spec type must match the value type
& $compiler (Join-Path $root "tests\e2e\fmtbad.aegis") --emit-obj (Join-Path $tmp "fmtbad.o") | Out-Null
if ($LASTEXITCODE -eq 0) { throw "fmtbad.aegis (format spec on Int) must NOT compile" }

# --- L6 power operator: ** desugars to .pow() ---

# Int ** needs the stdlib's impl Int pow, so mathstr.aegis is spliced first
$powerExe = Join-Path $tmp "power.exe"
Remove-Item $powerExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "stdlib\mathstr.aegis") (Join-Path $root "tests\e2e\power_suite.aegis") --main Suite::run --emit-exe $powerExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (power_suite.aegis) failed" }
$powerOut = & $powerExe
if ($LASTEXITCODE -ne 0) { throw "power.exe failed with exit $LASTEXITCODE" }
if (($powerOut -join ",") -ne "power operator OK") {
    throw "power.exe unexpected output: $powerOut"
}

# --- L6 main returning Result[Empty, E]: ok -> 0, err(n) -> n ---

# Default entry (fn main returning Result), spliced stdlib for String.to_int.
# argv[1] of 0 returns ok (exit 0); 42 returns err(42) (exit 42).
$mrExe = Join-Path $tmp "main_result.exe"
Remove-Item $mrExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "stdlib\mathstr.aegis") (Join-Path $root "tests\e2e\main_result_suite.aegis") --emit-exe $mrExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (main_result_suite.aegis) failed" }
$mrOk = & $mrExe "0"
if ($LASTEXITCODE -ne 0) { throw "main_result.exe ok path must exit 0, got $LASTEXITCODE" }
if (($mrOk -join ",") -ne "main result OK") {
    throw "main_result.exe ok path unexpected output: $mrOk"
}
& $mrExe "42" | Out-Null
if ($LASTEXITCODE -ne 42) { throw "main_result.exe err(42) must exit 42, got $LASTEXITCODE" }

# --- L8 map iteration: loop (k, v) in map ---

$plExe = Join-Path $tmp "pair_loop.exe"
Remove-Item $plExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\pair_loop_suite.aegis") --main Suite::run --emit-exe $plExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (pair_loop_suite.aegis) failed" }
$plOut = & $plExe
if ($LASTEXITCODE -ne 0) { throw "pair_loop.exe failed with exit $LASTEXITCODE" }
if (($plOut -join ",") -ne "pair loop OK") {
    throw "pair_loop.exe unexpected output: $plOut"
}

# --- L8 map/zip/enumerate pair iteration views ---

$ezExe = Join-Path $tmp "enumerate_zip.exe"
Remove-Item $ezExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\enumerate_zip_suite.aegis") --main Suite::run --emit-exe $ezExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (enumerate_zip_suite.aegis) failed" }
$ezOut = & $ezExe
if ($LASTEXITCODE -ne 0) { throw "enumerate_zip.exe failed with exit $LASTEXITCODE" }
if (($ezOut -join ",") -ne "enumerate/zip OK") {
    throw "enumerate_zip.exe unexpected output: $ezOut"
}

# --- L8 container-capturing closures ---

$capExe = Join-Path $tmp "capture.exe"
Remove-Item $capExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\capture_suite.aegis") --main Suite::run --emit-exe $capExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (capture_suite.aegis) failed" }
$capOut = & $capExe
if ($LASTEXITCODE -ne 0) { throw "capture.exe failed with exit $LASTEXITCODE" }
if (($capOut -join ",") -ne "capture closures OK") {
    throw "capture.exe unexpected output: $capOut"
}

# --- L8 nested closures ---

$ncExe = Join-Path $tmp "nested_closure.exe"
Remove-Item $ncExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\nested_closure_suite.aegis") --main Suite::run --emit-exe $ncExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (nested_closure_suite.aegis) failed" }
$ncOut = & $ncExe
if ($LASTEXITCODE -ne 0) { throw "nested_closure.exe failed with exit $LASTEXITCODE" }
if (($ncOut -join ",") -ne "nested closures OK") {
    throw "nested_closure.exe unexpected output: $ncOut"
}
$ncbadObj = Join-Path $tmp "nestedbad.o"
& $compiler (Join-Path $root "tests\e2e\nestedbad.aegis") --emit-obj $ncbadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "nestedbad.aegis (inner arg mismatch) must NOT compile" }

# --- L3 capture extras: builtins/externs called in closures + closure capture ---

$ceExe = Join-Path $tmp "closure_extra.exe"
Remove-Item $ceExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\closure_extra_suite.aegis") --main Suite::run --emit-exe $ceExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (closure_extra_suite.aegis) failed" }
$ceOut = & $ceExe
if ($LASTEXITCODE -ne 0) { throw "closure_extra.exe failed with exit $LASTEXITCODE" }
if (($ceOut -join ",") -ne "builtin 7,closure extra OK") {
    throw "closure_extra.exe unexpected output: $ceOut"
}

# --- L8 user iteration protocol: loop item in x with next() -> Option[T] ---

$iterExe = Join-Path $tmp "iterator.exe"
Remove-Item $iterExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\iterator_suite.aegis") --main Suite::run --emit-exe $iterExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (iterator_suite.aegis) failed" }
$iterOut = & $iterExe
if ($LASTEXITCODE -ne 0) { throw "iterator.exe failed with exit $LASTEXITCODE" }
if (($iterOut -join ",") -ne "iterator protocol OK") {
    throw "iterator.exe unexpected output: $iterOut"
}
$iterbadObj = Join-Path $tmp "iteratorbad.o"
& $compiler (Join-Path $root "tests\e2e\iteratorbad.aegis") --emit-obj $iterbadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "iteratorbad.aegis (no next()) must NOT compile" }

# --- L7 user sum types: enum construction + exhaustive match ---

$enumExe = Join-Path $tmp "enum.exe"
Remove-Item $enumExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\enum_suite.aegis") --main Suite::run --emit-exe $enumExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (enum_suite.aegis) failed" }
$enumOut = & $enumExe
if ($LASTEXITCODE -ne 0) { throw "enum.exe failed with exit $LASTEXITCODE" }
if (($enumOut -join ",") -ne "enum suite OK") {
    throw "enum.exe unexpected output: $enumOut"
}
$enumbadObj = Join-Path $tmp "enumbad.o"
& $compiler (Join-Path $root "tests\e2e\enumbad.aegis") --emit-obj $enumbadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "enumbad.aegis (non-exhaustive match) must NOT compile" }

# --- L7b stdlib: JSON parse/stringify over container-slot enum values (stdlib\json.aegis) ---

# (a) the JSON stdlib compiles standalone to an object file
$jsonStdlib = Join-Path $root "stdlib\json.aegis"
$jsonStdObj = Join-Path $tmp "json_std.o"
& $compiler $jsonStdlib --emit-obj $jsonStdObj | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj (stdlib\json.aegis) failed" }

# (b) stdlib + its self-test suite compile and run green
$jsonCombo = Join-Path $tmp "json_combined.aegis"
[System.IO.File]::WriteAllText($jsonCombo, ([System.IO.File]::ReadAllText($jsonStdlib) + "`n" + [System.IO.File]::ReadAllText((Join-Path $root "tests\e2e\json_suite.aegis"))), $noBom)
$jsonExe = Join-Path $tmp "json.exe"
Remove-Item $jsonExe -ErrorAction SilentlyContinue
& $compiler $jsonCombo --main Suite::run --emit-exe $jsonExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + json_suite) failed" }
$jsonOut = & $jsonExe
if ($LASTEXITCODE -ne 0) { throw "json.exe failed with exit $LASTEXITCODE" }
if (($jsonOut -join ",") -ne "json stdlib suite OK") {
    throw "json.exe unexpected output: $jsonOut"
}

# --- M7 format stdlib: CSV + fixed-width table (stdlib\csv.aegis, table.aegis) ---

$formatMods = @(
    @{ Name = "csv";   Stdlib = "stdlib\csv.aegis";   Suite = "tests\e2e\csv_suite.aegis" },
    @{ Name = "table"; Stdlib = "stdlib\table.aegis"; Suite = "tests\e2e\table_suite.aegis" }
)
foreach ($m in $formatMods) {
    # (a) the module compiles standalone to an object file
    $std = Join-Path $root $m.Stdlib
    & $compiler $std --emit-obj (Join-Path $tmp "$($m.Name)_std.o") | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "aegis --emit-obj ($($m.Stdlib)) failed" }

    # (b) module + its self-test suite compile and run green
    $combo = Join-Path $tmp "$($m.Name)_combined.aegis"
    [System.IO.File]::WriteAllText($combo, ([System.IO.File]::ReadAllText($std) + "`n" + [System.IO.File]::ReadAllText((Join-Path $root $m.Suite))), $noBom)
    $exe = Join-Path $tmp "$($m.Name).exe"
    Remove-Item $exe -ErrorAction SilentlyContinue
    & $compiler $combo --main Suite::run --emit-exe $exe | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stdlib + $($m.Name)_suite) failed" }
    $out = & $exe
    if ($LASTEXITCODE -ne 0) { throw "$($m.Name).exe failed with exit $LASTEXITCODE" }
    if (($out -join ",") -ne "$($m.Name) stdlib suite OK") {
        throw "$($m.Name).exe unexpected output: $out"
    }
}

# --- W5.4 data binding: JsonCodec + CsvCodec round-trips (stdlib\json + csv) ---

$bindExe = Join-Path $tmp "bind_suite.exe"
Remove-Item $bindExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "stdlib\json.aegis") (Join-Path $root "stdlib\csv.aegis") (Join-Path $root "tests\e2e\bind_suite.aegis") --main Suite::run --emit-exe $bindExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (bind_suite.aegis) failed" }
$bindOut = & $bindExe
if ($LASTEXITCODE -ne 0) { throw "bind_suite.exe failed with exit $LASTEXITCODE" }
if (($bindOut -join ",") -ne "bind suite OK") { throw "bind_suite.exe unexpected output: $bindOut" }

# --- I7 SQLite milestone: FFI + vendored amalgamation, single --emit-exe ---

$sqliteExe = Join-Path $tmp "sqlite.exe"
Remove-Item $sqliteExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\sqlite_suite.aegis") (Join-Path $root "tests\e2e\vendor\sqlite3\sqlite_local.c") --main Suite::run --emit-exe $sqliteExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (sqlite_suite.aegis + sqlite_local.c) failed" }
$sqliteOut = & $sqliteExe
if ($LASTEXITCODE -ne 0) { throw "sqlite.exe failed with exit $LASTEXITCODE" }
if (($sqliteOut -join ",") -ne "sqlite suite OK") {
    throw "sqlite.exe unexpected output: $sqliteOut"
}

# --- W5.1 SQLite driver over the db facade (stdlib\db\db.aegis + stdlib\db\sqlite.aegis) ---

$sqliteDriverExe = Join-Path $tmp "sqlite_driver.exe"
Remove-Item $sqliteDriverExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "stdlib\db\db.aegis") (Join-Path $root "stdlib\db\sqlite.aegis") (Join-Path $root "tests\e2e\sqlite_driver_suite.aegis") (Join-Path $root "tests\e2e\vendor\sqlite3\sqlite_local.c") --main Suite::run --emit-exe $sqliteDriverExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (sqlite_driver_suite.aegis) failed" }
$sqliteDriverOut = & $sqliteDriverExe
if ($LASTEXITCODE -ne 0) { throw "sqlite_driver.exe failed with exit $LASTEXITCODE" }
if (($sqliteDriverOut -join ",") -ne "sqlite driver suite OK") {
    throw "sqlite_driver.exe unexpected output: $sqliteDriverOut"
}

# --- W6.1 Process API: streaming child processes ---

$processSuite = Join-Path $root "tests\e2e\process_suite.aegis"
$processExe = Join-Path $tmp "process_suite.exe"
Remove-Item $processExe -ErrorAction SilentlyContinue
& $compiler $processSuite --main Suite::run --emit-exe $processExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (process_suite.aegis) failed" }
$processOut = & $processExe
if ($LASTEXITCODE -ne 0) { throw "process_suite.exe failed with exit $LASTEXITCODE" }
if (($processOut -join ",") -ne "process suite OK") {
    throw "process_suite.exe unexpected output: $processOut"
}

# --- L7 pattern depth: guards, range patterns, | alternatives with bindings ---

$pdExe = Join-Path $tmp "pattern_depth.exe"
Remove-Item $pdExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\pattern_depth_suite.aegis") --main Suite::run --emit-exe $pdExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (pattern_depth_suite.aegis) failed" }
$pdOut = & $pdExe
if ($LASTEXITCODE -ne 0) { throw "pattern_depth.exe failed with exit $LASTEXITCODE" }
if (($pdOut -join ",") -ne "pattern depth OK") {
    throw "pattern_depth.exe unexpected output: $pdOut"
}
$pdbadObj = Join-Path $tmp "pattern_depthbad.o"
& $compiler (Join-Path $root "tests\e2e\pattern_depthbad.aegis") --emit-obj $pdbadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "pattern_depthbad.aegis (range on non-Int) must NOT compile" }

# --- L7 nested enum patterns: Outer::A(Inner::B(x)) payload matching ---

$neExe = Join-Path $tmp "nested_enum.exe"
Remove-Item $neExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\nested_enum_suite.aegis") --main Suite::run --emit-exe $neExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (nested_enum_suite.aegis) failed" }
$neOut = & $neExe
if ($LASTEXITCODE -ne 0) { throw "nested_enum.exe failed with exit $LASTEXITCODE" }
if (($neOut -join ",") -ne "nested enum suite OK") {
    throw "nested_enum.exe unexpected output: $neOut"
}
$nebadObj = Join-Path $tmp "nested_enumbad.o"
& $compiler (Join-Path $root "tests\e2e\nested_enumbad.aegis") --emit-obj $nebadObj | Out-Null
if ($LASTEXITCODE -eq 0) { throw "nested_enumbad.aegis (non-exhaustive nested match) must NOT compile" }

# --- L5 regression: state machine with gated + ungated impls on one struct ---

$sgExe = Join-Path $tmp "stategate.exe"
Remove-Item $sgExe -ErrorAction SilentlyContinue
& $compiler (Join-Path $root "tests\e2e\stategate_suite.aegis") --main DoorKeeper::run --emit-exe $sgExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (stategate_suite.aegis) failed" }
$sgOut = & $sgExe
if ($LASTEXITCODE -ne 0) { throw "stategate.exe failed with exit $LASTEXITCODE" }
if (($sgOut -join ",") -ne "door opened after 1 clicks") {
    throw "stategate.exe unexpected output: $sgOut"
}

# --- L-app: wordfreq CLI, two modules, real argv + Map/String code ---

$wfLib = Join-Path $root "examples\apps\wordfreq\lib.aegis"
$wfMain = Join-Path $root "examples\apps\wordfreq\main.aegis"
$wfExe = Join-Path $tmp "wordfreq.exe"
Remove-Item $wfExe -ErrorAction SilentlyContinue
& $compiler $wfLib $wfMain --emit-exe $wfExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (wordfreq app) failed" }
$wfArgs = @("the","quick","brown","fox","the","lazy","dog","the")
$wfOut = & $wfExe $wfArgs
if ($LASTEXITCODE -ne 0) { throw "wordfreq.exe failed with exit $LASTEXITCODE" }
$wf = ($wfOut -join ",")
if ($wf -ne "the: 3,brown: 1,dog: 1,fox: 1,lazy: 1,quick: 1,----,tokens=8 unique=6") {
    throw "wordfreq.exe unexpected output: $wf"
}
$wfUsage = & $wfExe
if (($wfUsage -join "") -ne "usage: wordfreq <word> [word ...]") {
    throw "wordfreq.exe usage output unexpected: $wfUsage"
}

# --- StrBuf stdlib suite ---
$stdlibFile = Join-Path $root "stdlib\strbuf.aegis"
$suiteFile = Join-Path $root "tests\e2e\strbuf_suite.aegis"
$combo = Join-Path $tmp "strbuf_combined.aegis"
$noBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($combo, ([System.IO.File]::ReadAllText($stdlibFile) + "`n" + [System.IO.File]::ReadAllText($suiteFile)), $noBom)
$strbufExe = Join-Path $tmp "strbuf.exe"
Remove-Item $strbufExe -ErrorAction SilentlyContinue
& $compiler $combo --main Suite::run --emit-exe $strbufExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (strbuf suite) failed" }
$strbufOut = & $strbufExe
if ($LASTEXITCODE -ne 0) { throw "strbuf.exe failed with exit $LASTEXITCODE" }
if (($strbufOut -join ",") -ne "strbuf suite OK") {
    throw "strbuf.exe unexpected output: $strbufOut"
}
Remove-Item (Join-Path (Get-Location) "strbuf_tmp.txt") -ErrorAction SilentlyContinue

# --- Path stdlib suite ---
$strbufFile = Join-Path $root "stdlib\strbuf.aegis"
$osFile = Join-Path $root "stdlib\os.aegis"
$pathFile = Join-Path $root "stdlib\path.aegis"
$pathSuite = Join-Path $root "tests\e2e\path_suite.aegis"
$pathCombo = Join-Path $tmp "path_combined.aegis"
$noBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($pathCombo, ([System.IO.File]::ReadAllText($strbufFile) + "`n" + [System.IO.File]::ReadAllText($osFile) + "`n" + [System.IO.File]::ReadAllText($pathFile) + "`n" + [System.IO.File]::ReadAllText($pathSuite)), $noBom)
$pathExe = Join-Path $tmp "path.exe"
Remove-Item $pathExe -ErrorAction SilentlyContinue
& $compiler $pathCombo --main Suite::run --emit-exe $pathExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (path suite) failed" }
$pathOut = & $pathExe
if ($LASTEXITCODE -ne 0) { throw "path.exe failed with exit $LASTEXITCODE" }
if (($pathOut -join ",") -ne "path suite OK") {
    throw "path.exe unexpected output: $pathOut"
}

# --- CLI stdlib suite ---
$strbufFile = Join-Path $root "stdlib\strbuf.aegis"
$cliFile = Join-Path $root "stdlib\cli.aegis"
$cliSuite = Join-Path $root "tests\e2e\cli_suite.aegis"
$cliCombo = Join-Path $tmp "cli_combined.aegis"
$noBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($cliCombo, ([System.IO.File]::ReadAllText($strbufFile) + "`n" + [System.IO.File]::ReadAllText($cliFile) + "`n" + [System.IO.File]::ReadAllText($cliSuite)), $noBom)
$cliExe = Join-Path $tmp "cli.exe"
Remove-Item $cliExe -ErrorAction SilentlyContinue
& $compiler $cliCombo --main Suite::run --emit-exe $cliExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (cli suite) failed" }
$cliOut = & $cliExe --verbose --name foo bar baz
if ($LASTEXITCODE -ne 0) { throw "cli.exe failed with exit $LASTEXITCODE" }
$cliText = ($cliOut -join ",")
if ($cliText -notmatch "verbose=True" -or $cliText -notmatch "name=foo") {
    throw "cli.exe unexpected output: $cliText"
}
echo "ok: cli suite"

# --- Platform stdlib suite ---
$strbufFile = Join-Path $root "stdlib\strbuf.aegis"
$osFile = Join-Path $root "stdlib\os.aegis"
$pathFile = Join-Path $root "stdlib\path.aegis"
$platFile = Join-Path $root "stdlib\platform.aegis"
$platSuite = Join-Path $root "tests\e2e\platform_suite.aegis"
$platCombo = Join-Path $tmp "platform_combined.aegis"
$noBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($platCombo, ([System.IO.File]::ReadAllText($strbufFile) + "`n" + [System.IO.File]::ReadAllText($osFile) + "`n" + [System.IO.File]::ReadAllText($pathFile) + "`n" + [System.IO.File]::ReadAllText($platFile) + "`n" + [System.IO.File]::ReadAllText($platSuite)), $noBom)
$platExe = Join-Path $tmp "platform.exe"
Remove-Item $platExe -ErrorAction SilentlyContinue
& $compiler $platCombo --main Suite::run --emit-exe $platExe | Out-Null
if ($LASTEXITCODE -ne 0) { throw "aegis --emit-exe (platform suite) failed" }
$platOut = & $platExe
if ($LASTEXITCODE -ne 0) { throw "platform.exe failed with exit $LASTEXITCODE" }
echo "ok: platform suite"

Write-Output "E2E PASSED (positive, requires-abort, features, event-loop ok+abort, L1 hello+fizzbuzz, L2 wordcount+graph+sumtypes, L3 closures+hof ok+bad, L3 stdlib math+string ok+bad, L3c split/join/trim+stack+interp ok+bad, L3d set+queue+deque ok+bad, L3e traits ok+bad, L3 gate pipeline, L3f builtins ok+bad, L4 generics+impls ok+bad, L4a generic methods+traits+bounds ok+bad, L4b modules+visibility ok+bad, L4 archive ok, L4c FFI, I1 widths ok+bad (sized ints + uint32_t FFI), I2 handles ok+bad (opaque Handle[Tag] + null), I3 out-params ok+bad (out name: T slots + fresh bindings), I4 C-string marshaling ok (-> Str snapshots, NULL -> "", out-Str readback, aegis_str_cstr), I5 C callbacks ok+bad (closures -> C-ABI thunks, captures outlive the C call), I6 extern structs ok+bad (C-layout structs by-value/out params), I9 C-struct returns by value ok+bad (register + hidden sret pointer), I7 SQLite milestone ok, W5.1 SQLite driver ok, W6.1 Process API ok, I8 export fn ok+bad (--emit-lib, --emit-dylib + import lib), L5a timers, L5b actors, L3 trait objects ok, L3 contract subsumption ok, L5 verify ok, L5 stategate (gated+ungated impls), L6a multi-line literals, L6 format specifiers, L6 power operator, L6 main-result exit codes, L8 map pair iteration, L8b enumerate/zip pair views, L8c container-capturing closures, L8d nested closures, L8e user iterator protocol, L7 user sum types (enums), L7b JSON stdlib ok+bad, L7 pattern depth (guards/ranges/alternatives), L7 nested enum patterns, L7 or-alternatives survive bitwise-|, L6b bitwise ok+bad (& | ^ ~ << >> + compound assigns), L-app wordfreq ok, M7 dir listing ok, M7 format stdlib ok (csv+table), block scoping ok+bad, ARC leak suite ok, M1 match expressions ok+bad, block expressions ok+bad, regex suite ok, file io suite ok, watch suite ok, cli framework ok, pbt suite ok, log suite ok, derive suite ok, unix socket suite ok, crypto suite ok)"






