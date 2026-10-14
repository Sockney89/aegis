Project Aegis: AI-First Programming Language

Vision

Aegis is a compiled programming language explicitly designed to be written by Large Language Models (LLMs) and AI agents. It prioritizes strict bounds, zero hidden state, token-efficient syntax, and machine-readable compilation loops over traditional human developer ergonomics. The goal is to eliminate AI hallucinations related to memory management, race conditions, and complex control flow.

Core Architectural Decisions

Backend Target: LLVM IR (Intermediate Representation)

Why: Provides industry-standard optimization passes, native machine code generation, and cross-platform support without needing to write a custom backend.

Compiler Host Language: Rust (Recommended)

Why: Using a robust language like Rust with the inkwell crate (a safe wrapper around LLVM C API) provides the necessary safety and performance for building the lexer, parser, and semantic analyzer.

Memory Model: Automatic Reference Counting (ARC) + Stack-by-Default

Why: Eliminates Garbage Collection (GC) pauses and complex borrow-checker graphs. The compiler will automatically insert retain and release calls in the LLVM IR.

Concurrency Model: Actor/Message-Passing

Why: No shared memory, no mutexes. AI agents cannot write race conditions if memory cannot be shared across threads.

Agentic Tooling First:

The compiler must have a --json flag. Instead of human-readable ASCII errors, the compiler outputs structured JSON containing the exact AST node ID, the violated constraint, and the suggested LLVM-compatible fix.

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