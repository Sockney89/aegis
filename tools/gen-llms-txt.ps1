# Generates the AI-readable corpus at the repo root from the PUBLIC documentation
# under public-docs/src/ (the only docs that ship publicly):
#   llms.txt       - the linked index (llmstxt.org convention)
#   llms-full.txt  - the same pages concatenated into one file
#
# Internal pages under docs/ are never included. Run from anywhere:
#   powershell -File tools/gen-llms-txt.ps1
# The outputs must be regenerated whenever public-docs/src/ or stdlib/ changes.

param([switch]$Check)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$src  = Join-Path $root "public-docs\src"
$utf8 = [Text.UTF8Encoding]::new($false)

# Ordered pages: Section groups the index; Path is relative to public-docs/src.
$pages = @(
    [pscustomobject]@{ Section = "Overview"; Path = "introduction.md"; Summary = "What Aegis is, its design principles, and current status" }

    [pscustomobject]@{ Section = "Language"; Path = "language/grammar.md"; Summary = "Keyword set, top-level items, generics, receivers, diagnostics" }
    [pscustomobject]@{ Section = "Language"; Path = "language/types.md"; Summary = "Value types, the container ABI, memory and aliasing rules" }
    [pscustomobject]@{ Section = "Language"; Path = "language/control-flow.md"; Summary = "if/else if, the single loop, match, errors-as-values" }
    [pscustomobject]@{ Section = "Language"; Path = "language/contracts.md"; Summary = "requires/ensures/old and runtime contract checking" }
    [pscustomobject]@{ Section = "Language"; Path = "language/events.md"; Summary = "Actor-model emit/on and native state machines" }
    [pscustomobject]@{ Section = "Language"; Path = "language/closures.md"; Summary = "Lambda syntax, capture rules, higher-order list methods" }

    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/math.md"; Summary="Int/Float math builtins and the mathstr.aegis seed" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/string.md"; Summary="String builtins: length, trim, split, join, case/repeat, interpolation" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/list.md"; Summary="List operations: append/pop/contains/index_of/reverse/dedupe/slice/map/filter/fold/sort/join" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/collections.md"; Summary="In-Aegis collections (Stack, Set, Queue, Deque) and Map enumeration" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/json.md"; Summary="JSON (RFC 8259): typed parse + serialize over the Json enum stdlib" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/csv-table.md"; Summary="CSV encode/decode (RFC 4180 subset) and fixed-width table rendering" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/io.md"; Summary="File IO & stdin builtins: read_file/write_file/file_exists/read_line/list_dir" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/os.md"; Summary="OS seed module: env/cwd, filesystem (mkdir/rmdir/remove/rename/copy/stat), pid/time, exec & shell" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/time-rand.md"; Summary="Time & randomness builtins: now_ms and a seeded PRNG" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/hashing.md"; Summary="Hashing builtin: hash(x) FNV-1a over Int/Bool/String" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/encoding.md"; Summary="Base64, hex, and URL percent-encoding helpers" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/db.md"; Summary="Database interface: driver-injected DbDriver trait + Db/Stmt/Rows facade" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/sqlite.md"; Summary="SQLite driver implementing DbDriver (opt-in, links SQLite)" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/regex.md"; Summary="Minimal recursive regex matcher" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/log.md"; Summary="Structured logger with levels and timestamps" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/auth.md"; Summary="Basic auth and cookie helpers" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/oauth.md"; Summary="OAuth2 / OIDC helpers: PKCE, authorization URLs, token requests, ID-token validation" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/gui.md"; Summary="Headless-first immediate-mode GUI: canvas, bitmap font, PNG/BMP encoders, ASCII preview" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/net.md"; Summary="Blocking TCP: init/listen/accept/connect/recv/send, hostname DNS resolution" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/http.md"; Summary="Minimal HTTP/1.1 server: Request/Response, serve_on + serve accept loop, plain-code routing" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/ws.md"; Summary="WebSocket client + framing helpers, SSE helpers" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/strbuf.md"; Summary="StrBuf string builder" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/path.md"; Summary="Path & filesystem helpers" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/cli.md"; Summary="CLI argument parsing" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/platform.md"; Summary="Platform detection & well-known dirs" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/tracing.md"; Summary="Tracing spans" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/dotenv.md"; Summary="Dotenv loader" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/sandbox.md"; Summary="Sandbox / safe subprocess" }
    [pscustomobject]@{ Section = "Standard library"; Path = "stdlib/metrics.md"; Summary="Metrics registry" }
    [pscustomobject]@{ Section = "Using Aegis"; Path = "quickstart.md"; Summary="Install Aegis (Windows or Linux), hello world, building executables" }
    [pscustomobject]@{ Section = "Using Aegis"; Path = "tooling.md"; Summary="The aegis CLI: aegis init registers the MCP server with opencode/Claude/Cursor/VS Code/Windsurf/Codex" }
    [pscustomobject]@{ Section = "Using Aegis"; Path = "examples.md"; Summary="Real projects: the wordfreq CLI and the dungeon-adventure flagship" }
    [pscustomobject]@{ Section = "Plan"; Path = "roadmap.md"; Summary="Language feature plan and status" }
)

foreach ($page in $pages) {
    if (-not (Test-Path -LiteralPath (Join-Path $src ($page.Path -replace '/', '\')))) {
        throw "corpus page missing from public-docs/src: $($page.Path)"
    }
}

$index = New-Object System.Text.StringBuilder
[void]$index.AppendLine("# Aegis")
[void]$index.AppendLine("")
[void]$index.AppendLine("> Aegis is a contract-aware, event-driven systems language: stack-by-default")
[void]$index.AppendLine("> memory with implicit ARC escape, errors as values, first-class design-by-")
[void]$index.AppendLine("> contract and state machines, actor-model events, and a deliberately tiny")
[void]$index.AppendLine("> grammar that fits comfortably in an LLM context window.")
[void]$index.AppendLine("")
[void]$index.AppendLine("The Markdown below is the public reference. It renders as the human-readable")
[void]$index.AppendLine("book and as the AI corpus you are reading.")
[void]$index.AppendLine("")
[void]$index.AppendLine("Served over MCP, each page is also a resource: aegis://docs/<path>, where <path>")
[void]$index.AppendLine("is the link target below (for example aegis://docs/language/types.md). Seed")
[void]$index.AppendLine("sources are aegis://stdlib/<path>. Also available: aegis://llms.txt and")
[void]$index.AppendLine("aegis://llms-full.txt.")
$current = ""
foreach ($page in $pages) {
    if ($page.Section -ne $current) {
        $current = $page.Section
        [void]$index.AppendLine("")
        [void]$index.AppendLine("## $current")
    }
    [void]$index.AppendLine("- [$($page.Path)]($($page.Path)): $($page.Summary)")
}
$llmsTxtContent = $index.ToString().Replace("`r`n", "`n")

$full = New-Object System.Text.StringBuilder
foreach ($page in $pages) {
    $path  = Join-Path $src ($page.Path -replace '/', '\')
    $label = $page.Path -replace '\.md$', ''
    [void]$full.AppendLine("")
    [void]$full.AppendLine("# " + $label)
    [void]$full.AppendLine("")
    [void]$full.AppendLine([IO.File]::ReadAllText($path))
}
$llmsFullContent = $full.ToString().Replace("`r`n", "`n")

if ($Check) {
    $problems = @()
    foreach ($pair in @(@{ Name = "llms.txt"; Content = $llmsTxtContent }, @{ Name = "llms-full.txt"; Content = $llmsFullContent })) {
        $p = Join-Path $root $pair.Name
        if (-not (Test-Path -LiteralPath $p)) { $problems += "$($pair.Name) missing"; continue }
        $existing = [IO.File]::ReadAllText($p)
        if ($existing -ne $pair.Content) { $problems += "$($pair.Name) is stale (regenerate with tools/gen-llms-txt.ps1)" }
    }
    if ($problems.Count -gt 0) {
        Write-Output "LLMS CORPUS FAILED ($($problems.Count) problem(s))"
        $problems | ForEach-Object { Write-Output "  FAIL $_" }
        exit 1
    }
    Write-Output "LLMS CORPUS OK ($($pages.Count) pages)"
    exit 0
} else {
    [IO.File]::WriteAllText((Join-Path $root "llms.txt"), $llmsTxtContent, $utf8)
    [IO.File]::WriteAllText((Join-Path $root "llms-full.txt"), $llmsFullContent, $utf8)
    Write-Output "wrote llms.txt + llms-full.txt ($($pages.Count) pages)"
}
