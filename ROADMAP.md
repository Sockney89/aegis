# Aegis Project Roadmap

Living roadmap for the Aegis AI-first programming language and its streaming compiler daemon.
Status legend: `[x]` implemented, `[ ]` planned, `[~]` partial / in progress.

---

## Phase 0 - Toolchain & Project Scaffolding

- [x] Rust toolchain installed (rustc 1.98.1, cargo 1.98.1, edition 2024)
- [x] Cargo project scaffolded at `compiler/` (binary "compiler")
- [x] Project layout: `compiler/src/{main,token,lexer,ast,parser,frontend_tests}.rs`, `examples/demo.aegis`
- [x] Example program `examples/demo.aegis` covering module tags, state machines, contracts, emit, loops, if/else
- [x] LLVM dev toolchain resolved: official Windows installer lacks `llvm-config.exe` + dev import libs, so MSVC prebuilt tarball used at `C:\LLVM`; `LLVM_SYS_221_PREFIX` set; inkwell `llvm22-1` + `crt-static` workaround chain complete (see DEPENDENCIES.md ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â§2)

## Phase 1 - Frontend (Lexer & Parser)

### 1.1 Token Set (`compiler/src/token.rs`)
- [x] Full keyword set per spec.md: struct, impl, fn, state / loop, break, continue / if, else, match / let, mut, const / requires, ensures, old / emit, on / return, ok, err / import, in
- [x] Literals: Ident, Int(i64), Float(f64), Str, Bool
- [x] Symbols & operators: parens/braces/brackets, comma, colon, ColonColon (`::`), semicolon, Newline, dot, DotDot, arrow, underscore, @, ?
- [x] Operators +,-,*,/,%,=,==,!=,<,<=,>,>=,&&,||,!
- [x] Token carries line/col/offset for error reporting

### 1.2 Lexer (`compiler/src/lexer.rs`)
- [x] Number literals (int + float with `_` separators)
- [x] String literals with escapes (\n \t \r \\ \" \0)
- [x] Line comments `//` and nested-capable block comments `/* */`
- [x] Newline emission (statements are newline-terminated, NOT semicolon-based)
- [x] Error reporting with line/col
- [x] Position tracking (`\r\n` handled via CR skip in whitespace)

### 1.3 AST (`compiler/src/ast.rs`)
- [x] Item: ModuleTag, Struct, Impl, State, Import
- [x] StructDef + Field (with `mut` markers)
- [x] StateDef (variants), ImplDef with optional state gate (`impl Order @ OrderState`)
- [x] Method with `requires`/`ensures` contracts and implicit `self` receiver
- [x] Parameter (name/type/is_mut), Type (Named/Option/Result/List/Map, `Self` receiver type)
- [x] Stmt: Let, Assign, Return, Emit, On, Loop, If, Match, Expr, Break, Continue
- [x] Expr: literals, Ident (incl. `::` paths), Old/Ok/Err, Binary/Unary, Call, Field, MethodCall, StructInit, List, Index
- [x] Stable NodeID on every AST node (needed by --json errors and C-WAL; see Streaming Phase 5): parser-assigned 1-based `NodeId` on every Method/Stmt (Let/Assign/Emit/On/Loop/If/Match/Return/Expr), threaded into `Diag.node`; full expr spans deferred to S5

### 1.4 Parser (`compiler/src/parser.rs`)
- [x] Top-level item parser: `@module`, `import @module`, struct, impl (+ optional `@ State`), state
- [x] Newline-terminated statements (no required semicolons; strict one-statement-per-line)
- [x] `loop` infinite, `loop item in items` iteration, break/continue
- [x] `if/else` incl. else-on-next-line, `match` with arrow arms (fixed `=>` lexing; arms tolerate newlines; patterns bind identifiers in arm scope)
- [x] `emit` and `on` handler blocks
- [x] Contract clauses (requires/ensures) parsed into Expr on each Method
- [x] `mut self` implicit receiver (no type annotation)
- [x] Generic types `Option[T]`, `Result[T, Error]`, `List[T]`, `Map[K, V]`
- [x] Struct literal `Name { field: expr }` init
- [x] Precise parse errors (expected/found, line/col)
- [x] Derive: no ambiguity (struct-init vs block in `loop item in items { ... }` disambiguated via suppression)

### 1.5 Tests & Verification
- [x] 13 frontend tests passing (`cargo test`): lexer tokens/numbers/paths/comments/errors, parser module+state, struct+mut, impl+contracts, state-gated impl, emit/on, loop variants, newline stmt termination, same-line-statement rejection
- [x] `examples/demo.aegis` parses to expected AST (verified end-to-end via `cargo run`)

## Phase 2 - Semantic Analysis (The Sandbox)

- [x] Module registry: flat namespace keyed by @module tags, import resolution (`semantic.rs::check_imports`)
- [x] Type checker: strict structural typing, no implicit casting (Option/Result/List/Map) (`check_expr`, `check_binary`, `types_compatible`)
- [x] Variable/scope analysis, mutable-vs-immutable enforcement (local vars AND struct fields: `FieldInfo.mutable` + `mut self` receiver checked on field assignment)
- [x] Contract Resolver: requires/ensures parsed and checked for type validity; assertion codegen implemented (requires/ensures asserts call `@aegis_assert_fail`, `old()` snapshot slots; violates abort with non-zero exit)
- [x] State Machine Enforcer: `transition()` validated at compile time ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â must live in a state-gated impl, target a `State::Variant` of the GATED state (cannot leave the machine), variant must exist (`check_transition` + `current_gate`)
- [x] Result handling enforcement: unhandled Result value in statement position halts with `[result]` diagnostic (matched/returned/bound values are exempt)
- [x] Symbol Table foundation via Analyzer registries (structs/states/methods per impl gate); Unresolved placeholder entries deferred to S5
- [x] Diagnostics carry line/col: statements carry their own position; position threads into expr-level errors via `cur_pos`; `Stmt::Expr` gained line/col in the AST; full expr spans deferred to S5 NodeID work
- [x] Zero-compiler-warning build (`cargo build` clean)
- [x] 26 semantic tests passing (`compiler/src/semantic_tests.rs`); `examples/demo.aegis` passes semantic analysis (`Semantic analysis passed (8 checks)`)
- [x] `=>` lexing fixed (match-arms now parse; arms tolerate newlines; patterns bind identifiers in arm scope)

## Phase 3 - LLVM IR Generation (The Backend)

- [x] Toolchain: LLVM 22.1.8 MSVC prebuilt at `C:\LLVM` (no spaces) + `LLVM_SYS_221_PREFIX`; inkwell 0.10.0 pinned `llvm22-1`; `crt-static` mandatory build flag (LLVM release is /MT; dual-CRT caused verify()/dispose crashes); xml2s.lib stub + missing-target init stubs merged into LLVMSupport.lib + SDK import-lib copies in `C:\LLVM\lib` (see DEPENDENCIES.md ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â§2)
- [x] `codegen.rs` + `--backend-check`: Context/Module -> `fn add(i32,i32)` -> `verify()` -> object emission smoke test verified end-to-end (356-byte COFF object; EXIT=0; 40 tests still green)
- [x] map Aegis AST -> LLVM IR (inkwell 0.10 opaque-pointer API; type lowering, method mangling `aegis_<Struct>_<method>`, state-gated structs gain trailing `__state: i64` field, contracts -> `requires`/`ensures` asserts calling `@aegis_assert_fail`, `old()` snapshot slots, events -> `@aegis_event_<Name>` no-op, `transition()` writes the state discriminant)
- [x] Maps: `{k: v, ...}` literals (incl. `{}`), slot64 open-addressing runtime (`aegis_map_alloc/set/get/contains/len`, String keys hashed + compared by bytes), `m[k]` index read (aborts on missing key), builtins `.length()/.contains(k)/.insert(k,v)` with mutable-check, ARC retain/release on map handles ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â Key types: Int/Bool/String (String by content equality)
- [x] ARC injection: retain on List-value assignment, release owned List locals (literal-init) at every method/event exit; runtime refcount in `aegis_list` (`aegis_list_rc`) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â String literals are static (skipped); Map refs and struct-field ownership pending
- [x] Built-in Event/Message loop runtime generation: `--main Struct::method` entry point ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â generated `aegis_main` zeroes the struct instance, calls the seed method (must take only `self`, return nothing or Int as exit code), then drains a runtime event queue via shims; payloads travel as i64 slots (`aegis_event_enqueue(id,n,a0..a7)` / `shift` / `id` / `arg`); Int/Bool/Float/Str queueable (Named/List/Map/Empty rejected with a diagnostic ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â references would dangle); unknown/handler-less events dropped; e2e chain StartÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¾ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢StepÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¾ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢Done validates payload flow at runtime through a `requires` contract (`loop.aegis`/`loopbad.aegis` in `tests/e2e.ps1`)
- [x] `--json` structured error emitter: single JSON doc `{ok, phase, input, diagnostics[{code,severity,message,line,col,node,suggestedFix}], stats{items,checks}, artifact{path,bytes}, ir?}` on stdout, exit 1 on failure; 9 `suggestedFix` categories; `--json --ir` embeds escaped IR; hand-rolled writer (no serde) + 4 integration tests in `tests/json.rs`
- [x] `on Event(...)` with event payloads: `on Name(typed: params)` parsed; semantic registry enforces first-declared handler payload (+ arity/type checks on `emit`); codegen emits real `aegis_event_<Name>` handlers with scalar/aggregate/List payload params (previously an explicit codegen error)
- [x] match with non-Int patterns: `match self.state` over `State::Variant` arms (const discriminant equality; binding catch-all rebound with real type; dangling match blocks terminated)
- [x] `loop item in items` iteration over `List[T]` (runtime-length loop across `aegis_list_len`/`aegis_list_get`; break/continue; per-element slot decoding via `from_slot64`)
- [x] String lowering: `Str::length`, `<`/`>`/`==` via `aegis_str_eq/lt/gt` runtime hooks
- [x] List lowering: literals, `xs[i]` index read, `.length()`, `.append(v)` (returns new length), `List[T]` locals/fields/params
- [x] Map lowering: `{k: v, ...}` literals, `m[k]` read (aborts on missing key), `.length()/.contains(k)/.insert(k,v)`, slot64 runtime with String-key byte hashing/equality, ARC couple on handles

### Phase 3.1 - Object emission & runtime (added)
- [x] `--emit-obj [path]` (default `{input}.o`) + `--ir` flags; module triple pinned to `x86_64-pc-windows-msvc`
- [x] Aggregate-returning methods use an explicit out-pointer first parameter (deterministic win64 sret-style ABI; registers would otherwise disagree with clang C callers)
- [x] `compiler/runtime/runtime.c`: `aegis_assert_fail` runtime hook (prints + aborts)
- [x] End-to-end native demo: examples/demo.aegis -> COFF object -> clang + lld-link -> runs (deposit honors requires/ensures incl. `old()`, returns ok; `OrderPaid` emit + `transition(Paid)` set state 1)
- [x] `tests/e2e.ps1` (positive + requires-violation) and portable `tests/codegen_obj.rs` regression (IR contents + COFF magic; start of the portable regression suite)

### Phase 3.2 - State, Lists & Strings (added)
- [x] `self.state` pseudo-field: GEP to trailing `__state` field, typed `RType::Named(<State>)` (immutable); `State::Variant` idents lower to `(i64 disc, RType::Named)` so comparisons/`match` typecheck
- [x] `state` de-keyworded: lexer yields `Ident("state")`; parser dispatches to `parse_state()` on `Ident("state")`; `TokenKind::State` removed
- [x] `match` lowering: const `State::Variant` arms -> chained `icmp eq` discriminant tests; no-catch-all matches have a terminated fall-through block returning the impl-implied value (was: LLVM verification error "block does not have terminator")
- [x] List ABI fix: `List[T]` crosses C as TWO scalar params `(i64 len, ptr handle)` ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â win64 passes >8-byte aggregates by hidden reference, so a single by-value `{i64, ptr}` param read garbage (-4) from clang callers (found via register-dumped access violation; fixed and regression-tested)
- [x] Runtime hooks: `aegis_list_alloc/free/set/get/len/append`, `aegis_str_eq/lt/gt/len` (list value = `{i64 len, ptr runtime}`; all reads via hooks, `list_resync` mirrors IR-written state)
- [x] `tests/e2e/test.aegis` + `testmain.c` scenario (state machine + `kind` match + sum/avg loops + append/length + string equality + event-payload handler) wired into `tests/e2e.ps1`
- [x] ARC: `aegis_list_retain/release/rc` runtime hooks; literal-init list locals are owned and released at method/event exit; assignment retains before overwriting and releases the replaced owned slot (retain-before-release ordering makes `x = x` self-consistent)
- [x] Zero-compiler-warning build; `cargo test` now 84 tests (51 unit + 9 codegen_obj + 4 json + 3 agentic_loop + 3 formatter + 5 wal + 5 wire + 4 materialize)
- [x] Zero-compiler-warning build (`cargo build` clean)

## Phase 4 - Agentic Loop Interface

- [x] Agentic fix loop: `aegis-fix` (compiler/src/repair.rs + src/bin/fixloop.rs) runs `compiler --json`, applies one deterministic line-oriented repair per round, recompiles until clean or no rule applies (iteration-capped, in-memory scratch only ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â the input file is never touched unless `--write`); rule catalog: R1 wrap a mismatched `return` value in `ok(...)`, R2 bind an unhandled Result via `match ... { res => { } }`, R3 add `mut` to the innermost `let x` for an immutable-assignment
- [x] Test suite of intentionally-broken programs with expected JSON diagnostics: `compiler/testdata/broken/*.aegis` (5 fixtures: unhandled_result, return_result_mismatch, immutable_assign, unknown_method, emit_arity) pinned in `tests/agentic_loop.rs` ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â reparable fixtures converge, unreparable ones halt cleanly with their diagnostics intact
- [x] Loop surfaced and fixed a real codegen bug: internal calls to aggregate-returning methods (Result/Option/Named) now honor the win64 sret out-pointer ABI (hidden first arg + load), and void-returning calls in expression statements are still emitted

## Streaming Compiler Extension

### S1 - Deterministic Formatter (prerequisite for S4, S5)
- [x] AST-to-source formatter, canonical "one way to format" output: `compiler --fmt` (src/fmt.rs) covers every item, statement, and expression with precedence-aware parenthesization; canonicals ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â newline statement terminators (no `;` in the grammar), maps as `{ k: v }` (never `[k: v]`), re-escaped string literals, two-space indent
- [x] Round-trip property test: `tests/formatter.rs` pins idempotence `format(format(x)) == format(x)` across all 9 samples (demo, e2e feature/loop files, all broken fixtures), byte-stable repeated runs, and "formatted clean source still compiles" via `--json` (no semantic drift)

### S2 - C-WAL
- [x] Log store: length-prefixed JSON records (`{"tx","op","payload"}`), monotonic TX IDs, atomic append (single write + fsync): `src/wal.rs`, consumed by later streaming phases
- [x] Replay on crash (torn-tail tolerance): recovery truncates a partially-written trailing record and reports the last committed head
- [x] `ROLLBACK TO TX_ID_N` (truncate + replay from scratch): trunctates the log at the record boundary; transaction ids are never reused (monotonic across rollbacks)
- [x] `.aegis/` gitignored (root-level)

### S3 - JSON AST Wire Schema
- [x] serde derive on AST nodes + NodeID assignment: `serde` + `serde_json` added; every AST type derives `Serialize/Deserialize` (NodeId transparent as number)
- [x] Schema version field; chunk = one top-level Item: `src/wire.rs` `WireChunk { schema, item }`, `compiler --ast-json` emits one JSON-lines chunk per item; decode+re-encode identity pinned for demo + e2e fixture

### S4 - Materialization
- [x] Materialize pass: `src/materialize.rs` + `aegis-mat` groups a JSON-lines wire stream by `@module` into `src/<module>.ag`, untagged -> `src/root.ag` (module scope is a running value, mirroring the parser); exactly one `@module` header per module file, produced files reparse through the real compiler
- [x] EoS-gated materialization + explicit `SYNC` snapshot: `--sync` writes `.aegis/sync.json` (portable forward-slash file paths, item counts; atomic tmp+rename); EoS gating lands with S5

### S5 - Live Symbol Table & EoS
- [x] Live Symbol Table with Unresolved placeholders; non-fatal resolution warnings: `src/symbols.rs` `SymbolTable` (structs/states/methods/modules) + `collect_refs` AST walker (typed params, `self`/Named-param receivers, `State::Variant`/gate refs, `import @m`); every mid-stream report carries `code: unresolved` + `severity: warning`, cleared the moment the defining chunk arrives (retro-satisfaction scan on ingest)
- [x] SUSPENDED state freeze with missing-implementation list: `src/stream.rs` `StreamCompiler` freeze/resume ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â `StreamSnapshot` (schema 1, `phase: SUSPENDED|EOS`, items, symbol table, dedup missing list with ref-counts `{items, checks}`), serde round-trip pinned by test
- [x] EoS validation: unresolved symbols + cross-module requires/ensures: `eos()` promotes remaining missing to hard `error` (exit 1, `phase: eos`), then runs the full semantic pass over the accumulated cross-module program (imports, on-handler receivers, state variants) before codegen
- [x] `compiler --stream [file]` harness: reads `{"schema":1,"item":?}` JSON-lines (explicit `"item":null` = EoS, EOF fallback), per-item live reports, then batch pipeline at EoS (`finish_analysis`); `--json` diagnostics gained `severity` (batch emitters unchanged, `repair.rs` ignores unknown keys)
- [x] Codegen fix unlocked by multi-impl streaming: methods are now declared before any body is filled (`declare_method` + `fill_method` in `src/codegen.rs`), so a method may call one from a later impl block (previously "unknown method 'G::pow'"); existing declare-then-fill event/entry pattern preserved
- [x] `cargo test` now 99 tests (52 unit incl. wire EoS-marker + 9 codegen_obj + 4 json + 3 agentic_loop + 3 formatter + 5 wal + 6 wire_cli + 5 materialize + 12 stream) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â S5 adds the 12-test stream suite plus the EoS-gating tests (unit counts includes 1 wire EoS-marker round-trip)

### S6 - Daemon
- [x] `aegis-daemon` RFC 6455 WS server (`src/bin/daemon.rs`, hand-rolled `ws.rs` ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â sha1/base64/accept/frame codec, no deps); one connection = one isolated compile `Session`; thread-per-conn single-writer
- [x] Stream ingestion + immediate non-fatal diagnostics (per-chunk `phase: stream` report; live `unresolved` warnings that clear on definition)
- [x] EoS / SYNC / ROLLBACK verbs ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â EoS gate promotes remaining refs to fatal but keeps the session Live for streaming a fix and re-EoS (repair loop); SYNC freezes `StreamSnapshot` to `.aegis/snapshot.json`; ROLLBACK resumes (SUSPENDED round-trip); successful EoS ends the session with a graceful WS close
- [x] Tests: 4 ws codec units + 4 client-driven integration tests (`tests/daemon.rs`); full suite 115 green, zero warnings

### S7 - Compiler as a Service (OPTIONAL ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â not committed)
> **Status: undecided.** Business model (pay-per-use, margins, market) unproven. Recorded here only so the decision tree survives; S7 must NOT force changes into S1-S6. Everything below stays compatible with the local-first design.

- [ ] **Delivery model (design decision)**: local CLI/bridge is the primary surface; REST API is the remote substrate, not the agent-facing API; plugins/extensions are thin adapters that shell out to the local CLI (one auth, one meter, one command). Layers: agents -> local daemon (existing S6 WS protocol) -> CLI decides local vs remote per task -> REST/JSON edge -> ephemeral per-tenant compiler instances.
- [ ] **Sandboxing is two-tier, not unconditional**: analysis/compile never executes user code -> hardening (fuzz lexer/parser/semantic, cap input/CPU/memory) + per-tenant process isolation only (ephemeral container per workspace; daemon is single-writer per workspace). Real execution sandboxing (gVisor/Firecracker/WASM) is required ONLY if a future "compile + run/test" tier is added ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â keep the compile kernel pure/deterministic (no env reads, no subprocess, no extra file I/O) so it stays containerable.
- [ ] **Metering units** (mapped to existing/canonical protocol surface): per EoS compile unit (uses `stats{items,checks}` + `artifact{bytes}` from --json), per diagnostic/repair round (Phase 4 agentic loop), per minute of streaming session, per GB of C-WAL retention, premium = S5 live-symbol streaming + repair rounds.
- [ ] **Privacy/trust**: source leaves the machine only at the premium boundary (repair snapshot, not per-keystroke deltas); offline degrades to fully-local compile.
- Gate: only start when Phase 4 (repair loop) proves the differentiated value beyond raw codegen.

### S8 - Session continuity (done)

- [x] Keep or reopen sessions across a successful EoS so a one-item fix does not
      require a full re-stream. After a successful `eos`, the session stays live
      so the agent can stream more chunks and re-eos idempotently.
- [x] `eos` is now repeatable: it clones items instead of taking them, and resets
      the `eos` flag on re-entry so the gate runs again on the accumulated source.
- [x] Wired through `aegis-mcp` (`create_session`/`stream_source`/`eos`) and
      `aegis-daemon`; the S3 wire chunks and S5 symbol table stay the source of truth
      so streaming never forks.
- Gate: a post-`eos` one-item edit recompiles without re-streaming the whole program.

### S10 - Project reopen from C-WAL (done)

- [x] `create_session` on a workspace now replays the project C-WAL
      (`<workspace>/.aegis/wal.log`, S2 format) into the fresh session, so an
      existing program is live immediately (`items` + symbol table) and only new
      changes need streaming ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â the "quick load" path. Note reports
      `reopened from wal (N items)`.
- [x] Every `stream_source`/`stream_item` chunks logs a `chunk` record (S3 wire
      encoding) via the S2 append+fsync path, so a closed session is durable
      without a full re-stream.
- [x] `rollback` is the WAL compaction point: it rewrites the log atomically to
      the restored item set (`Wal::rewrite`, tmp+rename, fresh monotonic tx ids),
      so a rolled-back chunk never resurrects on the next reopen.
- [x] Stdlib preloads bypass the WAL (re-applied per session from disk), keeping
      crash-mid-preload from duplicating items.
- Gate: close a session, reopen the same workspace, `eos` clean with zero
      re-streaming; a rolled-back chunk stays gone after reopen.
- Tests: `tests/mcp.rs` `mcp_wal_reopen_replays_prior_session_chunks_and_takes_deltas`
  + `mcp_wal_rollback_compacts_the_log`; `tests/wal.rs`
  `rewrite_atomically_replaces_log_and_keeps_tx_monotonic` (265 total).

### S9 - Link ergonomics (completed under the I-track)

- [x] Let `--emit-exe` accept `.aegis` sources together with object/archive inputs and
      library flags (`-l <name>`, `-L <dir>`, vendored C sources, `AEGIS_LIBRARY_PATH`),
      so the extern/FFI path is one command (mixing without `--emit-exe` is still a
      usage error).
- [x] Expose `--emit-lib`/`--emit-dylib` so a compiled Aegis unit is linkable from C,
      Rust, or other hosts (`export fn` entry points) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â shipped as I8
      (`tests/emit_lib.rs` + the `export_lib` e2e gates).
- Gate: a program with an `extern "C"` binding builds and links in a single compiler
      invocation against a real external library (`tests/e2e` extern single-command +
      `-L`/`-l` + `AEGIS_LIBRARY_PATH` gates; `tests/link_cli.rs`).

## X-track - Cross Compilation (Windows/Linux x86_64)

Modeled on rustc: codegen emits target-specific objects for any supported
triple, the runtime ships as **prebuilt per-target objects** (no C source
needed at link time, so Aegis can be distributed closed-source), and the final
link is performed by a target-appropriate linker run on the host. The first
two supported triples are `x86_64-pc-windows-msvc` (COFF) and
`x86_64-unknown-linux-gnu` (ELF).

### X1 - Target threading (done)

- [x] `--target <triple>` on the CLI; effective target = CLI > `AEGIS_TARGET` env > host triple
      (`codegen::resolve_target`).
- [x] Optional `target` parameter on `aegis_create_session` and `aegis_link_object`
      (MCP); the session carries its target through streaming, `--emit-obj`, and link.
- [x] No behavior change when the target equals the host (the e2e suite exercises host == target).

### X2 - Target-aware codegen (done)

- [x] `codegen::target_triple()` becomes `resolve_target` + `host_triple()`; the effective
      target threads into `Backend::new` and reaches `LLVMModule::set_triple`, so object
      format (COFF/ELF) and ABI decisions follow the requested target, not the host.
- [x] Host-conditional ABI branches (`self.target.contains("windows")`) run against the
      effective target.

### X3 - Prebuilt runtime distribution (done)

- [x] `compiler/runtime/prebuilt/runtime-<triple>.<obj|o>` - the C runtime compiled
      per target ahead of time (MSVC tools for the MSVC triple, clang/lld in
      WSL/Linux for the ELF triple). Lets Aegis ship without `runtime.c`.
- [x] `tools/build-runtime-objects.ps1` / `tools/build-runtime-objects.sh` build
      the matrix in each native environment. Objects for both triples are committed.
- [x] Link step resolves: `AEGIS_RUNTIME` > prebuilt for the effective target > compile
      `runtime.c` (ad-hoc triples still work).

### X4 - Linker selection (done)

- [x] Per-target link at `--emit-exe`: the host `clang`-compatible driver is invoked with
      `--target=<triple> -fuse-ld=lld`, so clang picks `lld-link` for `-pc-windows-msvc`,
      mingw/lld for `-pc-windows-gnu`, and `ld.lld` for `-unknown-linux-gnu`;
      `AEGIS_CC` always wins. Per-target libs follow the target (`-lws2_32` on Windows,
      `-lm` on POSIX).
- [x] FFI `.c` inputs still compile at link time with the target-aware C driver.
- [x] Cross-object smoke: one source -> foreign-triple object on the host
      (`--emit-obj --target x86_64-unknown-linux-gnu` emits ELF without a Linux sysroot).

- Gate: host-native `examples/hello.aegis` links from prebuilt runtime objects with no
      `runtime.c` on both triples when built in their native environment (Windows MSVC
      host and Linux/WSL ELF host). Full *cross* exe linking (Windows host -> ELF exe)
      additionally needs the foreign libc/sysroot; that is toolchain provisioning, not
      compiler codegen, so it is out of scope for host-native builds.

## Hot-Swap (H-track, optional)

See LANG_ROADMAP.md H-track. H1-H5 and H6 are implemented
(dynamic module loading, actor hot-swap protocol, streaming compiler bridge,
state versioning/migration, module authenticity/policy/audit, threading as
build-time choice). H7 (TPM/encryption, optional) remains.

## Multithreading (MT-track, optional)

- [x] MT1 - Atomic ARC (Interlocked/__atomic refcounts on list/map/env).
- [x] MT2 - Thread-safe event queue (mutex guard).
- [x] MT4 - --threads N / --hot-swap flags (parsed; runtime stores thread count).
- [x] MT7 - Shared collections (SharedList/SharedMap with mutex) in stdlib/shared.aegis.
- [x] MT3 - Actor thread pool (worker threads, actor affinity).
- [x] MT5 - Compiler enforcement of no shared mutable state.
- [ ] MT6 - Hot-swap in multi-threaded mode (STW + per-thread migration).
- [x] MT8 - Threaded HTTP server: per-connection worker dispatch using the MT3
      pool, keep-alive per connection, and a `serve_threaded(port, handler)` API.
- [x] MT9 - Thread-safe closure capture enforcement (reject mutable captures
      shared across worker threads).

## Stdlib Expansion (S2-track, planned)

Developer-facing additions beyond the current seed modules. Prioritized by
value vs. size of the Aegis runtime surface.

### P1 (high value, small surface)
- [x] Seed modules shipped: mathstr (math+string builtins), stack, set, queue, deque, json, csv, table, http, net, os, auth, encoding, db, regex, log, channel, shared, module, metrics, test, time, toml, yaml, strbuf, path, platform, heap, sortedset, sortedmap, lru, trie, tracing, dotenv, sandbox, cli, jsonschema, oauth, gui, gui_widgets, gui_scenario, gui_window.
- [x] Encoding: base64, hex, URL encode/decode (`stdlib/encoding.aegis`).
- [x] Time: civil date/time formatting (`stdlib/time.aegis`, UTC ISO-8601).
- [x] Logging: structured logger with levels, timestamps, file/stdout (`stdlib/log.aegis`).
- [x] Auth helpers: basic auth encode/decode, cookie parsing (`stdlib/auth.aegis`).
- [x] `sleep(ms)` builtin and `time` module wrapping it.
- [ ] Auth helpers: JWT sign/verify (needs HMAC-SHA256 runtime helper) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â deferred to P2.

### P2 (medium)
- [x] Database interface: Go-style traits (`DbDriver`, `DbConn`, `DbRows`) in
      `stdlib/db/db.aegis` (drivers implement; SQLite driver stays opt-in).
- [x] HTTP client maturity: cookies, redirects, multipart/form-data, chunked responses, timeouts, retries, proxy; `client_get_follow`. (Only **streaming request/response bodies** remain, see `[ ]`.)
      streaming bodies remain.
- [ ] WebSocket: full framing (ping/pong/close) on top of the existing handshake.
- [x] Regex: minimal recursive matcher (`.` `*` `?`) in `stdlib/regex.aegis`
      (superseded by the AST engine with groups and captures, see the Data section).

### P3 (large / optional)
- Compression (gzip/deflate) via runtime helpers.
- Crypto beyond hashing (HMAC, AES) via dlopen'd libraries.
- HTTP/2 and gRPC.
- MQTT / message queues.

### Driver model (Go-like interfaces)
Aegis traits are the natural fit: define `trait DbDriver { fn open(...) -> Conn }`,
`trait DbConn { fn query(...) -> Rows }`, etc. Drivers implement the traits;
application code depends only on the traits, so swapping SQLite for another
backend is a one-line change. The same pattern applies to HTTP transports and
message queues.

## Open Decisions

- Q1 Wire format: JSON AST (default) vs canonical source text chunks
- Q2 Formatting strictness enforced at ingestion vs only at materialization
- Q3 Daemon primary platform (Windows assumed)
- Q4 [RESOLVED] Repository layout: nested `compiler/.git` removed; single repo at project root with root `.gitignore` (`/compiler/target`, `/.aegis/`)

## Build & Verify Commands

- `cargo build` (in `compiler/`; requires `LLVM_SYS_221_PREFIX=C:\LLVM` in env)
- `cargo test` (unit + integration suites; currently 396 tests)
- `cargo run -- --backend-check` (LLVM backend smoke)
- `cargo run -- ..\examples\demo.aegis --emit-obj ..\examples\demo.o --ir` (compile to COFF + print IR)
- `tests\e2e.ps1` (full native link + run: requires/ensures/`old()`, event, transition, state machine + match, lists/strings, maps; `--main` event-loop scenario StartÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¾ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢StepÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¾ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢Done validated via contract + `aegis_event_count()==0`, abort on violation; requires-violation abort)

See `DEPENDENCIES.md` for full environment reproduction.
## Docs & Agent UX (Feedback-Driven)

From rel-test feedback; prioritize discoverability and bridging stdlib/runtime boundaries.

### MCP / Corpus Discovery
- [x] Expose resource index in MCP: ensure resources/list is discoverable and document exact aegis:// URIs in public-docs/src/tooling.md
- [x] Add "list resources" example and note initialization requirement

### Stdlib Provenance
- [x] Add seed-modules vs builtins table in public-docs/src/stdlib/index.md (compiler builtins vs methods in stdlib/*.aegis)
- [x] Document when seed modules must be included (e.g. index_of on String/List in certain contexts)

### Language & Interop Docs
- [x] Document string interpolation brace escaping (\{/\}), multiline boolean expressions constraints
- [x] Document JSON Unicode/NUL boundary: \\u0000 accepted by parser but not safe across C APIs (SQLite) - validation guidance
- [x] Add SQLite FFI example under examples/ + I7 e2e. `examples/ffi/api_sqlite.aegis` + `examples/ffi/sqlite_helper.c`; `tests/e2e/sqlite_suite.aegis` + vendored SQLite 3.54.0 amalgamation `tests/e2e/vendor/sqlite3/sqlite_local.c`, linked in one `--emit-exe`; out-params (`out db`, `out stmt`, `out errmsg`), `Handle[Db]`, `Str` snapshots, `i32`, sized returns, bound statements. Proves FFI, **not** an `stdlib/db/sqlite.aegis` driver.

### HTTP/UX
- [x] TLS/HTTPS end to end: `Net.connect_tls` / `listen_tls`, `Http.client_get_tls` / `serve_tls`, SChannel (Windows) + dlopen-OpenSSL (POSIX), verified against a test CA
- [x] Document HTTP server synchronous/single-connection behavior and static file serving requirement (must run from dir containing index.html)
- [x] Add starter template / build task notes for web services
- [x] HTTP client URL parser helper (host/port/path from a URL string) - `Http.parse_url` + `client_get_url`/`client_post_url`.
- [x] JSON builder convenience (construct objects/arrays without manual string building) - `JsonBuilder` in `stdlib/json.aegis`.
- [x] TLS renegotiation support in the SChannel client (ApplyControlToken path)

## Improvement surface (post-v0.9.0)

Addressed in this batch (stdlib, no package manager):
- [x] TOML reader/writer (stdlib/toml.aegis)
- [x] YAML reader (stdlib/yaml.aegis)
- [x] Metrics registry (stdlib/metrics.aegis)
- [x] Testing framework (assert helpers + suite runner) (stdlib/test.aegis)
- [x] Channels (stdlib/channel.aegis)
- [x] Prelude conflict-detection word-boundary fix (enables new stdlib modules to coexist)

Planned (runtime / larger work), grouped by assessment area:

### Concurrency
- [x] Async I/O and event-loop integration so stdlib can offer non-blocking APIs. (AIO: runtime reactor, io_watch/io_unwatch builtins, Net.watch_*, async_io E2E)
- [ ] `serve_threaded` uses OS threads with manual mutexes; needs work-stealing pool + condvar-backed channels. (deferred: pairs with W4 networking work, not W3)
- [x] Mutable globals rejected under `--threads`; shared-mutable-state enforcement beyond MT5. (W3.3: both MT5 diagnostics tested (threadbad.aegis, semantic_tests); closures may capture the shared wrappers mutably - their methods lock - while plain mutable locals stay rejected; threadok.aegis runs under `--threads 2`.)
- [x] Channels lack blocking recv + condvar integration (stdlib/channel.aegis present). (Landed earlier; W3.3 added bounded `cap` - send blocks while full - and broadcast wakeups on send/recv/close.)
- [x] W3.4 threaded stress + race-oriented regression suite. `tests/e2e/thread_stress.aegis` multi-producer stress on `SharedList[Int]` / `SharedMap` / bounded `Channel` / `SharedQueue` (N producers, disjoint shards, lost-update checks, close-then-drain + bounded waits, prints `thread stress OK`); `stress_thread` reused; e2e wiring `tests/e2e.ps1` + `tests/e2e.sh`; leak wiring `tools/leak.ps1` + `tools/leak.sh`. `tools/tsan.sh` Linux ThreadSanitizer gate (`thread_stress`, `stress_thread`; `CC=gcc` or clang with libclang-rt; prints `TSAN PASSED`); periodic, not part of wsl-verify. Verified: `cargo test` (386, 0 warnings); `tests/e2e.ps1`; `tests/e2e.sh`; `tools/leak.ps1`; `tools/tsan.sh`. Acceptance: shared-collection stress runs without lost updates or deadlocks. ARC fixes shipped with W3.4: every container `let` (List/Map/closure, incl. `slice`/`keys`/`values`/`reverse`/`dedupe`/`map`/`filter`/`sort`/`split` results + aliases) is released at scope end (previously retained-but-never-released for non-literal initializers); inline closures passed to `thread_spawn` release caller-side reference; 18 pre-existing compiler warnings removed. `tools/leak.sh`: `tools/lsan.supp` LSan suppressions matching documented never-free policy (strings/boxes); gcc fallback + clang-ASan hint.

### Networking
- [ ] HTTP/2, gRPC, MQTT (longer term).
- [x] IPv6 (TCP), DNS sync resolve, connect_timeout, connection pooling. (W4.3; UDS and DNS-async deferred)
- [~] Streaming request/response bodies: response streaming (`Stream` + `serve_stream_on`, chunked SSE) and server-side multipart parsing landed; request bodies are still read whole (cap configurable via `serve_on_max`). Cookies, multipart, redirects, chunked, timeouts, retries, proxy `[x]`.
- [x] WebSocket: binary frames, ping/pong, client support, close codes; SSE helpers. (Full framing in the runtime: 64-bit payload lengths, continuation reassembly, mask-direction validation, bounded buffering.)

### Data
- [x] SQLite driver + portable db facade: `stdlib/db/db.aegis` defines a driver-injected `DbDriver` trait (handle-based: `Handle[Conn]`/`Handle[Stmt]` phantom tags; signatures limited to what the vtable ABI supports - scalars/Str/List/Handle) and the `Db`/`Stmt`/`Rows` facade (typed column access, `Result` error mapping, prepared statements with bound params, `begin/commit/rollback`). `stdlib/db/sqlite.aegis` is the reference driver, opt-in because it links SQLite. `tests/e2e/sqlite_driver_suite.aegis` runs in both gates (open, DDL, bound inserts, row/metadata reads, rollback+commit, error path, close). Any additional driver implements the same trait; migrations stay user-provided.
- [x] JSON: pretty-print, JSON Lines, JSON Pointer, full \uXXXX (surrogate pairs), 512-deep nesting limit, incremental JsonStream, and a JSON Schema subset (jsonschema.aegis). Arbitrary-precision numbers are a documented no: integers beyond i64 become f64.
- [x] CSV/Table: configurable delimiters, CsvTable typed cells, CsvStream incremental decode, encode_into streaming writer, Table.markdown/render_table.
- [x] Serialization binding: `Json::Int` keeps i64 precision; `JsonCodec`/`CsvCodec` traits plus field/column helpers bind structs to JSON and CSV (`bind_suite.aegis`); `@derive(JsonCodec, CsvCodec)` synthesizes the impls (`derive_suite.aegis` + `derivebad.aegis`). Binary formats (CBOR/MessagePack/protobuf) remain open.
- [x] Regex captures: the runtime engine is now AST-based with real groups
      (capturing and `(?:...)`), captures, `{n,m}`, lazy quantifiers, negated
      classes/escapes, and a step budget that fails closed on pathological
      backtracking. `stdlib/regex.aegis` exposes `find`, `captures`, `find_all`,
      `replace`, `replace_all` and `split` over a `Match` struct;
      `tests/e2e/regex_suite.aegis` gates it.

### Extensibility
- [ ] True hot-swap: in-place code replacement, richer marshaling, plugin ABI for skill modules.
- [ ] `export fn` beyond scalars (structs/handles) for plugin/hot-reload agents.

### Process/runtime
- [~] Process API: streaming stdin/stdout/stderr, kill/wait/timeout and per-child working dir landed (`stdlib/process.aegis`: `Process.spawn/spawn_in/shell/output`, `Child.read_out/read_err/write_in/close_in/try_wait/wait/wait_timeout/wait_output/kill/close`, gated by `tests/e2e/process_suite.aegis`). Still open: PTY, signals beyond kill, per-child env, detach/daemonize, async stream watching on Windows, recursive fs ops, file watching.
- [x] Better file IO: buffered read/write (File handles in stdlib/io.aegis), atomic writes (synced temp + replace-rename), metadata and directory walk in Os, advisory file locks, and non-recursive directory watching (inotify / ReadDirectoryChangesW). Recursive watching and kqueue/FSEvents on macOS remain open.
- [x] CLI framework: declarative App/Args specs with flags, typed options, positionals, subcommands, --, short-flag clustering, help rendering and precise validation errors (stdlib/cli.aegis; cli_framework_suite).
- [ ] Platform detection and well-known dirs.

### Ecosystem
- [ ] Cross-compilation tooling and reproducible builds (X1-X4 done; reproducibility pending).
- [ ] Stdlib depth: formatting, HTTP client features.
- Excluded (per request): package manager / registry.

### Observability
- [ ] Structured logging (JSON), log rotation, syslog/journald, tracing spans/metrics (metrics registry landed).
- [ ] Testing framework: discovery, fixtures, coverage hooks, property-based testing (assert helpers landed).
- [ ] Profiling/debug hooks and better diagnostics (stack traces).

Excluded (per request): package manager.

## Potential stdlib improvements/extensions (grouped)

### Core & containers
- [~] Generalize SharedList/SharedMap beyond Int/Str->Int; add SharedQueue, atomics, channels, read-write locks, condition variables. (Done in W3.3: `SharedMap[K, V]` with K in {Int, Bool, Str} + SharedList.get/SharedMap.len,contains,get; SharedQueue, blocking channels and condvars landed earlier. Remaining: atomics (user-facing) and read-write locks - deferred until a measured consumer exists.)
- [x] Ordered collections: binary min-heap, sorted set, LRU cache, trie, sorted map (stdlib/heap.aegis, sortedset.aegis, lru.aegis, trie.aegis, sortedmap.aegis).
- [~] Fix List.dedupe string equality (now content-based for List[Str], O(n) hash-set in W3.2); Map keys beyond Int/Bool/Str deferred to a dedicated item (struct keys dropped - mutability invalidates hashes; Float keys need an equality/NaN design).
- [x] Add StrBuf methods: append scalars, clear, capacity hint (reserve), direct file write, to_string (O(n) join) (stdlib/strbuf.aegis).
- [~] Date/time module: format_utc + parse_utc added to Time (stdlib/time.aegis); timezones/durations pending.
- [x] Path/FS helper module (stdlib/path.aegis): join, normalize, ext, basename, dirname, glob, temp dir/file, recursive mkdir/rm.

### Networking & HTTP
- [x] HTTP client maturity (incl. cookies, multipart, redirects, chunked, timeouts, retries, proxy); `[ ]` Streaming request/response bodies also listed in Networking.
- [~] HTTP server: middleware (`Server { pre, post }` + `compose`), multipart parsing, static directory serving with MIME + traversal guard, configurable request size limits, chunked response streaming (`Stream`), pipelining with exact request framing, chunked request decoding, TE/CL smuggling rejection, version-based keep-alive and HEAD/204/304 responses landed; routing trie, CORS helpers, gzip, rate limiting still open.
- [x] WebSocket: binary frame send (ws_send_binary) added; ping/pong/close already present; client support/SSE helpers pending. (Now complete: client + TLS client, 64-bit lengths, fragmentation reassembly, close codes; SSE helpers in `stdlib/ws.md`.)
- [~] Net: IPv6 [x], Unix domain sockets [x], connection pooling [x]; remaining: DNS async/non-blocking, TLS client cert auth, ALPN, SNI improvements, HTTP/2 or gRPC (longer term).

### Data & serialization
- [x] SQLite driver implementing `DbDriver` + the `Db` facade, transactions, prepared statements. Migrations remain user-provided. (Separate from the `[x]` SQLite **FFI** milestone + `examples/ffi` + vendored `sqlite3` e2e; see `stdlib/sqlite.md`.)
- [~] JSON: pretty-print/indent + JSON Lines + JSON Pointer added; full Unicode, streaming, schema, arbitrary-precision pending. (subset done)
- [~] CSV/TSV: configurable delimiters + append_file (streaming append) added; typed columns pending.
- [ ] Config formats beyond JSON (TOML/YAML) and env/dotenv helpers. (TOML + YAML done)
- [ ] Serialization derives (struct<->JSON/CSV) and binary formats (CBOR/MessagePack/protobuf) for interop.

### OS & process
- [~] Process API: streaming stdin/stdout/stderr, kill/wait/timeout and working dir done (`stdlib/process.aegis`); PTY, signals, per-child env, detach/daemonize, recursive filesystem ops and file watching (inotify/FSEvents/ReadDirectoryChanges) pending.
- [~] Better file IO: atomic_write + recursive walk added to Os; buffered/byte arrays/locks/metadata pending.
- [x] CLI framework: minimal flag/option/positional parsing + usage builder (stdlib/cli.aegis).
- [ ] Platform detection and well-known dirs (home, config, cache, temp).

### Security & crypto
- [~] Constant-time string compare (Auth.const_time_eq) + secure_rand builtin (CSPRNG); password hashing pending.
- [~] Expand crypto: SHA-1 [x], BLAKE2b-256 [x], AES-GCM on both targets [x], RSA PKCS#1 v1.5 SHA-256 verify [x], X.509 field extraction [x], OAuth2/OIDC helpers [x]; remaining: BLAKE3, RSA/ECDSA signing, ECDSA verification, X.509 chain/signature validation, JWT algorithms beyond HS256, CSRF/session management.
- [~] Sandboxing helpers: safe subprocess execution wrappers (stdlib/sandbox.aegis). The MCP execution boundary is contained (workspace path confinement, minimal environment, JSONL audit) with enforced memory/CPU/process limits and tree kill on both targets, plus Linux user+net namespace isolation and Landlock filesystem confinement, and Windows AppContainer isolation (zero capabilities: no network, ACL-granted workspace only), all behind an explicit policy; remaining: background runs under the AppContainer, registry confinement audit.
- [~] GUI toolkit (stdlib/gui*): headless canvas with clipping, widgets, scenario scripts, app-level frame goldens, app-wide theming, disabled states, ergonomic rect/layout calls, full keyboard operability with a focus ring, accessibility roles/names/states with an a11y-tree golden, and live-region announcements. Remaining: a UI Automation (Windows) / AT-SPI (Linux) bridge so real screen readers can consume the tree, clipboard copy/paste, a deferred overlay layer, deterministic animations.

### Observability & testing
- [~] Structured logging: JSON mode + size-based rotation + tracing spans (stdlib/tracing.aegis); syslog pending.
- [ ] Testing framework: assertions, test discovery, fixtures, coverage hooks; property-based testing. (assert helpers done)
- [ ] Profiling/debug hooks and better diagnostics (stack traces).

### Language/tooling gaps that limit stdlib
- [x] Async I/O and event-loop integration so stdlib can offer non-blocking APIs. (AIO: runtime reactor, io_watch/io_unwatch builtins, Net.watch_*, async_io E2E)
- [ ] Package manager/registry and versioning for third-party stdlib modules. (excluded per request)
- [ ] FFI improvements: Str/structs in export fn, structs/handles in callbacks, varargs.
- [ ] True hot-swap (in-place code replacement, richer marshaling) and plugin ABI for skill modules.
- [ ] Index assignment and richer generics constraints to enable better data structures.
- [ ] Cross-compilation and reproducible builds. (X1-X4 done)


## LSP & Editor (E-track, planned)

- [x] E1 - Cache analyzer + program per workspace in aegis-lsp.
- [x] E2 - Member completion: methods/fields after . (text-based extraction).
- [x] E3 - Richer hover: variable types, method/field signatures, doc comments.
- [x] E4 - Signature help: active parameter tracking.
- [x] E5 - Semantic tokens (full) for semantic highlighting (LSP + VS Code).
- [x] E6 - Go to definition for identifiers (LSP + VS Code).

## Project Ergonomics (P-track, planned)

Standardize the multi-file build workflow while retaining agent-first streaming.
File-based imports (`mod foo;`) are deferred (see "Deferred" below).

### PE1 - Project manifest (`aegis.toml`)
- [x] Define `aegis.toml` schema: `name`, `version`, `sources` (glob list), `main`, `stdlib`, `target`.
- [x] `aegis build` reads `aegis.toml` in CWD (or `--manifest PATH`); resolves globs; compiles all sources into one program.
- [x] `aegis run` = build + execute.
- [x] `aegis check` = parse + semantic only (no binary emission), for fast agent feedback.
- [x] CLI positional files still work for ad-hoc single-shot compiles (no manifest required).

### PE2 - `aegis new` project scaffolding
- [x] `aegis new <name>` creates a starter project: `aegis.toml`, `src/main.aegis`, `src/lib.aegis`.
- [x] `aegis init --tool <name>` keeps existing MCP wiring behavior (unchanged).

### PE3 - Default entry point
- [x] If `main` is omitted, look for `App::main`, then `Main::run`, then `App::run`, then any `main(self)` method.
- [x] Documented in public-docs/tooling.md.

### PE4 - Directory discovery for CLI
- [x] `aegis <dir>` expands to its top-level `.aegis` files (sorted).

### PE5 - LSP / editor alignment
- [x] LSP reads `aegis.toml` sources when present; falls back to sibling `.aegis` files.

### Deferred (revisit later)
- [ ] File-based imports (`mod foo;` resolving `foo.aegis`) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¯ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¿ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â½ larger language change; revisit if manifest workflow proves insufficient. (Currently: multi-file via CLI positional args + `@module`/`import @`.)
- [ ] Per-module incremental compilation and dependency tracking.

### PE6 - Toolchain self-update
- [x] `aegis update` / `aegis upgrade` checks the stable release, with `--check`,
      `--dry-run`, `--version`, and `--force` modes.
- [x] Download the platform archive and checksums over HTTPS, verify SHA-256,
      validate the staged layout/version, then replace the local installation.
- [x] Windows uses an external updater helper because running executables cannot
      replace themselves; Linux uses the same staged replacement model.
- [x] Preserve PATH, `AEGIS_CC`, MCP/agent configuration, projects, and files
      outside the managed installation root; retain rollback on failure.
- [~] Add offline/local-base-url integration tests and document the update
      contract. `upgrade` remains an alias for `update`.

## Runtime Hardening (R-track, complete)

C runtime (`compiler/runtime/runtime.c`) improvements. Rust rewrite deferred.

### R1 - Allocation correctness (P0)
- [x] Fix `list_resync` leak + capacity reset (172).
- [x] Negative-size guards in `aegis_list_alloc`/`aegis_env_alloc`/`aegis_map_alloc`.
- [x] `aegis_list_free` leak-policy check resolved. Documented in docs/src/internals/abi.md (Containers - leak policy): `aegis_list_free` releases only the list's own slot array + bookkeeping; nested elements (strings, boxed structs/enums, referenced containers) are intentionally **not** released; strings + boxes are intentionally never freed; **no deep-free path anywhere in the runtime**.
- [x] `aegis_list_release` guard `rc == 0` + poison pointer (no double free).
- [x] `aegis_list_slice` NULL guard (1165).
- [x] `map_find_slot` full-table loop + cap-0 underflow (1016-1022).
- [x] `aegis_secure_rand` (Linux) fail on both getrandom and /dev/urandom failure.
- [x] `aegis_ws_recv_text` free payload after copy.
- [x] `aegis_b64enc` OOM ownership consistency.

### R2 - Bounds & overflow (P0)
- [x] String repeat/replace/from_chars/file_read/read_line overflow checks. Central guard in `aegis_str_alloc`, plus `str_cat`/`str_repeat`/`list_join` size guards and the `read_line` growth cap (file_read/replace guards pre-existing; from_chars covered by the alloc guard).
- [x] `aegis_str_to_float` reject +/-Inf.
- [x] `aegis_math_sqrt` contract (document or sentinel). Documented: negative input returns NaN, noted in public-docs/src/stdlib/math.md.
- [x] `aegis_str_ord`/`chr` clamping. (Implemented earlier: chr clamps to 0..255, ord returns 0 for empty/NULL - checkbox was stale.)

### R3 - Security (P1)
- [x] `os_win_find_program` bound program length (4827).
- [x] `aegis_os_shell` document/opt-in (intentional shell surface; caller sanitizes input).
- [x] `aegis_os_env_unset` Win removal semantics.
- [x] `aegis_os_copy_file` check ferror/short write + cleanup.
- [x] `aegis_actor_hot_swap` retain module (UAF fix); locking deferred.
- [x] `aegis_module_verify`/`aegis_swap_audit` path safety + sanitization.
- [x] SHA256 stream in chunks (no full-file malloc).

### R4 - Networking robustness (P1)
- [x] WebSocket helpers route through TLS (consult `k->tls`).
- [x] TLS renegotiation check `tls_buf_reserve` return.
- [x] `tls_win_verify` hostname buffer (validate length).
- [x] Recv/send int truncation clamps (tcp/udp/ws).
- [x] `aegis_tcp_poll` FD_SETSIZE -> WSAPoll on Windows.
- [x] Unify listen backlog (SOMAXCONN vs 16).

### R5 - Performance (P2)
- [x] `aegis_list_sort_copy` use qsort (not insertion sort).
- [x] `aegis_list_dedupe` hash-set (or document O(n^2)). Now O(n): both variants use the map runtime as a seen-set (kind-1 slot keys / kind-3 content keys), first-occurrence order preserved; collbench dedupe 16ms -> 0ms (50k -> 1000, debug).
- [x] Remove unconditional `fflush(stdout)` (or make conditional).
- [x] Stream file IO (chunked read instead of full malloc).
- [x] Cache strlen in `aegis_list_join`.

### R6 - Thread safety (P2)
- [x] Thread-local error buffers (g_tls_err, g_exec_*) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â implemented as C11 `_Thread_local` (both platforms); contract documented in docs/src/internals/abi.md (Thread safety).
- [x] Mutex-protected globals (g_wsa_init, g_ssl_state, g_crypto) ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â init-once contract documented in abi.md (Thread safety).
- [x] Document non-reentrant mutex contract (aegis_mutex helpers are non-recursive).
- [x] List/map locking strategy ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â thread-unsafe-for-shared-mutation contract documented in abi.md (Thread safety); ARC atomics only protect refcount.

### R7 - Leak-gate policy (follow-up from W3.4 verification)
- [x] `tools/leak.sh` (Linux ASan+LSan) reaches `LEAK PASSED` - **CLOSED: 14/14 on WSL (gcc ASan+LSan, Windows compiler emitting ELF)**. Final fixes: fresh container values stored by list/map literals hand their reference to the slot (`slot_for_store`, no double ownership); closure env slots tag captured Named structs as boxes (kind 5) so env release drops them; the struct-escape scan uses value-use semantics for `return`; and `owned_structs` is saved/restored across generated closure functions. Historical record: **Verified on WSL:** 9/14 programs pass. Fixed since: empty container literals take slot kinds from their annotation (`Map[Str, List[Int]] = {}` values are now released; `coll_suite` and `regionbench` pass), and fresh container arguments to `append`/`insert` hand their reference to the slot instead of retaining twice. **R7b1:** generated per-type retain glue (`aegis.retain.<Type>`), box payloads retain their heap fields at creation, and constructed struct locals that never escape as values release their fields at scope exit (`release_struct_scope` + an escape scan allowing receivers/field and index bases). Linux gate now **12/14**: `stack_suite`, `set_suite`, `queue_suite` pass; remaining `arc_leak_suite` and `thread_stress` (leaks only - ASan reports no corruption). Struct values still copied between stack locations share handles without retaining, so unconditional release awaits retains at every copy site. With `tools/lsan.supp` suppressions for documented never-free allocations (strings `aegis_str_alloc`, `str_view`, boxes `aegis_box_alloc`), every current entry passes except `stack_suite`, `set_suite`, `queue_suite`. Those three fail on *inner containers inside intentionally never-freed boxed structs* (`Stack[T]`, `Set[T]`, `Queue[T]`; see abi.md "Leak policy": boxes intentionally never freed; no deep free). Reaching green requires either (a) amend abi.md leak policy + implement boxed reclamation / deep-free for boxed fields (removing policy suppressions), or (b) scope those entries' leak checks. Pre-existing at HEAD; not blocking W3.4. **ARC shipped:** every container `let` `[x]`; `lower_thread_spawn` `[x]`; `Stmt::Expr` discards `[x]`; `lower_closure_call` + `method_fns` fresh args `[x]`; `emit_release_temp`; **W3.4.** Remaining verified repros: **receiver temporaries** (`xs.slice(1,3).length()`, `m.keys().length()`); **`lower_method_call` / `lower_hof_*` inner temps** (inline closure + receiver + returned-fresh inside HOFs; `xs.map(|x|...);`); **interprocedural callee-freshness** (`let x = user_fn_returning_container()`, `let x = user_fn_returning_closure()`); expression `Stmt::Expr` covers only `expr_fresh_container`, which uses builtin name matching. **Next:** uniform caller-owned return + callee return analysis replacing `expr_fresh_container`; recursive expression temps; reclamation policy per above. **R9 slices 1-2 landed:** a fresh-return fixpoint over every container-returning method replaces the builtin name table for callee freshness (shared names stay conservative); closure returns hand the env slot one reference and release the closure's owned locals; struct fields initialized from containers take their own reference (the S2 supervisor test caught this hole); fresh temporaries with no local (container receivers of non-aliasing builtin methods, HOF closure operands) are adopted by the enclosing block's release set. `tests/e2e/arc_leak_suite.aegis` covers user-fn, closure-return, struct-field, receiver and HOF cases. **R9 follow-up:** the receiver whitelist is gone - whether a fresh temporary receiver is released now comes from the same freshness fixpoint (a fresh return cannot alias the receiver), and `tests/e2e/arc_temp_suite.aegis` replays the old W3.4 repros (discarded HOF results, inline closures, recursive methods, temp indexing, temp arguments) under LSan. S8 loop ARC sinking closed: the IR probe (`loop_body_arc_is_minimal`) shows a read-only loop alias takes no retain and a fresh per-iteration list is released exactly once - there are no redundant per-iteration ARC pairs left to sink. The never-freed strings/boxes policy item is served by the region runtime (R-5). **Runtime audit pass:** `StrBuf` backing buffers gained an explicit free path (`aegis_buf_free` + `StrBuf.free`, stdlib call sites freed); timer/actor/registry structures are no longer fixed-size; the callback registry is mutex-guarded; the PRNG and WS close code are thread-local. **Reclamation R-2/R-3:** containers carry slot kinds and deep-release their elements; boxes are refcounted with generated per-type drop glue and the LSan box suppression is gone (membench peak RSS 16.7 -> 8.7 MB). The remaining policy item is strings/views (arena or region design). **R-5.2:** the `region { ... }` statement landed (contextual keyword; a `region { ... }` expression form landed with block expressions, promoting its tail value at the boundary): the arena is popped on every exit path (block end, break, continue, return, `?`) and a conservative escape checker rejects values leaving the region into outer bindings/fields/containers, `return`, `emit`, `?`, `spawn`, handlers or closures (`regionbad.aegis`); scalar/read-only builtins still consume region values. Promotion is R-5.3: **first increment landed** - an escaping `Str` is copied to the global heap with the arena suspended (`aegis_str_promote`), keyed by value-expression identity (`NodeId`s repeat across separately parsed files); nested region trees are checked once, seeded from the outer taint state. Lists and maps of promotable element types promote too (kind-driven deep copy); named types, boxes and `Option`/`Result` at direct stores promote through per-type `aegis.copy.<Type>` glue (box header size + copy callback, runtime ABI 3); Ident call arguments promote too (adopted by the block when container), with a fail-closed check that every recorded promotion was applied; `Any` is still rejected. **A4:** `emit` arguments follow the same promotion rule, and a `?` error payload is promoted by the declared error type in its abort block (the compile-time region depth is restored on the ok path - a pre-existing bug where the region was popped on only one branch of `?`).

### R8 - Runtime robustness (fault reporting, safe accessors, server reliability)
- [x] Fault report ABI: `AEGIS FAULT [kind] detail` with request context; crash handlers (POSIX `sigaction` + `sigaltstack` + backtrace; Windows unhandled-exception filter + `CaptureStackBackTrace`); contract faults carry `file:line:col`; `Result`-returning `main` prints its error; checked division/remainder (zero divisor, `INT_MIN / -1`) instead of silent SIGFPE; null list/map guards.
- [x] Non-aborting accessors: `List.get(i)`, `Map.get(k)`, `Stack/Queue/Deque/Heap.peek_opt`; `thread_spawn` returns `Int` (spawn status).
- [x] HTTP server reliability: 30s connection timeouts, `413` at the 64 KiB read cap, CRLF sanitization of response headers, accept-error return code, thread-spawn failure handling, request context set around handlers.
- [x] S2 supervised HTTP service as a runtime builtin: `Http.serve` starts a worker pool (parent owns the listener, workers accept), restarts crashed workers with backoff + a 10-restart/60s circuit breaker, logs worker exits, and shuts down cleanly. POSIX workers are forked; Windows workers re-exec with an inherited listener (`Service.isChild`). `serve_inline` keeps the old loop; `serve_threaded` remains for shared-state apps. Verified `compiler/tests/supervisor.rs` on Windows + Linux (worker fault contained, server keeps serving).

## String/Char Performance (S-track, in progress)

- [x] S1 - Mutable StrBuf buffer primitive: `aegis_buf_*` runtime (new, reserve, append_char/str/int/float, to_str, clear, len, write_file); StrBuf rewritten to use it; `reserve` now actually reserves.
- [x] S2 - `Str.byte_at(i) -> Int` builtin: returns the byte value without allocating a 1-char Str.
- [x] S3 - Documentation: `byte_at` in string.md builtins table; StrBuf.md updated to mutable buffer.
- [x] S4 - Byte-level hot paths: JSON/CSV/encoding parsers modernized to byte_at + StrBuf; StrBuf.append_byte; benchmark wordfreq updated (1671ms -> 609ms).
- [x] S5 - String representation rework: `Str` is an `aegis_str*` (24-byte `{len, hash, data}` header + tail bytes, one allocation, no SSO since the header itself is heap-allocated); O(1) `.length()`, cached 64-bit FNV-1a hash for Map keys, content-interned constant literal headers, `aegis_str_data`/`aegis_str_from_cstr` boundary conversion (C still sees `char*`), all runtime string fns updated, prebuilt runtime ABI bumped to 2.
- [x] S6 - Zero-copy string views: substring/trim/split return borrowed 24-byte view headers over the parent's bytes (no byte copy; safe under the never-free policy). Length-based scanners (`memmem` search, `fwrite` print, bounds-parsed `to_int`) plus the termination-guaranteed `aegis_str_data` accessor make non-terminated interior views safe at every NUL-walking boundary; whole-string substring and no-op trim return the receiver. Debug bench: split_parse 65ms -> 42ms.
- [x] S7 - UTF-8 awareness: char_count, char_at, byte_index_of_char, to_lower_utf8/to_upper_utf8 ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â code-point APIs over byte-based length/s[i] (additive); Unicode 16.0.0 simple case tables generated by tools/gen-unicode-case.ps1 into compiler/runtime/unicode_case.inc; invalid bytes pass through leniently.
- [x] S8 - ARC loop optimization: avoid retain/release per iteration in tight loops.
    A borrowed container local that cannot outlive its source is a pure alias:
    no retain at the binding and no release at block exit (`can_borrow_local`
    plus an escape scan over the rest of the block - reassigning the alias,
    reassigning or index-releasing a source, or returning an expression that
    mentions the alias keeps the retain). Fresh loop iterables (list,
    enumerate, zip, map, and the map keys/values snapshots) are adopted by the
    block release set instead of leaking. IR gates in `tests/codegen_obj.rs`
    (`borrowed_container_local_skips_arc_in_loop`,
    `escaping_container_local_keeps_arc`), runtime cases in
    `arc_leak_suite.aegis`, and `borrow_loop` in `collbench.aegis`.
- [x] S9 - SIMD for char classification and case conversion (SSE2 ASCII fast paths
      in the C runtime, scalar fallback elsewhere): `char_count` scans ASCII runs
      16 bytes at a time (21ms -> 1-2ms on strbench), case conversion vectorizes
      ASCII runs and returns the receiver when nothing changes (66ms -> ~52ms;
      the rest is the never-free allocation, not the transform). Mixed/invalid
      UTF-8 still goes through the scalar decoder; boundary-width cases added to
      `utf8_suite.aegis`.
- [x] S10 - Data-path allocation removal: JSON/CSV hot paths on the S5/S6 runtime.
    `Jbuf.slice` is a zero-copy view; `string_raw` returns a view for unescaped
    strings and joins runs around escapes otherwise; `quote`/`to_string` append
    into one flat parts list (a single join, no per-level copies); CSV fields
    are views unless quoted/escaped, and `quote_field` no longer allocates one
    Str per byte. New `tests/e2e/databench.aegis` + `tools/bench-data.ps1/.sh`
    (K=7 medians): json_parse 374->309ms, json_serialize 409->215ms,
    csv_parse 203->77ms, csv_parse_encode 252->110ms.

## Stdlib Uplift (U-track, in progress)

Byte-level sweep of the existing stdlib onto the S5/S6 string runtime
(`byte_at`, zero-copy `substring` views, `StrBuf`).

- [x] U1 - pre-S5 idioms removed from the hot modules:
  `mathstr` predicates (`starts_with`/`ends_with` via views, `contains` via the
  runtime `index_of`), and its dead `index_of`/`substring`/`replace` Aegis impls
  (compiler builtins own those names);
  `http` byte scanners (`json_escape` runs, `ci_eq`, chunk-size hex, port,
  mime), view-based `substring`/`take`, `to_hex` without reverse concat,
  `decode_chunked` joined once, and `read_request` scanning the chunk
  terminator incrementally instead of re-joining per recv;
  `encoding` `append_byte` in every `StrBuf` byte path plus the `url_decode`
  uppercase-hex fix (it accepted only lowercase);
  `auth` constant-time compare, `path`/`yaml` byte scanners, `path.mkdir_all`
  on a `StrBuf`.
  Verified by the module suites (`mathstr`, `path`, `http_smoke`), encoding/
  yaml round-trip drivers, and the full e2e gate.
- [x] U2 - builder and lookup sweep:
  `http.response_text_ex` and `multipart_body` join one parts list instead of
  concatenating per header/part; `json.pretty` indents with `repeat` instead of
  a per-level concat loop; guarded double lookups collapse to one probe
  (`query_get`/`cookie_get`/`form_get`/`Set-Cookie` via `get_or`,
  `Lru.get`/`SortedMap.get` via `Map.get`), and the duplicated `contains` in
  `SortedMap.remove` is gone.
  Known issue found here: `Map.get` on a `Map[..., Json]` (a `Named`/enum
  payload) binds a corrupt value through `some(v)` - fixed in the runtime
  remediation: `.get` was re-encoding the already-slot-encoded map value
  through `to_slot64`, double-boxing enum payloads; it now uses the raw slot
  like the `m[k]` index path (`bind_suite` covers it and `json.get` is back to
  a single `Map.get` probe).

## Post-0.4 Implementation Program

The detailed execution plan for the nine requested areas is maintained in
`docs/src/internals/post-0.4-roadmap.md`. The workstreams are intentionally
ordered and release-gated:

1. Runtime correctness and remaining hardening
2. String/character performance
3. Core collections and shared-state ergonomics
4. Networking and HTTP maturity
5. Data and serialization depth
6. OS, process, and file-I/O depth
7. Security and cryptography
8. Observability and testing
9. Language and tooling gaps

Each workstream has milestones, acceptance gates, and explicit compatibility
requirements. MT6 (multi-threaded hot-swap) is explicitly excluded from this
program and remains a separate optional item.

## Optional Formalization and FFI Research

Formal language specification, typed CoreIR, a reference interpreter,
mechanized preservation/progress proofs, compiler validation, ownership proofs,
and the FFI alternatives study are intentionally **optional** and not release
blockers. The detailed plan is in
`docs/src/internals/formalization-roadmap.md`. Native FFI remains supported
while that research track evaluates explicit unsafe boundaries and generated
bindings; it is not being removed by default.

## Agent and Executable Reliability

The detailed reliability plan is maintained in
`docs/src/internals/agent-executable-reliability-roadmap.md`. It addresses the
gap between ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¦ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦ÃƒÂ¢Ã¢â€šÂ¬Ã…â€œcompiled/linkedÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â and ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€šÃ‚Â¦ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦ÃƒÂ¢Ã¢â€šÂ¬Ã…â€œfresh executable launched and validatedÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Â ÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã†â€™Ãƒâ€šÃ‚Â¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã¢â‚¬Â¦Ãƒâ€šÃ‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â¬ÃƒÆ’Ã†â€™Ãƒâ€ Ã¢â‚¬â„¢ÃƒÆ’Ã‚Â¢ÃƒÂ¢Ã¢â‚¬Å¡Ã‚Â¬Ãƒâ€¦Ã‚Â¡ÃƒÆ’Ã†â€™ÃƒÂ¢Ã¢â€šÂ¬Ã…Â¡ÃƒÆ’Ã¢â‚¬Å¡Ãƒâ€šÃ‚Â:

- AR1: fresh artifact and execution semantics
- AR2: runtime provenance and ABI validation
- AR3: Windows CRT/toolchain consistency
- AR4: strict native test execution
- AR5: runtime stress and sanitizer coverage
- AR6: package and installer validation
- AR7: agent corpus and workflow corrections

This is a release-reliability program. It does not replace language/runtime
feature roadmaps and does not claim that FFI or the C runtime are formally
verified.
