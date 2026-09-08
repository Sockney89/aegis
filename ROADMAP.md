# Aegis Project Roadmap

Living roadmap for the Aegis AI-first programming language and its streaming compiler daemon.
Status legend: `[x]` implemented, `[ ]` planned, `[~]` partial / in progress.

---

## Phase 0 - Toolchain & Project Scaffolding

- [x] Rust toolchain installed (rustc 1.98.1, cargo 1.98.1, edition 2024)
- [x] Cargo project scaffolded at `compiler/` (binary "compiler")
- [x] Project layout: `compiler/src/{main,token,lexer,ast,parser,frontend_tests}.rs`, `examples/demo.aegis`
- [x] Example program `examples/demo.aegis` covering module tags, state machines, contracts, emit, loops, if/else
- [ ] LLVM runtime installed & matched to inkwell feature pin (user is installing manually; version 22.1.8 being installed)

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
- [ ] Stable NodeID on every AST node (needed by --json errors and C-WAL; see Streaming Phase 5)

### 1.4 Parser (`compiler/src/parser.rs`)
- [x] Top-level item parser: `@module`, `import @module`, struct, impl (+ optional `@ State`), state
- [x] Newline-terminated statements (no required semicolons; strict one-statement-per-line)
- [x] `loop` infinite, `loop item in items` iteration, break/continue
- [x] `if/else` incl. else-on-next-line, `match` with arrow arms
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

- [ ] Module registry: flat namespace keyed by @module tags, import resolution
- [ ] Type checker: strict structural typing, no implicit casting (Option/Result/List/Map)
- [ ] Variable/scope analysis, mutable-vs-immutable enforcement
- [ ] Contract Resolver: requires/ensures into verifiable assertions (runtime panics / LLVM asserts)
- [ ] State Machine Enforcer: validate `transition()` calls against declared state graph at compile time
- [ ] Result handling enforcement: compiler halts on unhandled Error value
- [ ] Symbol Table foundation with Unresolved placeholder entries (feeds Streaming Phase 6)

## Phase 3 - LLVM IR Generation (The Backend)

- [ ] map Aegis AST -> LLVM IR (inkwell, version-locked to installed LLVM)
- [ ] ARC injection: retain on assignment, release on scope exit
- [ ] Built-in Event/Message loop runtime generation
- [ ] `--json` structured error emitter (node ID, violated constraint, suggested fix)
- [ ] End-to-end compile of demo.aegis to native object

## Phase 4 - Agentic Loop Interface

- [ ] Agentic fix loop: feed a broken .aegis file, consume --json output, auto-repair in a single loop
- [ ] Test suite of intentionally-broken programs with expected JSON diagnostics

## Streaming Compiler Extension

### S1 - Deterministic Formatter (prerequisite for S4, S5)
- [ ] AST-to-source formatter, canonical "one way to format" output
- [ ] Round-trip property test: format -> reparse -> identical AST

### S2 - C-WAL
- [ ] Log store: length-prefixed JSON records, monotonic TX IDs, atomic append
- [ ] Replay on crash (torn-tail tolerance)
- [ ] `ROLLBACK TO TX_ID_N` (truncate + replay from scratch)
- [ ] `.aegis/` gitignored (root-level)

### S3 - JSON AST Wire Schema
- [ ] serde derive on AST nodes + NodeID assignment
- [ ] Schema version field; chunk = one top-level Item

### S4 - Materialization
- [ ] Materialize pass: group by @module into `src/<module>.ag`, untagged -> `src/root.ag`
- [ ] EoS-gated materialization + explicit `SYNC` snapshot

### S5 - Live Symbol Table & EoS
- [ ] Live Symbol Table with Unresolved placeholders; non-fatal resolution warnings
- [ ] SUSPENDED state freeze with missing-implementation list
- [ ] EoS validation: unresolved symbols + cross-module requires/ensures

### S6 - Daemon
- [ ] `--daemon` WS server (single-writer compile thread)
- [ ] Stream ingestion + immediate non-fatal diagnostics
- [ ] --- / EoS / SYNC / ROLLBACK command verbs

## Open Decisions

- Q1 Wire format: JSON AST (default) vs canonical source text chunks
- Q2 Formatting strictness enforced at ingestion vs only at materialization
- Q3 Daemon primary platform (Windows assumed)
- Q4 [RESOLVED] Repository layout: nested `compiler/.git` removed; single repo at project root with root `.gitignore` (`/compiler/target`, `/.aegis/`)

## Build & Verify Commands

- `cargo build` (in `compiler/`)
- `cargo test` (13 tests)
- `cargo run -- ..\examples\demo.aegis`

See `DEPENDENCIES.md` for full environment reproduction.