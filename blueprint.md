# Project Aegis: AI-First Programming Language

> **Historical origin draft.** Current contract lives in `LANG_ROADMAP.md`,
> `ROADMAP.md`, `AGENTS.md`, `docs/src/internals/`, `public-docs/src/`, and the
> compiler + tests. This document preserves original pillars; corrections below
> track verified current reality.

## Vision

Aegis is a compiled programming language explicitly designed to be written by Large Language Models (LLMs) and AI agents. It prioritizes strict bounds, zero hidden state, token-efficient syntax, and machine-readable compilation loops over traditional human developer ergonomics. The goal is to eliminate AI hallucinations related to memory management, race conditions, and complex control flow.

## Core Architectural Decisions

**Backend Target: LLVM IR (Intermediate Representation)** - industry-standard optimization, native machine code, cross-platform (x86_64-pc-windows-msvc COFF + x86_64-unknown-linux-gnu ELF today).

**Compiler Host Language: Rust + inkwell** - lexer, parser, semantic, codegen, runtime C linked by a clang-compatible driver.

**Memory Model: ARC + stack-by-default with an explicit never-free policy** - original intent: inject retain/release + scope-end release for values that escape, no GC pauses, no borrow checker. **Verified current truth:** containers `List`/`Map`/closures are refcounted; `let`-bound containers release at scope end (W3.4 shipped); **strings are immutable and never freed; boxed structs/enums are intentionally never freed; `aegis_list_free` frees only slots; no deep-free anywhere**; documented in `docs/src/internals/abi.md`. Known reclamation + expression-temporary + callee-freshness gaps recorded `ROADMAP` R7.

**Concurrency Model: Actor-first + optional shared state** - original intent "no shared memory, no mutexes." **Current truth:** single-threaded deterministic by default; actors `spawn`/`send`/`emit`/`on` + event loop; opt-in `--threads`, `thread_spawn`, `SharedList`/`SharedMap`/`SharedQueue`, `Channel`, condvars, `serve_threaded`, atomic ARC; mutexes used *inside* runtime/`Shared*`, not spelled in source; **no shared memory by default**, shared mutation opt-in; **MT5** rejects mutable globals + mutable captures; plain containers are not automatically safe across threads. **W3.4** verifies shared-collection stress + TSan.

**Agentic Tooling First** - `--json`, node IDs + suggested fixes; `aegis-fix`, `aegis-daemon`, `aegis-mcp`, streaming, formatter, MCP corpus, AR1-AR7 reliability; `aegis` CLI.

Cross Compilation & Distribution:

Modeled on rustc. A `--target <triple>` flag selects the codegen target (effective target = CLI > `AEGIS_TARGET` > host), so emitted objects follow the requested target's format (COFF/ELF) and ABI. The C runtime is distributed as prebuilt per-target objects (no `runtime.c` at link time), so Aegis can ship without source; the final link is run on the host by a target-appropriate linker (`link.exe`/`lld-link`, mingw, or `clang --target=`). First supported pair: x86_64-pc-windows-msvc and x86_64-unknown-linux-gnu.

OpenCode Development Roadmap

OpenCode should approach building Aegis in the following phases. This document should be updated as the architecture evolves.

Phase 1: Lexer & Parser (The Frontend)

Define the token set (keep keywords minimal).

Implement a parser that builds the Abstract Syntax Tree (AST).

Key challenge: Ensure the parser strictness. No ambiguous grammar. Formatting must be strictly enforced at the AST level (one way to format).

Phase 2: Semantic Analysis (The Sandbox)

Type Checker: Implement strict structural typing. No implicit casting.

Contract Resolver: Implement the logic to parse requires and ensures preconditions and postconditions, converting them into runtime panics or verifiable LLVM assertions.

State Machine Enforcer: Validate that state transitions are valid at compile time.

Tag-based Module Resolution: Map @module tags to a flat namespace registry.

Phase 3: LLVM IR Generation (The Backend)

Map Aegis AST nodes to LLVM IR instructions.

Implement the ARC (Automatic Reference Counting) logic: inject reference increments on assignment and decrements on scope exit.

Implement the built-in Event/Message loop (runtime generation).

Phase 4: The Agentic Loop Interface

Build the JSON error emitter.

Create a simple test suite where an LLM is fed a broken Aegis file and uses the JSON compiler output to auto-fix the code in a single loop.