# Agent Feedback Assessment â€” v0.1.1 (aegis_3 sandbox)

Source: `d:\dev\opencode\aegis-sandbox\aegis_3` (production-like todo app + benchmarks + stresser), feedback in `FEEDBACK.md`.

## Executive summary

A real, non-trivial app (HTTP todo server with JSON persistence, HTML UI, CRUD, stress tester, CSV/OS/net benchmarks vs Rust and Python) was built on v0.1.1. The language and tooling held up end-to-end, and Aegis beats Python on CPU-bound HTTP (~4x) and ships ~63-92 KB binaries. The pain points are concentrated in **five language-level restrictions** that force unidiomatic O(n) rebuilds and push domain modeling toward `Json` maps, plus **module/stdlib visibility** and a few DX papercuts. None is a correctness bug; all are addressable, and three of them (index assignment, string builder, sealed `to_int`) are small-to-medium and high-value.

## Language limitations (feedback #1-12)

| # | Issue | Severity | Effort | Recommendation |
|---|-------|----------|--------|----------------|
| 1 | No shared mutable state in closures (Named structs not capturable) | High | High | Add module-level `mut` globals (cheap) + later ARC'd captured structs. Document actor/state-machine pattern as the intended state model. |
| 2 | No index assignment `arr[i] = x` | High | Medium | Implement lvalue index store in codegen (GEP + store). Highest single DX win. |
| 3 | Structs not storable in containers (`List[Todo]` rejected) | High | High | Allow structs as container element types via heap/ARC boxing. Unlocks typed domain models. |
| 4 | O(n^2) string concat in loops | High | Medium | Add a `StringBuilder`/`StrBuf` builtin or amortized `+=` on `String`. Teach `List[Str].join` as the idiom. |
| 5 | `old` reserved keyword | Low | Small | Make `old` contextual inside `ensures` only. |
| 6 | `to_int`/`to_float` sealed in `mathstr.aegis`, not builtins | Medium | Small-Med | Promote to sealed builtins so no input file is required. |
| 7 | Stdlib structs private to root module | High | Medium | Export stdlib types (`pub struct Http/Request/JsonParser`) or allow `import @stdlib`. |
| 8 | No `;` statement separator | Low | Small | Accept `;` in the parser as an optional statement terminator. |
| 9 | Fragile capture analysis for large closures | Medium | Medium | Improve captured-variable analysis; better diagnostic naming the offending local. |
| 10 | Single-threaded HTTP server | Medium | High | Add a threading primitive or thread-per-connection helper in `stdlib/net`. |
| 11 | Interpolation braces must be escaped even in JSON literals | Low | Low-Med | Add raw string literals (`r"..."`) or document. |
| 12 | No async/concurrency for user code | Low | High | Defer; actors/events cover the common case. |

## Tooling rough edges

- `stream_source` accepts exactly one top-level item; multi-file projects are easier via the CLI. Add a `stream_file` tool or allow multiple items per call. (Small)
- Trailing content after the final `}` gives poor-locality parse errors. Improve error span reporting. (Small)

## Performance (from feedback benchmarks)

- Prime counting: Aegis ~4166 req/s vs Rust ~7142 (single-threaded) -> ~60% of Rust, ~4x Python. Good.
- Sort throughput: ~10x slower than Rust, driven by closure calls + JSON float formatting. Optimize sort comparator calls and float formatting.
- CSV: naive O(n^2) concat = 9.3s for 10k rows; optimized `List.join` = 23ms (competitive with Python 27ms, ~3x Rust 8ms). Confirms #4 is the real lever.
- Network stats parsing: ~3-15x slower than Rust/Python. Optimize `String.split`/`to_int` per field.
- OS ops: 193ms vs Rust 154ms vs Python 219ms. Competitive; keep as-is.
- Binary size: 63-92 KB vs Rust 4.5 MB. Strong selling point; preserve.

## Recommended roadmap (ordered)

Phase 1 â€” quick, high-impact (1-2 weeks):
1. Index assignment (#2).
2. Promote `to_int`/`to_float` to builtins (#6).
3. `StringBuilder`/amortized string `+=` + docs idiom (#4).
4. `;` separator (#8) and contextual `old` (#5).
5. `stream_file` MCP tool + better trailing-content diagnostics.

Phase 2 â€” unlocks real apps (2-4 weeks):
6. Structs in containers (#3) via heap/ARC boxing.
7. Shared mutable state: module-level `mut` globals (#1, partial) + ARC captured structs.
8. Stdlib type visibility across modules (#7).
9. Better closure capture diagnostics (#9).

Phase 3 â€” throughput/polish:
10. Threading primitive in `stdlib/net` (#10).
11. Sort/float/string perf (#sort, #net parsing).
12. Raw strings (#11), async deferred.

## What not to do

- Do not expose raw pointers/unsafe; keep the safe-by-default contract.
- Seed modules are auto-loaded by the compiler prelude; --no-prelude disables this for reproducibility.
- Do not make the HTTP server async-by-default; single-threaded correctness first.

## Progress

- **Phase 1 (shipped):** index assignment (`xs[i] = v` for List/Map, with ARC release of overwritten containers); contextual `old` keyword (usable as an identifier); `;` statement separator; `Str.to_int` builtin (new `aegis_str_to_int` runtime helper); `StrBuf` seed module; `stream_file` MCP tool.
- **Phase 2 (partial):** improved closure capture analysis to bind match-bound variables (fixes false "unknown captured variable" on large handlers).
- **Phase 2/3 (deferred):** structs in containers, module-level mutable globals, stdlib type visibility across modules, threading in stdlib/net, sort/float/string perf, raw strings. These need design work and risk regressions; deferred.

## Deliverables to add

- Add e2e fixtures for index assignment, structs-in-lists, StringBuilder, globals.
- Add a "performance" doc page citing the benchmark methodology.
- Update `LANG_ROADMAP.md` with the new L-track items above.
- Consider a `aegis fmt` lint that flags `s = s + ...` in loops.
