# Formalization and Foreign-Interop Roadmap

This is an **optional research track**. It is deliberately separate from the
active implementation roadmap because a mechanically verified language core is
substantially larger than normal compiler feature work.

The goal is not to claim that the current compiler is formally verified. The
current compiler is tested, contract-aware, and built around explicit trust
boundaries. This track would establish mathematically stated guarantees for a
smaller Aegis core and make the remaining compiler/runtime/FFI assumptions
explicit.

## Current Position

Today:

- The parser, semantic analyzer, monomorphizer, LLVM backend, and C runtime are
  separate implementation layers.
- `requires` and `ensures` are runtime assertions.
- `--verify` is a lightweight abstract interpreter for obvious contradictions
  and simple contract expressions; it is not a complete theorem prover.
- The C runtime, LLVM, target ABI, operating system, and arbitrary `extern "C"`
  functions are trusted implementation boundaries.
- FFI is useful for SQLite, operating-system APIs, TLS/crypto backends, and
  embedding, but it is not part of a pure-language safety theorem.

## Research Principles

- Keep the production compiler useful while the research core evolves.
- Prove a small language before attempting to prove the full language.
- Separate proved rules from trusted axioms in every document and diagnostic.
- Preserve the existing C ABI while evaluating safer foreign-call interfaces.
- Do not make formalization a prerequisite for ordinary Aegis releases.

## F1 - Aegis Core Specification

Define a deliberately small formal language containing:

- `Int`, `Bool`, `Float`, and `Str`.
- Structs with mutable fields.
- `List`, `Map`, `Option`, and `Result`.
- Functions and methods.
- `let`, assignment, conditionals, loops, and `match`.
- Contracts as typed runtime predicates.

Initially exclude FFI, threads, opaque handles, platform APIs, and the full C
runtime. Specify grammar, static typing, evaluation and error behavior,
mutation, container semantics, `Option`/`Result`, contracts, `old(...)`, integer
overflow, and byte-oriented string rules.

Deliverable: `docs/src/formal/core-language.md`, with examples tied to actual
Aegis syntax and an explicit list of trusted assumptions.

## F2 - Typed CoreIR

Introduce a typed intermediate representation between semantic analysis and
LLVM lowering. CoreIR should contain typed locals, explicit loads/stores,
basic blocks, terminators, retain/release operations, enum tags, calls,
contract checks, and explicit foreign-call nodes that the pure verifier rejects
initially.

Add a validator for type-compatible uses, definite initialization, valid block
targets, matching returns, ownership-operation structure, and well-formed
contract snapshots. The existing LLVM backend may initially consume CoreIR
without changing native behavior.

## F3 - Reference Interpreter

Implement a deterministic interpreter for pure CoreIR. Differential tests should
compare:

```text
Aegis source -> CoreIR interpreter result
Aegis source -> LLVM/native result
```

Compare returned values, output, contract failures, and defined errors. The
interpreter must not perform FFI, filesystem, environment, or subprocess work.

## F4 - Mechanized Core Proof

Evaluate Lean 4 first, with Coq or Isabelle as alternatives. Prove for the
selected core:

1. **Preservation:** evaluating a well-typed expression produces a value of its declared type.
2. **Progress:** a well-typed pure program evaluates, terminates, or reaches a defined runtime error.
3. **Pattern safety:** exhaustive matches do not reach an impossible arm.
4. **Option/Result safety:** payload extraction only occurs for the matching constructor.
5. **Contract-expression safety:** contract expressions type-check under the normal rules.

This proves the core model, not the production compiler.

## F5 - Ownership and ARC Model

Formalize owned and borrowed references, retain/release transitions, container
freeing conditions, and no-use-after-release invariants for the CoreIR model.
Treat strings separately because the production runtime has a special string
lifetime policy. Treat opaque handles as external resources rather than owned
values.

The C runtime is initially an implementation assumed to satisfy these
contracts; selected primitives may be verified later.

## F6 - Compiler Validation

Use a staged approach instead of attempting a complete LLVM correctness proof:

1. Validate every CoreIR module before backend lowering.
2. Differentially execute CoreIR and native output on generated inputs.
3. Add translation validation for selected CoreIR-to-LLVM functions.
4. Prove selected lowering rules for arithmetic, control flow, structs,
   `Option`/`Result`, matches, and contract checks.

LLVM, its optimizer, the target ABI, and machine code remain trusted until a
separate research effort justifies a stronger boundary.

## FFI Decision Track

Do not remove native FFI yet. Classify it as an explicit unsafe compatibility
boundary.

### FFI-A - Boundary Classification

Classify declarations as safe scalar calls, managed string calls, opaque
resource calls using `Handle[T]`, or raw unsafe calls involving callbacks,
pointers, out parameters, C structs, or variadic functions. Only the first
categories are candidates for a future safety theorem.

### FFI-B - Explicit Unsafe Surface

Evaluate an `unsafe extern "C"` annotation or equivalent. The goal is to make
the trust-boundary crossing visible without breaking the existing ABI.

### FFI-C - Generated Bindings

Evaluate an `aegis bind` workflow that generates declarations and C shims from
a binding description containing headers, libraries, signatures, ownership,
destructors, encodings, error conventions, layouts, and callback lifetimes.

### FFI-D - Alternative Compatibility Mechanisms

Evaluate native C ABI, generated C shims, JSON/RPC subprocesses, WebAssembly
components, and shared-memory protocols against real use cases. Rust should
use the C ABI or a generated protocol; Rust's native ABI is not a stable
foreign interface.

## Exit Criteria

- Written Core language specification.
- Validated typed CoreIR.
- Deterministic reference interpreter.
- Mechanized preservation/progress results for the selected core.
- Differential tests between CoreIR and native execution.
- Documented FFI trust model and compatibility recommendation.

## Explicit Non-Goals

- Proving LLVM, the operating system, or arbitrary C libraries.
- Making formalization a release blocker.
- Proving MT6 multi-threaded hot-swap as part of this track.
- Removing FFI before real use cases and safer alternatives are evaluated.
