# Aegis Language Roadmap (L-track)

Evolution of the **language surface itself** — types, expressions, builtins, abstraction
mechanisms. Complements `ROADMAP.md` (S-track: toolchain, frontend, backend, streaming,
daemon). Each L-level assumes the S-track gates of the levels it builds on (zero-warning
build, green test suite, `tests/e2e.ps1`, daemon/streaming compatibility: every new
construct must stay serializable as S3 wire chunks so the streaming story never forks).

Status legend: `[x]` implemented, `[~]` partial / in progress, `[ ]` planned.

---

## Where the language stands today (post-S6)

**Supported:** Int/Float/Bool/String; user structs with `mut` fields; `List[T]`,
`Map[K,V]` (Int/Bool/String keys), `Option[T]`, `Result[T,E]` with `ok`/`err`/`some`/`none`
constructors and slot-encoded payloads; methods with implicit `self`;
`requires`/`ensures` with `old(...)` (runtime-asserted); `state` machines with gated
`impl X @ S::V`, `self.transition`, `self.state`; `emit` + inline `on` handlers drained
by a generated `aegis_main` event loop (`--main X::m`); `let`/`let mut`, assignment,
`if`/`else`, `loop {}`, `loop item in list {}`, `loop i in a..b`, `while`,
`break`/`continue`, `match` (Int/Bool/String literals, state-variant paths, ok/err/some/
none destructuring, trailing catch-all binding); **block scope** (every branch, loop
body and match arm is its own lexical scope: a block-local `let` does not escape and an
inner `let` may shadow an outer one, whose binding is restored after the block);
short-circuit `&&`/`||`, compound
assignment, `?` propagation; `region { ... }` arena scopes (statement-only,
conservative escape checking); `const` globals; arithmetic/comparison/logical/bitwise
operators;
method/field/index access; list/map/struct literals; refcounted containers +
string comparison in the C runtime; host-native objects (`x86_64-pc-windows-msvc`
COFF on Windows, `x86_64-unknown-linux-gnu` ELF on Linux; IR text dump available);
multi-file compilation with `pub` struct/field visibility enforced across
`@module` boundaries (same-module access unrestricted).

**Added since (L1 - observable programs):** `print`/`println`, `str(...)` conversion,
String `+` concat, `argc()`/`arg(i)`, `--emit-exe` one-command link to a native
executable (default entry via a `main` method), and a fixed bare-`loop` lowering.
`examples/hello.aegis` and `examples/fizzbuzz.aegis` run with zero hand-written C.

**Not yet (current `[ ]` / `[~]`):**
- C interop: C unions; `char**` callback payloads; passing C-layout structs *into*
  `export fn`. Open interop work on the I-track.
- `H7` `[ ]` (optional, hardware-dependent); `MT6` `[ ]` (excluded by
  decision from the post-0.4 program).
- **S8** retain/release loop optimization `[x]` (borrow elision + IR probe
  proving no redundant per-iteration ARC remains) + **S9** SIMD `[x]` (SSE2
  ASCII fast paths for `char_count` and case conversion, scalar elsewhere;
  `char_count` 21ms -> 1-2ms on strbench, case map is allocation-bound); **R7**
  `[x]` reclamation policy (Linux leak gate **LEAK PASSED, 14/14**; see `ROADMAP`);
  region value promotion out of a region (R-5.3) `[~]` (promoted: `Str`,
  containers of copyable elements, structs, enums, boxes, `Option`/`Result` at
  direct stores, Ident call arguments, `emit` arguments, `?` error payloads,
  region-expression tails;
  `Any` is not promotable by design: it carries no runtime kind, so an escape
  cannot be copied soundly - see `docs/src/internals/string-reclamation.md`).
- **Shipped `[x]`** (was mislisted stale; see L3/L4/L6/L7/L8/L9 + L-track +
  MT-track): closures; traits (static + dynamic dispatch + bounds);
  generics + monomorphization; module visibility + multi-file +
  archive + `pub`; multi-line literals; format specifiers; `**`;
  `Result`-returning `main`; user enums + exhaustive `match` + pattern depth
  (guards, ranges, `|`, nested payloads); sized numeric widths `i8..u64` + `f32`;
  formatter; S3 wire round trip; `Result[T,E]` / `Option[T]`; `while` + `loop`.

**Interop (I-track, SQLite as proving ground) landed through I9.** `extern "C"`
spans C scalar widths + `Handle`, `Str`/`char*`, out-params, function-pointer
callbacks, C-layout structs by-value + `out` + returns, `i32`, etc. `export fn`.
The **SQLite FFI** milestone in `ROADMAP` and the W5.1 database facade landed:
`stdlib/db/db.aegis` defines `DbDriver` plus the `Db`/`Stmt`/`Rows` facade, and
`stdlib/db/sqlite.aegis` is the reference driver.

**Concurrency.** Single-threaded deterministic execution by default; actors
(`spawn` / `send` / `emit` / `on`, timers, event loop). Opt-in parallelism
(`--threads`, `thread_spawn`, `SharedList` / `SharedMap` / `SharedQueue`,
`Channel`, condvars, `serve_threaded`, atomic ARC). MT1-MT5 + MT7-MT9 `[x]`;
MT6 `[ ]` (excluded by decision from the post-0.4 program - multi-threaded
hot-swap is not scheduled). Runtime uses mutexes internally; no mutex spellings in source for
shared-state `Shared*`. **No shared memory by default**; shared mutation opt-in.
MT5 rejects mutable globals + mutable captures; plain containers are not
automatically thread-safe. The old L-track concurrency non-goal is superseded by
the optional **MT-track**; it remains true for single-threaded builds. **W3.4**
verifies shared-collection stress + TSan. **Fault contract:** recoverable
failures are `Result`/`Option` (compiler-enforced); fatal faults print
`AEGIS FAULT [kind]` with context and terminate the process, or a supervised
worker process. `Http.serve` runs an S2 process-worker pool by default
(`serve_inline` for the old loop). Indexing is fatal, `.get` returns `Option`.

**Ceiling:** contract-checked, state-machine/event programs with generics, traits
(static + object dispatch), closures, modules, actors + optional shared-state
threading + verified runtime (R-track), full FFI (I9; remaining gaps), S-track
string runtime + docs, and a growing Aegis stdlib; one-command native builds +
agentic repair + formatter + MCP; run on Win/Linux. Remaining depth: match-as-
expression, broader patterns + map keys + `Deque`, reclamation policy (R7),
HTTP client streaming bodies, S9, MT6, H7 + the H5 residual limits,
C unions + `char**` + `export fn`-into-C-structs.

---

## I-track - Interop & Foreign Code (traction priority)

The fastest road to adoption: a language is useful when it can reach the ecosystems
around it. L4c gave us `extern "C" fn` over scalar/string/list/struct boundaries;
this track makes C interop genuinely good enough for real libraries (SQLite, zlib,
libcurl, win32, POSIX). Because Rust, Zig, C++, Go and D all speak C ABI, the same
machinery reaches those ecosystems too (see the Rust assessment below). Each item is
exercised by an e2e fixture linked against a real external library.

- [x] **I1 - Sized integer widths (pulls L9 forward).** `i8/i16/i32/u8/u16/u32/u64/f32`
      with explicit conversions (`as` or `to_i32()`), so C signatures match exactly —
      the L9 gate is already "an FFI binding with a C function taking `uint32_t`".
      — DONE (I1): the eight sized widths are first-class `RType`s that parse as
      `Type::Named("i8")`... (no wire change) and map to native LLVM types in
      `basic_ty` (`u32`→i32, `u64`→i64, `f32`→f32), so struct fields, method
      params/returns and `extern "C"` signatures cross the boundary at the exact
      C width. Container/event slots keep the i64/f64 ABI: `to_slot64` sign- or
      zero-extends into the slot and `from_slot64` truncates back. Arithmetic,
      comparison (signed vs unsigned div/rem and <,<=,>,>=) and unary neg run at
      the native width with wrap semantics. Explicit conversions are compiler
      builtins on any numeric receiver — `to_i8()..to_u64()/to_f32()/to_int()/
      to_float()` plus the `to_i64`/`to_f64` aliases — lowered through a single
      `coerce_numeric` (widen/truncate, int↔float with signed/unsigned selects).
      Literals coerce ergonomically: `let x: u32 = 5` and `c + 1` (a literal
      operand adopts the other side's width), matching the declared-context rule
      in `types_compatible`; mixing widths without a conversion is a precise
      error (`arithmetic op Add needs matching numeric operands, got I32 and
      I16`). `print`/`str()`/`println` widen sized values before the i64/f64
      runtime helpers. Verified by `tests/e2e/width_suite.aegis` (widths,
      conversions, wrapping, f32 round-trip, comparisons — self-checked
      "width suite OK") + `widthbad.aegis` negative + the I1 FFI gate
      `width_test.c` (`uint32_t aegis_width_u32(uint32_t)` round-trips
      `4294967295` with no shim), wired into both e2e gates, 4 semantic unit
      tests, and a clean formatter round-trip sample. Still open: hex/typed
      literal suffixes and u64-range literals (the lexer caps at i64).
- [x] **I2 - Opaque handles.** A `Handle` type that can hold `sqlite3*`, `FILE*`,
      `HWND` without being dereferenceable from Aegis — created only by an extern
      return or out-param, passed back into extern calls, compared for equality.
      Preserves the "no raw pointers / no unsafe" guardrail: the handle is opaque
      and the C side owns memory (the `Actor[Name]` handle is the proven pattern).
      ✓ DONE (I2): `Handle[Tag]` (a phantom tag that is never resolved or
      declared, so `Handle[FILE]` and `Handle[sqlite3>` cannot be mixed) is one
      pointer wide end to end - extern param, extern return, local, struct field -
      and lowers to a raw LLVM pointer. `null` is the null pointer, valid only in
      a handle context (`let h: Handle[Db] = null`, an argument, a comparison);
      binding one without an annotation is rejected so a null local can never be
      passed where any handle fits. `==`/`!=` compare identity (pointer `icmp`),
      ordering is rejected, and field read/write through a handle is a distinct
      `[opaque]` diagnostic. Wire schema 3. 10 semantic + 3 frontend + 1 wire
      unit tests, `handle_suite.aegis` + `handle_test.c` round-tripping a real
      `malloc`'d C struct, `handlebad.aegis` negative, both e2e gates, and a
      clean formatter sample. Still open: handles in `export fn` signatures (the
      export ABI is still scalar-only) and handles as generic type arguments.
- [x] **I3 - Out-params / address-of.** `out` (or `&`) in extern signatures so
      `sqlite3_open(path, out db)` and `sqlite3_prepare_v2(db, sql, -1, out stmt, 0)`
      compile: the compiler allocates a slot, passes its address, and binds the
      callee's write into a fresh Aegis variable. This is the biggest ergonomic
      unlock for C APIs — every handle-creating function is an out-param.
      ✓ DONE (I3): an extern param declared `out name: T` lowers to `T*` — the
      declaration emits a plain pointer argument, and a call sites passes an
      `out name` argument: the compiler allocas a slot of `T`, hands the callee
      its address, and after the call binds `name` (a mutable local) into scope
      for the following statements (statement-level, the sqlite idiom). Out
      inner types are restricted to what has a width-matched slot - scalars,
      `Str`, `Handle[Tag]` - so a `u32` out slots `uint32_t*` exactly (I1) and
      `out msg: Str` slots `char**` for fetch-last-error getters. `out` is a
      context-sensitive marker, not a keyword: `let mut out = ""` and `return out`
      still work unchanged (stdlib compiled verbatim). Guards: a plain value
      passed to an out param, an `out x` on a non-out param, `out` on method or
      export-fn params, a stray `out x` outside a call, an out var read before
      its call's statement, and non-slot out types (`out xs: List[Int]`) are all
      rejected with precise diagnostics. Wire schema 4. 9 semantic + 3 frontend
      unit tests, `out_suite.aegis` + `out_host.c` (db-open / pair / u32 / Str
      write-backs), `outbad.aegis` negative, both e2e gates, and clean + dirty
      formatter samples. Still open: `&` address-of of an *existing* local, and
      READing an out-bound variable inside the same statement as its call (the
      binding lands after the enclosing statement).
- [x] **I4 - C-string marshaling.** Automatic `Str` ↔ `char*` at the boundary:
      `aegis_str_cstr` (NUL-terminated copy on the way out) and
      `aegis_str_from_cstr` (scan + copy on the way in, declared `-> Str`), so
      `sqlite3_exec(db, sql, 0, 0, out errmsg)` needs no shim and `errmsg` reads
      back as an Aegis `Str`.
      ✓ DONE (I4): every `-> Str` extern result and every out-Str readback is
      snapped through `aegis_str_from_cstr` (vector `call` inserted by codegen
      around the raw `char*`) into an owned Aegis String. This is the missing
      ownership half of the boundary: a C `char*` is at best transient
      (`sqlite3_column_text` is only valid until the next call on the
      statement; `sqlite3_errmsg` is only valid until the next sqlite3 call),
      and a copy is what makes it a durable local. A NULL C string reads back
      as `""`, so `c_maybe_null(0) == ""` composes instead of crashing the
      string len.       On the way out nothing changes: normal `Str` params still
      cross zero-copy (S5: codegen lowers each Str arg through
      `aegis_str_data`, a borrowed NUL-terminated view of the `aegis_str*`,
      so C still receives a `char*`); `aegis_str_cstr` remains the declared
      `-> Str` intrinsic (now an Aegis-visible snapshot of a Str) for tests
      that pin the boundary. The two intrinsic symbols are excluded from the
      automatic return copy so calls to them never double-marshal. Runtime
      strings (`aegis_str*`, S5) are never individually freed, so the
      marshaled snapshots cost one leak per crossing exactly like every other
      runtime string. 1 codegen unit test
      (IR shows the `aegis_str_from_cstr` calls on return + out readback),
      `cstr_suite.aegis` + `cstr_host.c` (snapshot survives buffer mutation,
      NULL -> "", out-Str readback survives a buffer wipe, `aegis_str_cstr`
      round trip), both e2e gates, and a clean formatter sample. With I2+I3
      the sqlite surface is now reachable: `sqlite3_open(path, out db)`,
      `sqlite3_prepare`/`step`/`bind`, and text columns via `-> Str`.
- [x] **I5 - Function-pointer params / callbacks.** Extern signatures may accept a C
      function pointer; an Aegis method or closure marshals to a `(i64 env, ...)`
      trampoline (reusing the L3 closure ABI). Enables `sqlite3_exec` row callbacks
      and `sqlite3_create_function` UDFs, with a stable registry so captured env
      blocks outlive the C call.
      ✓ DONE (I5): cb-signature params/ret must be C-scalars (Int/Float/Bool/
      i8..u64/f32, ret also Empty -> void) or Str (snapshotted via
      `aegis_str_from_cstr` inside the thunk); callback args are closure literals
      only, type-checked against the declared `fn(...) -> R`. Each call site
      generates `@aegis.lambda.N` (the closure) + `@aegis.cb.N` (a real C-ABI
      thunk with the declared signature), does `aegis_registry_set(thunk, env)`,
      and passes the thunk address. The thunk recovers the env from the registry
      by its own address (static table, 256 slots), reads the closure fn from env
      slot 0, converts C args to i64 slots, indirect-calls the closure, and
      converts the slot result back (Empty -> void). Captured env blocks stay
      registered for the whole program, so a callback may fire after its call
      returns (`cb_store`/`cb_fire` in the suite). Signatures must match exactly
      (precise diagnostic), non-lambda cb args and non-scalar signatures are
      rejected. 4 semantic unit tests + 1 codegen IR snapshot test,
      `cb_suite.aegis` + `cb_host.c` (zero-capture, capturing, env reuse,
      fire-after-store, Float, Str param), `cbbad/-2/-3.aegis` negatives, both e2e
      gates, and a clean formatter sample. Still open: methods/curried closures as
      callbacks, Handle/container cb params, and `char**` row-callback data
      (slated with I6).
- [x] **I6 - Struct ABI (`#[repr(C)]` equivalent).** Extern structs with explicit
      field layout, passed by value or pointer; needed for `struct stat`, win32
      structs, and system headers generally.
      ✓ DONE (I6): `extern struct Name { f: T, ... }` declares a C-layout struct.
      Fields are C scalars (Int/Float/Bool/i8..u64/f32), `Handle[T]`, or nested
      extern structs only (no owned containers, no `mut`/`pub`); layout is C's
      natural packing (clang/MSVC field sizes, no `long` under win64 — host code
      uses `long long`). The struct crosses the extern boundary BY VALUE as a
      param (win64 passes aggregates >8B by reference so it becomes a `ptr`,
      SysV passes up-to-16B aggregates by value) and by pointer through
      `out name: T` (a `Point*`/`struct stat*` slot the C callee writes; the
      fresh I3 slot is read back). C-struct returns by value landed in I9;
      non-extern structs may not nest inside them, and the struct must precede
      its first use. Pointer fields from real headers work through
      `Handle`/`null` (e.g. `struct _Node*`), and u32-fields on win64 use
      `unsigned`/`uint32_t` host-side. 5 semantic unit tests + 1 codegen IR
      snapshot test (win64 `ptr`/SysV `{ i64, i64 }` split), `struct_abi.aegis`
      + `struct_host.c` (by-value pairs, nested Box, field writes, out-Point,
      Handle-chain `Node`, `struct stat`-shaped out-Stats), `structbad/-2/-3/-4`
      negatives, both e2e gates, and a clean formatter sample. C-struct returns
      by value (sret/register ABI) landed in I9. Still open: C unions, `char**`
      callback payloads, and passing C structs *into* `export fn` (embedding host
      side).
- [x] **I7 - Single-command FFI linking (promotes S9).** `--emit-exe` accepts
      `.aegis` sources *together with* object/archive/C inputs and library flags
      (`-l sqlite3`, `-L <dir>`, vendored `sqlite3.c`, `AEGIS_LIBRARY_PATH`); one
      command from source to a running program linked against a real library.
      — DONE: mixing is allowed with `--emit-exe` (a usage error otherwise),
      `-l`/`-L` pass through to the final clang/lld link, `AEGIS_LIBRARY_PATH`
      dirs are appended as `-L` search dirs, and a `.c` input is compiled at the
      link step. Gates: `tests/link_cli.rs` (6 tests: mixing/-l usage errors,
      single-invocation C source, object, `-L`+`-l` archive, `AEGIS_LIBRARY_PATH`,
      pure link mode) + e2e single-command/`-l`/env fixtures in both gates
      (`extern_single`, `extern_mixobj`, `extern_arch`, `extern_env`).
- [x] **I8 - Aegis as a callable C library.** `--emit-lib`/`--emit-dylib` exposing
      `export fn` entry points so C/Rust/Zig hosts embed Aegis — the reverse
      direction, and the natural host for the streaming daemon story.
      — DONE: `export fn name(params) -> Ret { ... }` declares a host-callable
      entry point whose external symbol is the Aegis name verbatim (no
      `aegis_` mangling), restricted in v1 to the C-marshalable scalars
      (`Int`, `Float`, `Bool`, `i8..u64`, `f32`, plus void); bodies may call
      methods and `extern "C"` functions, but export fns are not yet callable
      from Aegis code (no recursion across the boundary). `--emit-lib` writes a
      static archive (`.lib`/`.a`) holding the Aegis object alone, so the host
      supplies `main` and links `runtime.c`; `--emit-dylib` links the object with
      `runtime.c` into a shared library (`.dll`/`.so`) and, on Windows, emits the
      matching import library (`.dll` -> `<base>.lib` via `llvm-dlltool`, since lld
      cannot link a raw DLL). Neither mode synthesizes a default `aegis_main`;
      pass `--main` explicitly if the host wants a library entry point. Sources
      may mix with object/C inputs for either mode, while `-l`/`-L` apply to
      `--emit-exe`/`--emit-dylib` only (a static archive has no link step).
      Gates: `tests/emit_lib.rs` (8 tests: usage errors, non-scalar/duplicate
      rejection, archive contents + default name, static host call-through,
      dylib + import-lib host call-through) + e2e `export_lib` (static and
      dylib hosts printing `export lib OK`) and `exportbad` fixtures in both
      gates. Wire schema bumped to 2 for the new `ExportFn` item variant.
- [x] **I9 - C-struct returns by value.** An `extern "C"` fn may return an
      `extern struct` by value (closing the I6 deferral), so C functions shaped
      `struct Point make(void)` are callable directly instead of via `out`.
      — DONE: the return type may be a C-layout `extern struct`; a non-extern
      Aegis struct return is still rejected (compiler-defined layout) with
      `... may return only a C-layout extern struct by value, got 'T'; use an
      'out T' param`. The front-end materializes the aggregate ABI explicitly:
      the callee's hidden struct-return pointer is emulated by allocating a slot
      in the caller's entry block and passing its address as the first argument
      (win64 sret iff the struct is >8B, SysV iff >16B — mirroring the by-value
      param rule), while smaller aggregates return in registers and are bound
      directly; either way the result binds like any struct local and flows back
      into by-value params. Gates: `accepts_c_struct_return_by_value` +
      `rejects_non_c_struct_return_by_value` (2 semantic unit tests),
      `struct_abi.aegis`/`struct_host.c` extended with `pnt_make`/`box_make`/
      `stats_make` (register- and sret-sized returns), the repurposed
      `structbad2.aegis` negative (non-C struct return), the extern-struct IR
      snapshot extended with the register vs hidden-pointer return declarations,
      both e2e gates, and probes covering 8B/16B/24B/32B integer- and
      float-field aggregates.
- [x] Gate: **SQLite milestone** — open a DB, create a table, insert rows, and read
      them back, all from Aegis with a single `--emit-exe` command and no
      hand-written C. Landed via `tests/e2e/sqlite_suite.aegis` +
      `tests/e2e/vendor/sqlite3/sqlite_local.c` (SQLite 3.54.0 amalgamation with
      `SQLITE_THREADSAFE 0`) in both gates; the suite opens an in-memory DB,
      creates a table, inserts three bound-parameter rows
      (`sqlite3_bind_text`/`sqlite3_bind_double`), reads them back through
      `-> Str`/`-> Float`/`-> i32` returns (`sqlite3_column_*`), counts rows,
      and closes — printing `sqlite suite OK`. Two codegen gaps surfaced and
      fixed: out-slot zero-init (sqlite3_exec leaves `*errmsg` untouched on
      success; readback is now a zeroed slot) and numeric conversions on
      non-lvalue (call-result) receivers (sized-width returns can be consumed
      directly, e.g. `sqlite3_column_int(...).to_int()`).

**Rust interop assessment (why Rust is "free" after the I-track):** Rust already
exports C ABI via `#[no_mangle] pub extern "C" fn` and `#[repr(C)]` structs, so once
I1-I7 exist, calling a Rust crate uses exactly the same machinery as calling C. The
incremental effort is per-library and lives entirely on the Rust side: `CString`/
`CStr` + slice conversions (Rust's `&str`/`Vec` have no stable C ABI), a
`panic=abort` (or `catch_unwind`) convention at the boundary, and a link recipe that
adds a `staticlib`'s `native-static-libs` onto the existing clang/lld line. The
compiler does the work once for C, and every C-ABI language inherits it.

---

## L1 - Observable Programs

Make programs runnable and debuggable without hand-written C. Prerequisite for every
other level (nothing beyond it is testable by humans otherwise).

- [x] IO builtins: `println(x)`, `print(x)` for Int/Float/Bool/String
- [x] Int→String / Float→String / Bool→String conversion: `str(x)`
- [x] String concatenation: `a + b`
- [x] String interpolation: `"a {x} b"` — first-class `Expr::Interp` on the AST that
      round-trips through the S3 wire schema (`--ast-json`) and the formatter
      (`--fmt`). The lexer splits strings on unescaped `{`/`}` (emitting
      `StrPart`/`InterpStart`/`InterpEnd` tokens and lexing the embedded
      expression with brace-depth tracking; `\{`/`\}` escape literal braces).
      Holes must be str()-able scalars or String (Int/Float/Bool/Str);
      containers are rejected (`interpolated values must be str()-able scalars
      or String, got List(Int)`). Lowering folds each part through
      `aegis_str_cat` (reusing the `str()` conversion path). Formatter escapes
      braces in literal text so round-trips are idempotent. Positive
      `tests/e2e/interp_suite.aegis` + negative `interpbad.aegis` wired into
      both `tests/e2e.ps1` and `tests/e2e.sh`.
- [x] Raw string literals: `` `...` `` (backticks) produce a literal `Str` with
      no interpolation, so braces are literal - convenient for JSON, regexes and
      path templates. Only `` \` `` escapes a backtick. Lexed as a single
      `Str` token; round-trips through `--ast-json` and the formatter.
- [x] Process arguments: `argc()`, `arg(i)`
- [x] `--emit-exe` single-command artifact: object + runtime + generated `main` shim
  linked via clang/lld (the link recipe already proven in `tests/e2e.ps1`); C driver
  located via `AEGIS_CC`/PATH/`$LLVM_SYS_221_PREFIX`, runtime via `AEGIS_RUNTIME`
- [x] Default entry point: `--main` optional, falls back to a `main` method
- [x] Fixed a latent `%entry`-loses-its-terminator bug in bare `loop { }` codegen
      (previously only `loop item in` was exercised)
- Gate: `hello.aegis`, `fizzbuzz.aegis` build with ONE compiler command and run with
  zero hand-written C; current event-loop fixtures rewritten in pure Aegis still abort
  correctly on contract violations — **met** (`tests/e2e.ps1` L1 section,
  `tests/l1_observable.rs`)

## L2 - Completed Core

The small-language features users hit within minutes of real use.

- [x] Short-circuit `&&`/`||` (branch + phi lowering, `sc.rhs`/`sc.join`)
- [x] Compound assignment `+=`, `-=`, `*=`, `/=`, `%=` (parser desugars to read-modify-write)
- [x] `while` condition loop (parser desugars to a guarded `loop`); `loop i in a..b`
      half-open integer ranges (`Expr::Range`, lowered as counter loop)
- [x] String indexing `s[i]` and iteration `loop c in s` (per-char Strings)
- [x] Float `%`; string `<=`/`>=` (via the existing comparators + zero-inversion)
- [x] Match patterns for Bool/String literals; multiple patterns per arm (`A | B =>`)
      and a `_` wildcard catch-all (single `|` token added to the lexer)
- [x] `Option`/`Result` destructuring in match arms: `ok(v)`/`err(e)`/`some(v)`/`none`
      patterns bind (`_`, name, or non-`|` alternatives) with slot-encoded payloads;
      `some(v)`/`none` also act as constructors (new `Expr::Some`/`Expr::None`);
      `none` is `Option[Any]` so it unifies with any payload; ok/err patterns work over
      both Result and Option scrutinees; container payloads (List/Map/String/Named)
      bind by reference. Negative semantic checks: some/none patterns require an
      Option scrutinee, unused Result/Option values are flagged.
- [x] `?` error-propagation operator (`Expr::Try`, early-return on absent/err);
      legal only in methods returning Result/Option/Any (codegen validates). The
      `main`-returning-`Result` half of this item is deferred (main stays `-> Int`).
- [x] PREREQ (latent bug found in L2): `Result[T,E]` is lowered as `{bool, T}` — the
      error payload is type-erased, and `return err(...)` with a non-T payload stores a
      mismatched aggregate through the sret pointer (LLVM verify doesn't catch pointee
      type). Fix: universal slot-encoded `{bool, i64}` payload via the existing
      to_slot64/from_slot64 (extend both to Empty/Error/Named-by-pointer), then build
      `?` and Ok/Err patterns on top — **done** as its own focused increment.
- [x] `const` globals: `const NAME = <literal>` (Int/Float/Bool/String), optional type
      annotation (mismatch checked), duplicate/assignment/non-literal rejected;
      new `Item::Const` flows through wire chunks + streaming unchanged
- Gate: word-count and graph-traversal fixtures written idiomatically — **met**
      (`examples/wordcount.aegis`, `examples/graph.aegis` in `tests/e2e.ps1`;
      the `if`/`while`/`match` brace-vs-struct-literal ambiguity was resolved via
      `parse_head_expr`); sum-type fixtures `examples/matchdemo.aegis` and
      `examples/optiondemo.aegis` (ok/err + some/none + `?`) run in e2e

## L3 - Abstraction & Self-Hosting Stdlib

- [x] Closures / lambda syntax (function values, captured environments) — v1: scalar
      captures only; nested closures rejected with a clear diagnostic; closure ABI is
      `i64 (i64 env, ...) -> i64` backed by a runtime env block (fn ptr + captures)
- [x] Higher-order list methods: `map`, `filter`, `fold`, `sort` — predicates run as
      C-runtime callbacks (no inline IR loops); `map`/`fold` infer the closure's type
- [x] Stdlib written mostly in Aegis: `string` (split/join/trim/starts_with),
      `collections` (Set, Stack, Queue), `math` (floor/sqrt/abs/min/max)
      — PARTIAL (L3b): `impl` now targets the sealed builtins Int/Float/String
      with by-value `self`; math seed (min/max/abs on Int+Float, floor/sqrt
      compiler builtins) and non-allocating string predicates
      (starts_with/ends_with/contains via `[]`-indexed char compares) land in
      `stdlib/mathstr.aegis` and pass `tests/e2e/mathstr_suite.aegis`;
      `check_impl_args` type-checks sealed-builtin method args
      (`arg i of m: expected T, got U`) and temp receiver calls work on scalars.
      — PARTIAL (L3c): allocation-returning string builtins `trim()` (Str),
      `split(delim)` (List[Str]) and `List[Str].join(sep)` (Str) via C helpers
      (`aegis_str_trim`/`aegis_str_split`/`aegis_list_join`) with semantic
      arg validation; a native `List.pop()` builtin (runtime `aegis_list_pop`)
      enables the first in-Aegis collection `stdlib/stack.aegis` (push/pop/
      peek/is_empty/len, pop/peek guarded by `requires !self.is_empty()`),
      verified by `tests/e2e/stack_suite.aegis`; `types_compatible` recurses
      into List/Map element types so `[]` initializes any `List[T]`.
      — PARTIAL (L3d): the remaining seed collections land. `Map.remove(k)`
      is a native builtin returning `Bool` (present?) with runtime
      backward-shift deletion (`aegis_map_remove` preserves linear-probing
      invariants; mutability-gated like insert); `stdlib/set.aegis` is a
      Map[Int,Int]-backed set (add/remove/contains/is_empty/len) and
      `stdlib/queue.aegis` a head-indexed FIFO over List[Int]
      (push/pop/peek/is_empty/len), each verified by its own self-checked
      suite (`set_suite.aegis`, `queue_suite.aegis`) + `mapremovebad` negative.
      — PARTIAL (L4): the seed collections are genericized to
      `struct Stack[T]`/`Set[T]`/`Queue[T]` with `impl Stack[T]`-style
      template impls. The monomorphizer expands one concrete impl per used
      instantiation (`Stack[Int]`, `Stack[String]`, ... — suites now exercise
      string elements too), substituting the struct's type parameters in the
      method signatures and bodies. Concrete-arg impls (`impl Container[Int]`)
      stay hand-written; arity-mismatched templates fail (`generic_implbad`).
      Self-checked stdlib suites are also wired into both end-to-end gates:
      `tests/e2e.ps1` (Windows) and `tests/e2e.sh` (Linux/WSL); there is no
      hosted CI — `tools/linux-verify.sh` runs the Linux gate locally.
      — PARTIAL (L3f): more sealed-builtin stdlib methods land: list
      membership/shape `contains(x)` (Bool), `index_of(x)` (Int, -1 when
      absent) and `reverse()` (fresh reversed List) via runtime
      `aegis_list_contains`/`aegis_list_index_of`/`aegis_list_reverse`;
      string case + repetition `to_upper()`/`to_lower()` (ASCII) and
      `repeat(n)` (Int count) via `aegis_str_to_upper`/`aegis_str_to_lower`/
      `aegis_str_repeat`. Semantic arg validation matches element/count
      types (`contains element must be Int, got Str`); negatives in
      `tests/e2e/builtinbad.aegis` + `semantic_tests`. Verified by
      `tests/e2e/builtin_suite.aegis`.
      — PARTIAL (M1): numeric foundation. Conversions + transcendental math
      become compiler builtins: `Int.to_float()`, `Float.to_int()` (truncates
      toward zero), `Float.round()/ceil()/trunc()`, `Float.pow(Float)` and
      `Float.sin/cos/tan/log/log10/exp()` via libm wrappers; integer
      `Int.pow(Int)` lands as a real `impl Int` seed method. Removes the need
      for an `extern` C shim in numeric programs. Also fixes a latent symbol
      hazard: builtin-method suppression is now receiver-aware (only `self`
      inside a sealed builtin impl), so a user struct method named
      `pow`/`log`/... is a real reference again. Verified by the extended
      `mathstr_suite.aegis` + `mathbad.aegis` negative.
      — PARTIAL (M2): string deepening. `index_of`/`substring`/`replace`,
      char classification (`is_digit`/`is_alpha`/`is_space`) and
      `pad_left`/`pad_right` land as real `impl String` methods in
      `stdlib/mathstr.aegis` (char indexing + `+` suffice), verified by the
      extended `mathstr_suite.aegis`.
      — PARTIAL (M3): file IO + stdin builtins `read_file`/`write_file`/
      `file_exists`/`read_line` (runtime `aegis_file_read`/`aegis_file_write`/
      `aegis_file_exists`/`aegis_read_line`), returning `Result` so failures
      are values. Fixes a latent codegen bug found here: a method call on a
      match-bound `Result`/`Option` payload (stored `is_ref`) dereferenced the
      payload as if it were an lvalue slot; by-value sealed-builtin receivers
      now pass as temporaries. Verified by `tests/e2e/io_suite.aegis` + the
      `iobad.aegis` negative.
      — PARTIAL (M4): time + randomness builtins `now_ms` (monotonic clock,
      reuses the timer queue's `aegis_time_ms`) and a deterministic
      `xorshift64*` PRNG (`rand_seed`/`rand_int`/`rand_float`). Seedability
      keeps suites and save/replay deterministic. Verified by
      `tests/e2e/rand_suite.aegis` + `randbad.aegis`.
      — PARTIAL (M5): collection polish. `Map.get_or(k, default)` (non-aborting
      lookup) and `Map.keys()`/`Map.values()` enumeration (runtime
      `aegis_map_keys`/`aegis_map_values` copy live entries into a fresh list),
      plus `List.slice(a, b)` (`aegis_list_slice`, half-open, clamped). Verified
      by `tests/e2e/coll_suite.aegis` + `collbad.aegis`. Still open: map
      iteration sugar, string-keyed `contains` by content in list helpers
      (`List.dedupe` and `Deque` landed in M7 below).
      — DONE (M6): flagship. `examples/dungeon.aegis` is a deterministic,
      argv-driven text adventure compiled over the spliced stdlib
      (`mathstr`/`stack`/`set`) and run in `tests/e2e.ps1` + `e2e.sh`. One run
      covers a state machine, contracts, Map/List builtins, Stack/Set, string
      parsing, seeded randomness and file IO. It surfaced two surface limits:
      no `else if` (since implemented — the parser desugars `else if` to a
      nested `else { if }` and the formatter prints the canonical chain) and
      single-line struct literals.
      Still open: more builtin/collection methods
- [x] Traits: named method sets implementable by structs; state machines as implementors;
      contracts as the behavioral spec of the trait
      — PARTIAL (L3e): `trait Name { fn ... }` declarations (method signatures +
      requires/ensures as spec, no bodies — one is a parse error) and
      `impl Trait for Struct` blocks. Semantic conformance: struct target
      only, every trait method present ("missing method 'm'"), exact signature
      equality (param types + mut-self + return), contracts redeclared by the
      impl (presence check; the impl's own clauses are what is compiled and
      run), unknown/duplicate trait rejection. Dispatch is static on the
      receiver's concrete type (trait methods register against the struct, so
      `aloud.greet(...)` compiles and runs); state-gated trait impls
      (`impl T for S @ StM`) work since methods are checked per-impl. Demo +
      negative in `tests/e2e/trait_suite.aegis` / `traitbad.aegis`.
      — DONE (L3): trait objects / dynamic dispatch — type system support for
      trait references (`&TraitName`), parsing for `&TraitName(expr)` syntax,
      semantic checking that the concrete type implements the trait. Vtable
      generation creates a global vtable for each trait implementation containing
      function pointers to the trait methods. Dynamic dispatch loads the function
      pointer from the vtable and calls it indirectly with the object pointer.
      Trait references are passed as pointers to `{ object_ptr, vtable_ptr }`
      structs. Demo in `tests/e2e/trait_objects_suite.aegis`.
      — DONE (L3): contract-strength subsumption — impl contracts must subsume
      trait contracts: `requires` clauses must be weaker or equal (accept at least
      as many inputs), `ensures` clauses must be stronger or equal (guarantee at
      least as much). The checker handles syntactic equality, boolean literals,
      and inequality comparisons (`>=`, `<=`, `>`, `<`) with integer constants
      (including negative numbers). Demo in `tests/e2e/contract_subsumption_suite.aegis`
      and negative in `contract_subsumptionbad.aegis`.
      — AUDIT (M4): no residual capability remains. Structs are the item's stated
      target, state machines implement through state-gated impls, and the suites
      (`trait_suite`, `trait_objects_suite`, `contract_subsumption_suite`) cover
      static dispatch, dynamic dispatch and contract conformance.
- Gate: stdlib passes its own test suite; a map/filter/reduce pipeline runs end-to-end
      - **met**: every stdlib module is exercised by a self-checked suite running in
      CI; `tests/e2e/pipeline_suite.aegis` chains filter -> map (scalar capture) ->
      fold over a `List`, threads the result through `Set`/`Queue`/`Stack`, and
      self-verifies (`pipeline suite OK`)

## L4 - Reuse, Isolation & Escape Hatches

- [x] User generics: `struct Stack[T]`, generic methods; monomorphization in codegen
      - DONE (L4a): generic struct definitions with type parameters (e.g. `struct Box[T] { value: T }`),
      instantiation with concrete type arguments (e.g. `Box[Int] { value: 42 }`), monomorphization pass
      that expands generic structs into concrete versions before semantic analysis and codegen.
      Struct names with type arguments are mangled for LLVM symbols (e.g. `Box[Int]` → `aegis.Box_Int_`).
      Formatter correctly outputs generic definitions and instantiations.
      Nested generic instantiations work (e.g. `Box[Box[Int]]`).
      - DONE (L4): generic impl templates — `impl Stack[T]` implements a generic
      struct using its own type parameters. The monomorphizer recognizes a
      template when the impl's type args exactly match the struct's parameter
      names, keeps only the template (it is spliced out of the final program),
      and clones one concrete impl per instantiation (`impl Stack[Int]`), so
      methods register and compile per concrete element type. `impl Container[Int]`
      (concrete-arg impl pinning one instantiation) remains supported; a wrong
      arity is a compile error.
      - DONE (L4a): generic methods — methods with their own type parameters
      (`fn first[T](self, xs: List[T]) -> T`). Type arguments ride inside the
      method name at the call site (`u.first[Int](xs)`), the monomorphizer clones
      the generic definition into a concrete name variant (substituting params,
      return type, and `let` annotations), and codegen mangles the method name for
      LLVM symbols. Wrong arity or missing type args fail with a precise
      "no method '<name>' on type ..." diagnostic. Composite type args
      (e.g. `identity[List[Int]]`) are supported.
      - DONE (L4a): generic traits — traits with type parameters
      (`trait Sink[T] { fn push(mut self, value: T) }`). Implementations pin the
      trait's type parameters with concrete arguments (`impl Sink[Int] for Stack`),
      and the semantic analyzer substitutes the trait's free type variables when
      checking method signature conformance. Wrong arity or signature mismatches
      fail with precise diagnostics. Multiple methods in a generic trait are
      supported.
      - DONE (L4a): trait bounds/constraints — type parameters can require traits
      to be implemented (`struct Container[T: Printable]`, `fn foo[T: Ord + Hash]`).
      Bounds are parsed as `T: Trait1 + Trait2`, stored in `TyParam`, and checked
      at instantiation sites (struct init, method calls). The semantic analyzer
      tracks which types implement which traits and verifies that concrete type
      arguments satisfy all bounds. Violations produce clear diagnostics like
      "type 'X' does not implement trait 'Y' required by bound on 'T'".
- [x] Real modules: visibility (`pub`), cross-module symbol resolution, separate
      compilation → archive linking (pairs with the existing C-WAL/materializer)
      - DONE (L4b+L4): multi-file compilation (compiler accepts multiple .aegis files
      and combines them into a single program), `pub` visibility modifier for structs
      and fields (parsed, stored in AST, formatted correctly), and **visibility
      enforcement**: cross-module struct construction, field access, and method calls
      require `pub` structs and `pub` fields; methods inherit the struct's visibility;
      same-module access is unrestricted; `import @<module>` requires the module to
      exist. Monomorphized generic instantiations keep their generic's module
      position so visibility holds for generic types too. Verified by
      `tests/e2e/visibility.aegis` (positive) + `visibilitybad.aegis` (private struct)
      and `visbad_field.aegis` (private field) negatives, plus semantic unit tests.
      Cross-module symbol resolution works implicitly since all files are combined
      before semantic analysis.
      - **Archive linking** (DONE, L4): `--emit-archive [path]` wraps the compiled
      program object in a static archive via `llvm-ar rcs` (GNU-format archives link
      with lld on both ELF and COFF). Object/archive inputs (`*.o`, `*.obj`, `*.a`,
      `*.lib`) handed to `--emit-exe` with no `.aegis` sources go straight to the
      linker (shim + runtime.c + inputs via clang/lld); mixing sources with objects
      is a usage error. `--emit-archive` resolves the entry point like `--emit-exe`
      (explicit `--main` or the default `impl X { fn main(self) }`). Archive tool:
      `AEGIS_AR` env, else `llvm-ar` beside clang (LLVM_SYS_221_PREFIX/LLVM_DIR),
      else on PATH. Round-trip proven by `tests/e2e/archive_suite.aegis`:
      `aegis archive_suite.aegis --main ArchiveSuite::run --emit-archive out.a`, then
      `aegis out.a --emit-exe app` (same for the `.o` path).
- [x] FFI: `extern "C" fn` declarations to call into C (file/network come free without
      growing the runtime)
      - DONE (L4c): extern function declarations with C calling convention, semantic
      validation of signatures, LLVM external linkage generation, manual linking with
      C object files. E2E test demonstrates calling C functions from Aegis.
      The boundary is intentionally thin: scalar/string/list/struct crossing only.
      The path to real libraries (handles, out-params, C strings, callbacks, struct
      ABI, one-command linking) is the **I-track** above.
- Gate: multi-module program (library + driver) builds source → exe in one command

## L5 - Scale

- [x] Timers and scheduled events atop the existing event queue
      - DONE (L5a): `emit Event after <ms>` syntax for delayed events, runtime timer queue
      with platform-specific time functions (Windows QueryPerformanceCounter, POSIX clock_gettime),
      event loop integration with timer checking and sleep-wait, e2e test demonstrating
      scheduled events firing in order
- [x] Multiple cooperative event loops / lightweight actors (message = existing event
      serialization)
      - DONE (L5b): `actor Name { ... }` types, `spawn Name { ... }` expression returning an
      opaque `Actor[Name]` handle, `send(handle, Event(args))` message delivery, and `on`
      handlers inside actor impls that capture the targeted instance as a mutable `self`.
      The runtime owns a private heap copy per instance (`aegis_actor_spawn`/
      `aegis_actor_instance`); events carry a target handle in the queue header (`-1` for
      plain emits). Plain `emit` of an actor message is a semantic error. e2e test spawns two
      independent counters and verifies messages route to the right instance.
- [x] Optional static contract verification (`--verify`, SMT) — runtime asserts remain
      the default
      - DONE (L5): `--verify` flag enables static verification of `requires` and `ensures`
      clauses. The verifier uses abstract interpretation with integer ranges and boolean
      logic to detect unsatisfiable contracts and contradictory conditions. It checks that
      requires clauses are satisfiable (not trivially false) and detects obvious
      contradictions like `x < 0 && x >= 0`. Verification runs before semantic analysis
      and reports errors with source locations. Demo in `tests/e2e/verify_suite.aegis`
      and negative in `verifybad.aegis`.
- Gate: two interleaving pipelines remain deterministic and streamable

## L6 - Ergonomics & Formatting

Polish that compounds across every program and every agent turn. No new runtime
concepts: parser + stdlib only.

- [x] Multi-line struct and collection literals: allow newlines inside a literal's
      `{ ... }` / `[ ... ]` (disambiguated from blocks via `parse_head_expr`). Today
      every literal must be single-line, which every non-trivial program fights.
      — DONE (L6a): the parser's list `[ ... ]`, map `{ ... }`, and struct-init
      `Name { ... }` element loops now skip newlines (`skip_newlines`) between
      elements, after commas, and before the closing delimiter, so literals may
      span lines with a trailing comma. No semantic/codegen/runtime changes (the
      AST is identical); the formatter still emits the canonical single-line
      shape, so `format(format(x)) == format(x)` holds. Disambiguation with
      blocks was already solved by `parse_head_expr`/`suppress_struct_init`
      (`if flag {` never reads as a struct init). Verified by
      `tests/e2e/multiline_lit_suite.aegis` (struct/list/map, nested multi-line
      struct init, empty `[ ]`/`{ }`, self-checked "multi-line literals OK")
      wired into both `tests/e2e.ps1` and `tests/e2e.sh`, 4 parser unit tests,
      and a clean formatter round-trip sample.
- [x] Format specifiers: `"{x:.3f}"` (width / precision / alignment) in the existing
      interpolation node, plus `Float.format(digits)` and `Int.pad(width)`. `str(Float)`
      is `%g`, so fixed-decimal output currently needs manual scale/round/`pad_left`
      (see the stats exercise).
      — DONE (L6): an interpolation hole may carry a format specifier
      `{expr:[[fill]align][width][.precision][type]}` — align `<`/`>`/`^`,
      fill char, width, `.precision`, and type `f` (Float fixed)/`d` (Int
      decimal)/`s` (String)/`g` (default, `str()`). The lexer captures the
      spec verbatim after a top-level `:` (`FormatSpec` token; `::` paths
      unaffected); the AST stores a structured `FormatSpec` on
      `InterpPart::Expr` so it round-trips the S3 wire schema and formatter;
      semantic rejects type/spec mismatches (`format spec type 'f' requires a
      Float, got Int`, `format precision requires a Float`) and codegen lowers
      via `aegis_str_fmt_float` (fixed `%.*f`/`%g`), `aegis_str_fmt_int`
      (zero-padded decimals) and `aegis_str_pad` (width/align/fill). Two
      sealed builtins close the same gap for non-interpolated values:
      `Float.format(digits)` and `Int.pad(width)` (zero-pad) dispatch through
      semantic `check_builtin_method` + codegen (registered in
      `BUILTIN_METHODS`). Verified by `tests/e2e/fmt_suite.aegis`
      (self-checked, prints "format specifiers OK") + negative `fmtbad.aegis`,
      wired into both e2e gates, parser + semantic unit tests, and a clean
      formatter round-trip sample.
- [x] `main` returning `Result[Empty, E]` and an explicit non-zero exit-code path.
      — DONE (L6): a `main` (explicit `--main` or the default entry) may return
      `Result[Empty, E]`; the generated `aegis_main` maps `ok` to exit 0 and
      `err` to the payload when `E` is `Int` (`return err(42)` exits 42) or to
      `1` for any other error payload (String, ...). `?` propagates through the
      Result-returning main, so CLI failures can short-circuit with a chosen
      code. Codegen only (the sret Result entry already existed); semantic and
      the runtime are untouched. Verified by
      `tests/e2e/main_result_suite.aegis` (default-entry `fn main(self) ->
      Result[Empty, Int]`, argv-driven ok/err path) wired into both e2e gates,
      which assert the observed exit codes (0 and 42), plus a formatter
      round-trip sample.
- [x] `**` power sugar (there is no `^`); lowers to `Float.pow` / `Int.pow`.
      — DONE (L6): the lexer emits `**` as a `StarStar` token (still distinct
      from `*` and `*=`); the parser adds a right-associative `parse_power`
      level between unary and postfix that desugars `a ** b` to
      `a.pow(b)` (`2 ** 3 ** 2` is `2 ** (3 ** 2)`; `-2 ** 2` is `-(2 ** 2)`;
      `2 ** -2` works). No semantic/codegen changes: `Float.pow` is a compiler
      builtin and `Int.pow` the `impl Int` method in `stdlib/mathstr.aegis`, so
      Int `**` needs the stdlib spliced (as the other stdlib suites). Verified
      by `tests/e2e/power_suite.aegis` (self-checked, "power operator OK",
      int/float, right-assoc, unary interplay) wired into both e2e gates,
      4 parser/lexer unit tests, and a formatter round-trip sample.
- [x] Bitwise operators `&` `|` `^` `~` `<<` `>>` (plus compound `&=` `|=` `^=`
      `<<=` `>>=`).
      — DONE (L6b): the lexer emits `&`/`|`/`^`/`~` and `<<`/`>>` (plus their
      compound-assign forms), and the parser adds two shift levels and three
      bitwise levels between comparison/equality and the logical ops —
      precedence matches C/Rust (tight -> loose: `~` unary, shifts,
      comparison, equality, `&`, `^`, `|`, `&&`, `||`), so `==` binds looser
      than `&` and a mask comparison needs parentheses, as in C. Operators are
      integer-only and width-exact (`Int` or sized `i8..u64`; bare literals
      adopt the other operand's width like arithmetic, mixed widths are
      rejected with "bitwise op Band needs matching integer operands, got U32
      and Bool"-style diagnostics). Codegen lowers sized ops at native width
      (ASHR for signed right shifts) and `Int` ops with a sign-flag shift, via
      LLVM `and`/`or`/`xor`/`not`/`shl`/`shr`. The infix `|` never collides
      with the prefix `|` lambda head or the match-arm `|` alternatives
      (`parse_pattern` stops below bitwise-or), so or-patterns survive; the
      `--verify` SMT fold covers the new ops. Verified by
      `tests/e2e/bitwise_suite.aegis` (uint32 masks incl. a
      `saved & 0xFFFFFFF8`-style mask shape, Int/u32/i32 shifts, arithmetic
      right shift on a negative i32, `~`, precedence group checks, compound
      assigns, lambda + or-pattern sanity — self-checked "bitwise suite OK") +
      `bitwise_bad.aegis` (f32 & f32 must NOT compile), wired into both e2e
      gates, 5 parser/lexer + 3 semantic unit tests, and a clean formatter
      round-trip sample.
- Gate: a formatting-heavy CLI (e.g. a report tool) is written without manual digit
      padding and without single-line literal contortions.

## L7 - Sum Types & Pattern Depth

The largest missing abstraction: first-class enumerated types with payloads.

- [x] `enum Shape { Circle(Float), Rect(Float, Float), Empty }` — user sum types with
      per-variant payloads, values on the same slot-encoded ABI as `Result`/`Option`,
      stored/monomorphized like structs.
      — DONE (L7): `enum Name { Variant(T, ...), Unit, ... }` declares a sum type.
      Values are built with `Shape::Circle(2.5)` / `Shape::Empty` — the existing
      `Enum::Variant` path expression, intercepted as construction in semantic and
      codegen — and stored as a `{i64 disc, i64 p0..p3}` struct (a discriminant plus
      up to four slot-encoded payloads; the analyzer rejects arity > 4 or field
      mismatch). The enum is a first-class type (`RType::Named`), so it flows
      through struct fields, method params/returns, and slot encoding unchanged.
      Semantic collects enums, validates variant existence/arity/payload types with
      precise diagnostics (`enum 'Kind' has no variant 'Float'`, `variant
      'Shape::Circle' expects 1 payload argument, got 2`, `payload 0: expected
      Int, got Str`). Verified by `tests/e2e/enum_suite.aegis` (Float/Int/String
      payloads, unit variants, exhaustive match returning values — self-checked
      "enum suite OK") wired into both e2e gates, 2 parser + 5 semantic unit
      tests, and a clean formatter round-trip sample.
- [x] Exhaustive `match` over enum variants with payload bindings, plus a
      non-exhaustive-match diagnostic (new depth: the compiler proves coverage).
      — DONE (L7): `match` arms `Shape::Circle(r)` / `Shape::Rect(w, h)` /
      `Shape::Empty` dispatch on the discriminant (extract disc, compare, branch)
      and bind payload slots via `bind_pattern_value` in the matching arm. A
      catch-all `_`/binding arm is the only other way to satisfy coverage.
      Semantic computes coverage per enum scrutinee and emits
      `non-exhaustive match on 'Kind': missing Nil` when a variant is uncovered.
      Verified by `tests/e2e/enumbad.aegis` (non-exhaustive match must NOT
      compile) in both e2e gates plus the semantic unit test above.
- [x] Pattern depth: nested patterns (`Circle(r)` inside another variant), guards
      (`pat if cond =>`), range patterns (`0..10`), and bindings in `|` alternatives.
      — DONE (L7): `match` arms gain optional **guards** (`pat if <expr> =>`),
      **range patterns** (`lo..hi`, half-open `lo <= val < hi` over Int scrutinees),
      and **`|` alternatives with per-alternative bindings**. Parser: `MatchArm`
      gains a `guard` field (serde-defaulted for wire compat), `parse_pattern`
      accepts `lo..hi`, and guards parse after the `|` chain. Semantic checks the
      guard is Bool (`match guard must be Bool, got Int`) and ranges require an Int
      scrutinee with Int bounds; the enum exhaustiveness checker now collects every
      alternative's variant (so `A | B` covers both). Codegen: the equality arm
      threads a `match && guard -> body` test block, guarded catch-alls
      (`x if cond`) bind then test and fall through on failure (only unguarded
      catch-alls must be last), enum arms dispatch each `|` alternative on its
      discriminant (per-alternative guard blocks bind payloads so guards can
      reference them; all failures chain to the next arm). Verified by
      `tests/e2e/pattern_depth_suite.aegis` (guards on Ints and enum payloads,
      ranges, `Kind::Int(n) | Kind::Nil` alternatives with bindings — self-checked
      "pattern depth OK") + `pattern_depthbad.aegis` (range on a String must NOT
      compile), wired into both e2e gates, 1 parser + 6 semantic unit tests, and a
      clean formatter round-trip sample.
- [x] Nested patterns: a variant payload that is itself an enum can be matched
      directly — `Outer::A(Inner::B(x))` binds the inner payload.
      — DONE (L7): `Kind::Pair(Kind::Int(m))` type-checks, binds `m` to the inner
      Int payload, and dispatches on both discriminants. Parser: enum-pattern
      call arguments parse as patterns (`parse_pattern` under an `in_pattern`
      flag), so `_` wildcards (`Kind::Pair(_)`) and nested unit patterns
      (`Kind::Pair(Kind::Nil)`) parse in payload slots. Semantic recurses
      `check_enum_pat_match` for enum-typed payload binds (a plain-name bind
      like `Kind::Pair(inner)` still binds the whole inner enum) and extends the
      exhaustiveness check one level: breaking a payload into nested variants
      requires covering all of them (`Kind::Pair(Kind::Int(n))` plus Int/Nil
      arms fails with `non-exhaustive match on 'Kind': missing Pair, Nil inside
      Pair::Kind`; a `_` or plain-name payload bind counts as an inner
      catch-all). Codegen descends a discriminant chain per alternative
      (`enum_alt_chain`), binding nested payloads at the shared body and in
      guard blocks (`bind_enum_alt_binds`, null-box-guarded so a `A | B`
      alternative can match without a payload). Verified by
      `tests/e2e/nested_enum_suite.aegis` (nested payloads, nested units, `_`
      wildcard payloads, guards over nested names, bind-then-match — self-checked
      "nested enum suite OK") + `nested_enumbad.aegis` (non-exhaustive nested
      match must NOT compile), wired into both e2e gates, 2 semantic + 1 parser
      unit tests, and a clean formatter round-trip sample.
- Gate: a JSON parser / mini interpreter models its AST as enums and evaluates it with
      an exhaustive `match`.

## L8 - Iteration & Capture

Make data code idiomatic instead of loop-and-index.

- [x] Container-capturing closures: closures may capture `List`/`Map`/`String`
      (ARC retain/release on capture) — unlocks `sort` comparators and HOFs that read
      captured data.
      — DONE (L8c): the L3 closure env block gains a parallel `kinds` array
      (0 scalar, 1 List, 2 Map, 3 String) and `aegis_env_tag`, so
      `aegis_env_release` ARC-releases captured containers when the env dies.
      Semantic accepts `Str`/`List`/`Map` captures (Named structs and `self`
      still rejected); codegen retains each captured container into the env on
      capture, stores the List's runtime handle (not its `{len, ptr}` wrapper)
      and rebuilds the wrapper inside the closure body via `aegis_list_len`.
      This is the L8 gate: a filter -> map -> fold pipeline over a *captured*
      map (and sort comparators reading captured data) with no index
      bookkeeping. Verified by `tests/e2e/capture_suite.aegis` (sort by captured
      rank map, filter/map over captured map, fold reading captured list, stored
      closure capturing a list, string capture — self-checked "capture closures
      OK") wired into both e2e gates, plus semantic unit tests (List capture now
      accepted, Named struct still rejected) and a clean formatter round-trip
      sample.
- [x] Closure capture extras: a closure body may call compiler builtins and
      `extern "C"` fns directly (the call target is no longer mis-collected as
      a free variable), and may capture a `Handle[T]` (one pointer wide) or
      another closure value (`Func`, an env kind-4 slot ARC-released with the
      capturing env).
      — DONE: `lambda_free_vars` still lists a bare callee Ident, but the
      semantic/codegen capture passes skip names that resolve to a builtin or
      an extern fn; codegen filters `free_vars()` with the same test and passes
      the list to `gen_closure_fn` so env slot indices stay aligned. A captured
      closure value is retained into the env at capture (`aegis_env_retain`)
      and released by `aegis_env_release` on env kind 4. Verified by
      `tests/e2e/closure_extra_suite.aegis` (builtin call in a closure, closure
      value captured and invoked — self-checked "closure extra OK") and a
      captured-handle + extern-call check added to `handle_suite.aegis`, plus
      4 semantic unit tests and a clean formatter round-trip sample, wired into
      both e2e gates.
- [x] Nested closures.
      — DONE (L8d): a lambda may be defined inside another lambda's body. The
      AST free-variable pass descends into nested lambda bodies, binding the
      inner lambda's params and block binders so they never leak to the outer
      closure, while references the inner needs that neither binder set covers
      become *transitive* captures of the outer (the inner reads them out of the
      outer's scope at codegen time — this is what makes a captured List/Map
      flow through a curried closure). Semantic no longer rejects nesting; a
      block-bodied closure with no `-> Ret` annotation now infers its `Func`
      return type from its `return <expr>` (both analyzers), so a curried
      closure returning a closure (`|a: Int| { ... return inner }`) types
      correctly. `Expr::Call` accepts any Func-typed callee (e.g. `add(5)(3)`),
      not just an Ident. Verified by
      `tests/e2e/nested_closure_suite.aegis` (currying, block-bodied closure
      returning a closure, captured List read through a nested closure, closure
      defined inside a map predicate, captured Map through a curried string
      key — self-checked "nested closures OK") + `nestedbad.aegis` negative
      (inner-arg mismatch), wired into both e2e gates, 2 semantic unit tests,
      and a clean formatter round-trip sample.
- [x] Iteration protocol: `loop (k, v) in map`, `enumerate()` / `zip`, and a user-type
      iteration protocol (an `Iterator`/`Next` trait) so any type can be looped.
      — DONE (L8a): `loop (k, v) in <map> { ... }` binds a map entry's key and
      value per iteration. The parser accepts a parenthesized `(k, v)` binding
      (`LoopStmt.pair`); semantic checks the iterable is a `Map` and types
      `k`/`v` as the key/value element types (`loop (k, v) iterates a Map, got
      ...`); codegen materializes the map's keys and values via the M5 runtime
      helpers (`aegis_map_keys`/`aegis_map_values`) and walks them in lockstep
      by index (an empty `{}` yields `Any`, safe since the body never runs).
      The formatter prints the canonical `loop (k, v) in m { ... }`. Verified by
      `tests/e2e/pair_loop_suite.aegis` (Str->Int and Int->Int maps, empty map,
      aggregate assertions since hash-bucket order is unspecified) wired into
      both e2e gates, 4 parser/semantic unit tests, and a clean formatter
      round-trip sample.
      — DONE (L8b): `loop (k, v) in xs.enumerate()` and `loop (k, v) in
      xs.zip(ys)` — pair *views* over lists, dispatched on the method call in
      the pair-loop header (they are not first-class values; using
      `enumerate`/`zip` anywhere else is an unknown-method error). Semantic
      classifies the iterable (`enumerate() requires a List`,
      `zip() requires two Lists`), binds `(Int, elem)` for enumerate and
      `(elemA, elemB)` for zip; codegen walks the list(s) by index —
      enumerate binds the running counter as the index, zip stops at the
      shorter list (Any/Empty lists fall back to the universal i64 slot). The
      formatter prints the canonical pair-loop shape unchanged. Verified by
      `tests/e2e/enumerate_zip_suite.aegis` (int/float/string lists, zip
      truncation, empty list, self-checked "enumerate/zip OK") wired into both
      e2e gates, 6 parser/semantic unit tests, and a clean formatter round-trip
      sample.
      — DONE (L8e): the **user iteration protocol** — `loop item in x` accepts
      any struct whose `next(mut self) -> Option[T]` method (declared directly
      or via a trait such as `Iterable[T]`) yields the loop's items. Semantic
      resolves the element type from `next`'s return (`loop item in requires
      next() to return Option[T], got Int` / `'X' has no next()`); codegen
      materializes the iterable into a mutable slot and calls `next()` each
      iteration, binding the `some` payload to `item` and exiting on `none`
      (a `{bool, i64}` Option wrapper: flag 1 -> body, flag 0 -> exit).
      `break`/`continue` map onto the loop's exit/inc blocks. Works whether
      `next` is a plain `impl S` method or a trait impl — the protocol is the
      method shape, so any type can be looped. Verified by
      `tests/e2e/iterator_suite.aegis` (Int range via `Iterable[Int]`, String
      words via a plain impl, empty iterator, self-checked "iterator protocol
      OK") + `iteratorbad.aegis` negative (no `next`), wired into both e2e
      gates, 4 semantic unit tests, and a clean formatter round-trip sample.
- Gate: a filter -> map -> fold pipeline over a captured map with no index
      bookkeeping.

## L9 - Numeric Widths & Casts

- [x] Sized integers/floats: `i8/i16/i32/u8/u16/u32/u64/f32` with explicit overflow
      semantics (wrap) and explicit conversion (`to_i8()..to_f32()`/`to_int`/
      `to_float`, plus the `to_i64`/`to_f64` aliases) — **done as I1** above.
- [x] Keep i64/f64 the default; widths are opt-in for systems/FFI/interop.
- Gate: an FFI binding with a C function taking `uint32_t` is expressed without a
      widening shim. — **met** (`tests/e2e/width_test.c` + `width_suite.aegis`).
      **Note:** this item is pulled forward into the I-track as **I1**; L9 remains the
      full-width landing, but I1 ships the minimal widths the SQLite/FFI gate needs.

## M7 - Data Packages (stdlib continuation)

- [x] JSON: parse + serialize (pure Aegis over `String`/`Map`/`List`) — **done as M6/L7b**:
      `stdlib/json.aegis` is a self-contained RFC 8259 parser (recursive descent over a
      `Jbuf` cursor with `Result[Json, Str]` errors), a compact serializer
      (`JsonParser.to_string`), and typed accessors (`as_*`, `get`, `at`) returning
      `Option`. Container-slot enum values (L7b) make `List[Json]`/`Map[String, Json]`
      nest to arbitrary depth. Verified by `tests/e2e/json_suite.aegis`
      ("json stdlib suite OK") + `jsonbad.aegis` (a bare struct in a container slot
      must NOT compile), wired into both e2e gates, 2 semantic unit tests, a formatter
      sample, and `docs/src/stdlib/json.md`.
- [x] `Deque`; `Map` keys beyond Int/Bool/String (struct keys via hashing); map
      iteration sugar (pairs with L8).
      — PARTIAL (M7): `stdlib/deque.aegis` is a two-stack double-ended queue
      (`struct Deque[T] { mut front: List[T], mut back: List[T] }`) with
      amortized-O(1) `push_front`/`push_back`/`pop_front`/`pop_back` (the
      reverse-into-empty rebalance uses native `List.reverse()`) and non-mutating
      `peek_front`/`peek_back`/`is_empty`/`len`, verified by
      `tests/e2e/deque_suite.aegis` in both gates. `List.dedupe()` also lands as
      a native builtin (runtime `aegis_list_dedupe`, first-occurrence order,
      slot equality) covered by the extended `builtin_suite`. Map iteration sugar
      already ships as L8's `loop (k, v) in m` (see `pair_loop_suite.aegis`), so
      nothing new is needed there.
      DROPPED (M7): struct-keyed `Map` keys are deliberately not pursued —
      structs are mutable, so a mutated key would silently invalidate its hash
      slot. Composite keys are instead expressed as an encoded `String` key
      (e.g. `str(p.x) + ":" + str(p.y)`), which the Int/Bool/String key support
      already handles. `hash(x)` (M7) is the building block if a future
      immutable value type ever warrants it.
      — AUDIT (M4): every sub-item is DONE or DROPPED by decision;
      `deque_suite.aegis` and `pair_loop_suite.aegis` are the evidence.
- [x] String/format module (pairs with L6), CSV/table, and file/dir listing.
      — PARTIAL (M7): `stdlib/csv.aegis` (RFC 4180-subset `Csv.parse`/`Csv.encode`
      over `List[List[Str]]`) and `stdlib/table.aegis` (`Table.render` fixed-width
      tables) are self-contained Aegis modules, verified by
      `tests/e2e/csv_suite.aegis` + `table_suite.aegis` in both gates. `list_dir`
      lands as a value-level builtin (runtime `aegis_list_dir`, `FindFirstFileA`
      on Windows / `readdir` on POSIX) returning `Result[List[Str], Str]`,
      verified by `tests/e2e/listdir_suite.aegis`, with `listdirbad.aegis` as the
      negative, the `list_dir_builtin_type_checks_and_rejects_bad_args` unit test,
      and `docs/src/stdlib/csv-table.md` (+ `io.md`). This also fixed a codegen
      bug: a ref-represented `List` (a list-index result or a match-bound payload)
      passed as a call argument now recovers its length through `aegis_list_len`
      instead of assuming the `{len, handle}` struct. The richer L6 string
      formatter remains on the L-track.
      — AUDIT (M4): closed. The formatter's specifiers are L6's own done item,
      and the string surface is documented in `stdlib/string.md` and exercised
      by `strutils_suite.aegis`; `csv_suite`/`table_suite`/`listdir_suite`
      cover the rest of this entry.
- [x] Hashing (e.g. FNV / SHA-256) as a runtime helper exposed to the stdlib.
      — DONE (M7): `hash(x)` is a value-level builtin (runtime `aegis_hash_str`
      / `aegis_hash_int`) computing FNV-1a (64-bit), masked to a non-negative
      63-bit `Int`, for `Int`/`Bool`/`String` inputs; the same FNV-1a family the
      `Map` uses for its string keys, but not cryptographic. Covered by the
      `hash` checks in `tests/e2e/builtin_suite.aegis`, the
      `hash_builtin_type_checks_and_rejects_bad_args` unit test, and
      `docs/src/stdlib/hashing.md`.
- Gate: a JSON config file is read, queried and rewritten in Aegis end to end.

## X-track - Cross Compilation (toolchain)

The S-track companion for shipping Aegis as a target-parameterized toolchain.
Full milestones live in `ROADMAP.md` (X1-X4); this entry records the language
surface implications.

- [x] `--target <triple>` selects the codegen target; the effective target is
      CLI > `AEGIS_TARGET` env > host. Emitted objects follow the target's
      format (COFF/ELF) and ABI; behavior is unchanged when target == host.
- [x] The C runtime ships as **prebuilt per-target objects** (no `runtime.c`
      at link time), so Aegis can be distributed without source. Ad-hoc triples
      fall back to compiling `runtime.c`.
- [x] `--emit-exe` links through the host `clang` driver with `--target=` +
      `-fuse-ld=lld`, so the target-appropriate linker is picked
      (`lld-link`/mingw/`ld.lld`); `AEGIS_CC` overrides.
- [x] MCP sessions carry a target (`create_session`/`link_object`), so the
      streaming path is target-aware end to end.
- Gate: host-native sources build for either triple using only prebuilt runtime
      objects; foreign-*object* emission needs no foreign sysroot. Full cross exe
      linking is toolchain provisioning, not a language concern.

## Networking (M5)

- [x] Blocking TCP/UDP, socket options, polling, timeouts, peer names, shutdown
- [x] HTTP/1.1 server: router + path params, keep-alive, query/cookies/forms,
      static files, SSE, WebSocket handshake/frames
- [x] HTTP client (`client_request`/`client_get`/`client_post`)
- [x] TLS/HTTPS end to end (Phase F): `Net.connect_tls` / `connect_tls_insecure` /
      `listen_tls`, `Http.client_get_tls` / `client_post_tls` / `serve_tls` /
      `serve_on_tls`; SChannel on Windows (PKCS#12 bundle) + dlopen-loaded
      OpenSSL 1.1/3.x on POSIX; verified against a committed test CA; wrong-root
      and hostname mismatches are reported through `tls_last_error()`; the
      negotiated version is exposed via `tls_version()`; TLS is transparent to
      `recv`/`send`/`close`/`poll`, so `http.aegis` works unchanged over TLS.
- [x] Containers may hold named structs (`List[Contact]`, `Map[Int, Contact]`):
      structs are heap-boxed on slot in/out, consistent with the enum boxing
      policy (boxes are intentionally never freed).
- [x] Closures may capture named structs and enum constructors in addition to
      scalars/strings/handles/containers; capturing `self` remains rejected.
- Gate: `tests/e2e/tls_server.aegis` + `tests/e2e/tls_client.aegis` in both
      `tests/e2e.ps1` and `tests/e2e.sh` (verified HTTPS exchange + wrong-root
      rejection)

## Tooling (MCP)

- [x] MCP create_session gained a `reset` flag to discard stale `.aegis/wal.log`/snapshot
- [x] MCP stream_file accepts a `path` to read source from disk
- [x] Match as an expression (M1): arm bodies are single expressions or
      `{ ... }` value blocks, sharing patterns, guards and exhaustiveness with
      the statement form; `tests/e2e/match_expr_suite.aegis` +
      `match_exprbad.aegis`.
- [x] Block expressions (option C): value-yielding `if` (mandatory `else` in
      value position), `{ ... }` block arms in match expressions, and
      `region { ... }` as an expression whose tainted tail is promoted at the
      boundary. No bare `{ ... }` block primary, so map literals are untouched;
      `tests/e2e/block_expr_suite.aegis` + `blockexprbad.aegis`.

## Post-0.4 Cross-Track Plan

Language-facing work is sequenced with the nine-workstream implementation
program in `ROADMAP.md` and `docs/src/internals/post-0.4-roadmap.md`:

- W8 strengthens testing, fuzzing, diagnostics, and benchmark coverage before
  language-surface changes.
- W9 covers FFI expansion, index assignment, richer generic constraints,
  reproducible builds, and a later review of file-based imports/incremental
  compilation.
- MT6 (multi-threaded hot-swap) is explicitly excluded from that program and
  remains an independent optional item below.

Formal language proofs, CoreIR validation, and the FFI alternatives study are
tracked separately as an optional research program in
`docs/src/internals/formalization-roadmap.md`; they are not prerequisites for
normal language releases.

## Hot-Swap (H-track)

- [x] H1 - Dynamic module loading (runtime).
- [x] H2 - Actor hot-swap protocol (`aegis_actor_hot_swap` + module version/migrate; `actor_id`; `Module.actor_hot_swap`). Verified `tests/hot_swap.rs` + formal test. **H2.1 hardening shipped:** migration-called `0` returns `-1`, preserves old instance + version + loaded module + dispatch, unloads candidate; previous module kept on failed migration; previous unloaded only after success; rejects `g_thread_count != 1`. `aegis_actor_hot_swap` retained + UAF; `aegis_module_verify`. separate. State migration only.
- [x] H3 - Streaming compiler as the bridge (MCP create_session/stream/eos).
- [x] H4 - State versioning / migration (migrate on version mismatch).
- [x] H5 - Security. Module authenticity (HMAC-SHA256 + ECDSA P-256 via host key ring; legacy checksum is integrity-only), explicit unsigned opt-out, canonical path checks, verified+init+migrate transactional swap with rollback and structured result codes, sanitized atomic audit log. Tests `compiler/tests/hot_swap.rs` (Windows CNG + Linux OpenSSL). Limits: no sandbox/trusted-dir, TOCTOU between verify and load, old instance not freed. H7 remains.
- [x] H6 - Threading model as a build-time design choice (--threads N).
- [ ] H7 - TPM / on-device encryption (optional). Not scheduled: it needs TPM
      hardware and is optional, so it stays planned rather than in progress.

## Non-goals (identity guardrails)

- No `unsafe`, raw pointers, or manual memory management (ARC + region runtime only)
- No inheritance; traits (L3) are the only polymorphism
- Contracts, state machines and events stay **language keywords**, never library sugar
- Every feature must round-trip through the S3 wire schema (`--ast-json`, formatter)
- Single-threaded, deterministic-by-default execution; parallelism only as opt-in (L5)
