# Roadmap

The authoritative plan lives in `LANG_ROADMAP.md` (language surface, the L/M tracks)
and `ROADMAP.md` (project/toolchain, the S-track) at the repo root. This page
summarizes the feature axis only.

## L1 - Observable programs (done)

`print`/`println`, `str(...)`, String `+` concatenation and `{expr}` interpolation,
`argc()`/`arg(i)`, and `--emit-exe` (one command to a native executable).

## L2 - Completed core (done)

`if`/`else if`, `while`, `loop` (bare / range / list / string), `match`, sum-type
destructuring (`ok`/`err`/`some`/`none`), `?` propagation, short-circuit `&&`/`||`,
compound assignment, `const` globals.

## L3 - Abstraction & stdlib (done)

- **L3a** closures + higher-order list methods (`map`/`filter`/`fold`/`sort`).
- **L3b** sealed builtin `impl Int`/`Float`/`String`; `floor`/`sqrt`; math seed.
- **L3c** allocation-returning string builtins (`trim`/`split`/`join`), `Stack`.
- **L3d** `Set` / `Queue`; native `Map.remove`.
- **L3e** traits (static dispatch), trait objects (dynamic dispatch), and
  contract-strength subsumption.
- **L3f** `List.contains/index_of/reverse`, `String.to_upper/to_lower/repeat`.
- **L3g** string interpolation with str()-able holes.

## L4 - Reuse, isolation & escape hatches (done)

- **L4a** user generics (structs, methods, traits, bounds) with monomorphization.
- **L4b** real modules: multi-file compilation, `pub` visibility enforcement, and
  archive linking (`--emit-archive`).
- **L4c** FFI: `extern "C"` declarations.

## L5 - Scale (done)

Timers (`emit ... after`), actors (`spawn`/`send`/`on`), and optional static contract
verification (`--verify`).

## M1-M7 - Standard library (in progress)

- **M1-M6 (done):** numeric conversions + math/transcendentals; string deepening;
  file IO + stdin; time + randomness; map enumeration + `List.slice`; and the
  dungeon-adventure flagship.
- **M7 (planned):** data packages — JSON parse/serialize, `Deque`, richer `Map`
  keys/iteration, a string-format module, and hashing.

## L6-L9 - Surface & depth

- **L6** ergonomics & formatting: **multi-line struct/collection literals (done, L6a)**,
  **format specifiers `"{x:.3f}"` + `Float.format`/`Int.pad` (done)**, **`main -> Result[Empty, E]`
  with explicit exit codes (done)**, **`**` power sugar (done, desugars to `.pow()`)**.
- **L7** sum types & pattern depth: user-defined enums, exhaustive `match`,
  guards/nested patterns.
- **L8** iteration & capture: **`loop (k, v) in map` (done, L8a)**,
  container-capturing and nested closures; an iteration protocol for user types.
- **L9** numeric widths & casts: `i8`..`u64` / `f32` with explicit conversions.

## S-track - toolchain

Phases 0-4 and S1-S6 are done (formatter, C-WAL, wire schema, materialization, live
symbols, daemon + WS); `aegis-mcp`, `aegis-ws` and packaging sit on top. **S8**
(session continuity across `eos`) and **S9** (single-command FFI linking) are planned.
S7 (compiler-as-a-service) remains optional and undecided.

See `LANG_ROADMAP.md` and `ROADMAP.md` for the full catalogues.
