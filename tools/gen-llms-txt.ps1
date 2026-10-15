# Generates the AI-readable corpus at the repo root from the single source of
# truth under docs/src/:
#   llms.txt        - the linked index (llmstxt.org convention)
#   llms-full.txt   - the same corpus concatenated into one file
#
# Run from the repo root:  powershell -File tools/gen-llms-txt.ps1
# The output files must be committed whenever docs/src/ or the stdlib changes.

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$src = Join-Path $root "docs\src"
$utf8 = [Text.UTF8Encoding]::new($false)

# (relative path -> one-line description) for the llms.txt index.
$entries = [ordered]@{
    "docs/src/introduction.md"   = "What Aegis is, its design principles, and current status"
    "docs/src/quickstart.md"     = "Prerequisites, building the compiler, hello world, tests"
    "docs/src/examples.md"       = "Real projects: the two-module wordfreq CLI and the dungeon-adventure flagship, with measured sizes"
    "docs/src/language/grammar.md" = "Keyword set, top-level items, generics, receivers, diagnostics"
    "docs/src/language/types.md" = "Value types, the container ABI, memory and aliasing rules"
    "docs/src/language/control-flow.md" = "if/else if, the single loop, match, errors-as-values"
    "docs/src/language/contracts.md" = "requires/ensures/old and runtime contract checking"
    "docs/src/language/events.md" = "Actor-model emit/on and native state machines"
    "docs/src/language/closures.md" = "Lambda syntax, capture rules, higher-order list methods"
    "docs/src/stdlib/math.md"    = "Int/Float math builtins and the mathstr.aegis seed"
    "docs/src/stdlib/string.md"  = "String builtins: length, trim, split, join, case/repeat, interpolation"
    "docs/src/stdlib/list.md"    = "List operations: append/pop/contains/index_of/reverse/dedupe/slice/map/filter/fold/sort/join"
    "docs/src/stdlib/collections.md" = "In-Aegis collections (Stack, Set, Queue, Deque) and Map enumeration"
    "docs/src/stdlib/json.md" = "JSON (RFC 8259): typed parse + serialize over the Json enum stdlib"
    "docs/src/stdlib/csv-table.md" = "CSV encode/decode (RFC 4180 subset) and fixed-width table rendering"
    "docs/src/stdlib/io.md"      = "File IO & stdin builtins: read_file/write_file/file_exists/read_line/list_dir"
    "docs/src/stdlib/time-rand.md" = "Time & randomness builtins: now_ms and a seeded PRNG"
    "docs/src/stdlib/hashing.md" = "Hashing builtin: hash(x) FNV-1a over Int/Bool/String"
    "docs/src/stdlib/net.md"    = "Blocking TCP over the runtime socket helpers: init/listen/accept/connect/recv/send, hostname DNS resolution"
    "docs/src/stdlib/http.md"   = "Minimal HTTP/1.1 server: Request/Response, serve_on + serve accept loop, plain-code routing"
    "docs/src/internals/pipeline.md" = "Compiler pipeline, CLI flags, how the docs are produced"
    "docs/src/internals/streaming.md" = "Streaming & the daemon: wire chunks, aegis-daemon WS protocol, aegis-ws client, live repair loop"
    "docs/src/internals/mcp.md" = "aegis-mcp: the compiler exposed as MCP tools & resources, opencode registration"
    "docs/src/internals/targets.md" = "Compilation targets & cross compilation: target resolution, prebuilt runtime objects, host linker selection"
    "docs/src/internals/abi.md"  = "Runtime C ABI: containers, strings, closures"
    "docs/src/roadmap.md"        = "L1-L5 feature plan and status"
}

$linkLines = foreach ($rel in $entries.Keys) {
    "- [$rel]($rel): $($entries[$rel])"
}

$index = @"
# Aegis

> Aegis is a contract-aware, event-driven systems language: stack-by-default
> memory with implicit ARC escape, errors as values, first-class design-by-
> contract and state machines, actor-model events, and a deliberately tiny
> grammar that fits comfortably in an LLM context window.

The authoritative Markdown below is the single source of truth. It renders as
a human-readable book and as the AI corpus you are reading. Companion
planning docs: LANG_ROADMAP.md (language surface) and ROADMAP.md (toolchain).

Served over MCP, each page above is also a resource: drop the leading
docs/src/ from the link and prefix aegis://docs/, so
docs/src/language/types.md is aegis://docs/language/types.md (not
aegis://docs/src/language/types.md). Seed sources under stdlib/ are
aegis://stdlib/<path>. Also available: aegis://llms.txt and
aegis://llms-full.txt. List resources to see the exact URIs.

## Language
- [docs/src/introduction.md](docs/src/introduction.md): What Aegis is, its design principles, and current status
- [docs/src/language/grammar.md](docs/src/language/grammar.md): Keyword set, top-level items, generics, receivers, diagnostics
- [docs/src/language/types.md](docs/src/language/types.md): Value types, the container ABI, memory and aliasing rules
- [docs/src/language/control-flow.md](docs/src/language/control-flow.md): if/else if, the single loop, match, errors-as-values
- [docs/src/language/contracts.md](docs/src/language/contracts.md): requires/ensures/old and runtime contract checking
- [docs/src/language/events.md](docs/src/language/events.md): Actor-model emit/on and native state machines
- [docs/src/language/closures.md](docs/src/language/closures.md): Lambda syntax, capture rules, higher-order list methods

## Standard library
- [docs/src/stdlib/math.md](docs/src/stdlib/math.md): Int/Float math builtins and the mathstr.aegis seed
- [docs/src/stdlib/string.md](docs/src/stdlib/string.md): String builtins: length, trim, split, join, case/repeat, interpolation
- [docs/src/stdlib/list.md](docs/src/stdlib/list.md): List operations: append/pop/contains/index_of/reverse/dedupe/slice/map/filter/fold/sort/join
- [docs/src/stdlib/collections.md](docs/src/stdlib/collections.md): In-Aegis collections (Stack, Set, Queue, Deque) and Map enumeration
- [docs/src/stdlib/json.md](docs/src/stdlib/json.md): JSON (RFC 8259): typed parse + serialize over the Json enum stdlib
- [docs/src/stdlib/csv-table.md](docs/src/stdlib/csv-table.md): CSV encode/decode (RFC 4180 subset) and fixed-width table rendering
- [docs/src/stdlib/io.md](docs/src/stdlib/io.md): File IO & stdin builtins: read_file/write_file/file_exists/read_line/list_dir
- [docs/src/stdlib/time-rand.md](docs/src/stdlib/time-rand.md): Time & randomness builtins: now_ms and a seeded PRNG
- [docs/src/stdlib/hashing.md](docs/src/stdlib/hashing.md): Hashing builtin: hash(x) FNV-1a over Int/Bool/String
- [docs/src/stdlib/net.md](docs/src/stdlib/net.md): Blocking TCP over the runtime socket helpers: init/listen/accept/connect/recv/send, hostname DNS resolution
- [docs/src/stdlib/http.md](docs/src/stdlib/http.md): Minimal HTTP/1.1 server: custom response headers + JSON content-type, serve_on + serve accept loop, plain-code routing

## Using Aegis
- [docs/src/quickstart.md](docs/src/quickstart.md): Prerequisites, building the compiler, hello world, tests
- [docs/src/examples.md](docs/src/examples.md): Real projects: the wordfreq CLI and the dungeon-adventure flagship, with measured sizes

## Compiler internals
- [docs/src/internals/pipeline.md](docs/src/internals/pipeline.md): Compiler pipeline, CLI flags, how the docs are produced
- [docs/src/internals/streaming.md](docs/src/internals/streaming.md): Streaming & the daemon: wire chunks, aegis-daemon WS protocol, aegis-ws client, live repair loop
- [docs/src/internals/mcp.md](docs/src/internals/mcp.md): aegis-mcp: the compiler exposed as MCP tools & resources, opencode registration
- [docs/src/internals/targets.md](docs/src/internals/targets.md): Compilation targets & cross compilation: target resolution, prebuilt runtime objects, host linker selection
- [docs/src/internals/abi.md](docs/src/internals/abi.md): Runtime C ABI: containers, strings, closures

## Plan
- [docs/src/roadmap.md](docs/src/roadmap.md): L1-L5 feature plan and status
"@

[IO.File]::WriteAllText((Join-Path $root "llms.txt"), $index, $utf8)

# llms-full.txt: the concatenated corpus. Keep stable ordering, one file per
# section, with the same relative path as a heading so a model can map a chunk
# back to its source.
$full = New-Object System.Text.StringBuilder

foreach ($rel in $entries.Keys) {
    $path = Join-Path $root ($rel -replace '/', '\')
    $label = $rel -replace 'docs/src/', '' -replace '\.md$', ''
    $null = $full.AppendLine("")
    $null = $full.AppendLine("# " + $label)
    $null = $full.AppendLine("")
    $null = $full.AppendLine([IO.File]::ReadAllText($path))
}

[IO.File]::WriteAllText((Join-Path $root "llms-full.txt"), $full.ToString(), $utf8)

Write-Output "wrote llms.txt + llms-full.txt ($($entries.Count) files)"