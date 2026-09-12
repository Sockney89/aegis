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

## Beyond

- Atomicity/WAL strengthenings and persistence for the daemon protocol.
- Native HTTP/IO/std.Collections surfaces per `spec.md`.
- Cross-file `import`/`@module` linking.
- Package tooling and a stable `llms-full.txt` artifact.