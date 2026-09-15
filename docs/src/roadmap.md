# Roadmap

The authoritative plan lives in `LANG_ROADMAP.md` (language-level) and
`ROADMAP.md` (project-level) at the repo root. This page summarizes the
feature axis only.

## L1 - core language (done)

Structs, impls, contracts (`requires`/`ensures`/`old`), loops, match,
Result/Option with `?`, the event loop (`emit`/`on`), state machines with
`transition`, and a deterministic formatter.

## L2 - expressiveness (done)

Sum-type destructuring (`ok(v)`/`err(e)`/`some(v)`/`none`), try-`?`
propagation, list/map iteration, richer examples (wordcount, graph,
sum-types).

## L3 - standard library (in progress)

- **L3a (done)** closures + higher-order list methods (`map`/`filter`/`fold`/
  `sort`) with C-runtime callbacks.
- **L3b (done)** sealed builtin impls: `impl Int`/`Float`/`String` with
  by-value self; `floor`/`sqrt`; `stdlib/mathstr.aegis` seed (`min`/`max`/
  `abs`, `starts_with`/`ends_with`/`contains`); arg type-checking with
  "expected T, got U" diagnostics.
- **L3c (done)** allocation-returning string builtins (`trim`/`split`/`join`)
  and the first Aegis collection (`stdlib/stack.aegis` with a native
  `List.pop()`).
- **L3d (done)** `Set` (Map-backed), `Queue` (List-backed); native
  `Map.remove` with backward-shift deletion.
- **L3e (done)** traits: named method sets with contract specs. Structs
  implement a trait via `impl Trait for Struct`; the compiler checks method
  presence, signature equality, and contract declaration (the trait's
  `requires`/`ensures` are the behavioral spec). Calls dispatch statically on
  the receiver's concrete type — no trait objects yet.
- **L3f (done)** more sealed-builtin stdlib methods: `List.contains(x)`,
  `List.index_of(x)`, `List.reverse()`, `String.to_upper()`, `String.to_lower()`,
  `String.repeat(n)` with semantic arg validation and a self-checked
  `tests/e2e/builtin_suite.aegis` (+ `builtinbad` negative).
- **L3g (done)** string interpolation: `"a {x} b"` with str()-able scalar/String
  holes (Int/Float/Bool/Str; containers rejected with a type diagnostic). A
  first-class `Expr::Interp` node round-trips through the S3 wire schema and the
  formatter; `\{`/`\}` escape literal braces. Lowering folds parts through the
  runtime `aegis_str_cat` helper reusing the `str()` conversion path.
  Self-checked `tests/e2e/interp_suite.aegis` (+ `interpbad` negative).
- **L3 gate (met)** every stdlib module is exercised by a self-checked suite
  running in CI; `tests/e2e/pipeline_suite.aegis` runs a filter -> map -> fold
  pipeline through `List` and threads the result through `Set`/`Queue`/`Stack`
  end-to-end.
- **Still open** trait objects / dynamic dispatch; trait contract-strength
  subsumeption.

## L4 - reuse, isolation & escape hatches (in progress)

- **L4a (done)** user generics: `struct Box[T]` with type parameters,
  instantiation with concrete type arguments (`Box[Int] { value: 42 }`),
  monomorphization pass that expands generic structs into concrete versions
  before semantic analysis and codegen. Struct names with type arguments are
  mangled for LLVM symbols. Formatter correctly outputs generic definitions
  and instantiations. Nested generic instantiations work (e.g. `Box[Box[Int]]`).
  Generic methods (`fn first[T](self, xs: List[T]) -> T`, called as
  `u.first[Int](xs)`) are monomorphized into concrete name variants whose
  params, returns, and `let` annotations are type-substituted; wrong arity or
  missing type args produce precise "no method ..." diagnostics, and composite
  args like `identity[List[Int]]` work.
  Generic impl templates (`impl Stack[T]`) implement a generic struct with its
  own type parameters: the monomorphizer clones one concrete impl per used
  instantiation, so the stdlib collections are generic (`Stack[T]`, `Set[T]`,
  `Queue[T]`) and serve Int *and* String elements. Concrete-arg impls
  (`impl Container[Int]`) stay hand-written; wrong impl arity is a compile
  error.
  Still open: generic traits, trait bounds/constraints.
- **L4b (done)** real modules: multi-file compilation (compiler accepts
  multiple .aegis files and combines them into a single program), `pub`
  visibility modifier for structs and fields (parsed, stored in AST, formatted
  correctly), and visibility enforcement during semantic analysis: cross-module
  struct construction, field access, and method calls require `pub` structs and
  `pub` fields (methods inherit the struct's visibility; same-module access is
  unrestricted). `import @<module>` requires the module to exist. Monomorphized
  generic instantiations keep their generic's module position, so visibility
  holds for generic types too. **Archive linking (L4):** `--emit-archive [path]`
  wraps the compiled program object in a static archive via `llvm-ar rcs`
  (GNU-format archives link with lld on both ELF and COFF); object/archive
  inputs (`*.o`, `*.obj`, `*.a`, `*.lib`) handed to `--emit-exe` with no source
  files go straight to the linker with the shim + runtime; mixing sources with
  objects is a usage error. The archive tool is `AEGIS_AR`, else `llvm-ar`
  beside clang (LLVM_SYS_221_PREFIX/LLVM_DIR), else on PATH.
- **L4c (done)** FFI: `extern "C" fn` declarations to call C functions from
  Aegis code. Extern functions are declared with C calling convention and
  linked at compile time. Supports primitive parameter and return types.

## L5 - scale (in progress)

- **L5a (done)** timers and scheduled events: `emit Event after <ms>` syntax for
  delayed events, runtime timer queue with platform-specific time functions,
  event loop integration with timer checking and sleep-wait.

- **L5b (done) actors:** `actor` types, `spawn Name { ... }` expressions that
  return opaque `Actor[Name]` handles, `send(handle, Event(args))` message
  delivery routed to a specific instance, and `on` handlers in actor impls that
  capture the target as `self`. Runtime owns a private heap copy per instance;
  events carry a target in the queue header. Plain `emit` of a message, `send`
  of a non-message, wrong-actor sends, and spawning non-actors are errors.

## Beyond

- Atomicity/WAL strengthenings and persistence for the daemon protocol.
- Native HTTP/IO/std.Collections surfaces per `spec.md`.
- Cross-file `import`/`@module` linking.
- Package tooling and a stable `llms-full.txt` artifact.