# Aegis Language Specification (v0.1 + verified corrections)

> **Historical draft; current contract** = `LANG_ROADMAP.md`, `ROADMAP.md`,
> `AGENTS.md`, `docs/src/internals/abi.md`, `public-docs/src/`, compiler + tests.
> Corrections marked. `spec.md` (v0.1) original pillars retained; verified
> contradictions adjusted.

This specification records constraints + current verified reality. OpenCode adheres + expands with the type system + standard library.

1. Keywords Dictionary

Aegis maintains a deliberately tiny footprint of keywords to maximize LLM context windows. Verified keywords include:

`struct`, `impl`, `fn`, `state`, `enum`, `trait`, `pub`, `mut`, `const`

`loop`, `while`, `break`, `continue`

`if`, `else`, `match`

`let`, `let mut`, `const`

`requires`, `ensures`, `old`

`emit`, `on`, `spawn`, `send`, `transition`

`return`, `ok`, `err`, `some`, `none`, `null` (`null` only for `Handle[T]`/opaque handles)

`extern`, `export`, `out`, `in`, `as`, `fn` types

(Repo grammar has accreted more per L-track; "tiny" is original pillar; see `LANG_ROADMAP`. `some`/`none`, `Option`, `Result`, sized numeric widths, patterns, match alternatives shipped.)

## 2. Type System & Memory

**Composition over Inheritance.** No `class`, no `extends`. Data in `struct`; behavior in `impl`. Traits are the only polymorphism. Enums + `match`.

**Stack-by-default + ARC escape.** Original intent: allocate stack; escape → implicit ARC; no `Box`/`Rc`. Verified: containers (`List`/`Map`/closure) are ARC refcounted; `let`-bound containers released at scope end (W3.4); **strings immutable + never freed; boxed structs/enums intentionally never freed; shallow `aegis_list_free`; no deep-free**; policy `docs/src/internals/abi.md`; known gaps R7. No manual memory.

**No silent nulls.** `Option[T]` + `some`/`none`. **`null` exists only** for `Handle[T]` / opaque-handle arguments/returns + comparison (I2); rejected for `List`/`Map`/`Str`/`Named`/non-handle. Strict structural typing; no implicit unsafe casts; verified numeric coercions + conversions exist.

**Results.** `Result[T,E]` + `ok`/`err` + `?`; unhandled `Result`/`Option` rejected in statement position. Same for errors.

## 3. Concurrency (Actor-first + optional shared state)

**Single-threaded deterministic by default.** Original pillar "all structs implicitly thread-safe; no shared memory"; **current verified contract:**

- Actors + events: `spawn`, `send`, `emit`, `on`, timers (`emit ... after`), event loop `emit/on`.
- **Sending:** `emit Action(payload)`. **Receiving:** `on Action(payload) { ... }`.
- Opt-in parallelism `--threads`, `thread_spawn`, `SharedList`, `SharedMap`, `SharedQueue`, `Channel`, condvars, `serve_threaded`, atomic ARC.
- Runtime mutexes internally; no source mutex/semaphore spelling for `Shared*`. **Shared mutation opt-in**; plain containers not automatically thread-safe; sharing plain containers across `thread_spawn` caller's responsibility.
- **MT5:** mutable globals rejected; mutable closure captures rejected; shared wrappers' methods lock.
- Shared-collection stress W3.4 + TSan. MT6 excluded.

**Sending/receiving verified syntax**, not `DomainEvent.Action`.

## 4. Control Flow

**Loop forms.** `loop`, `loop item in items`, `loop i in lo..hi`, `loop k, v in map`, `loop ch in str`, `while`, `break`, `continue`, conditions. No `do-while`; no `for(i=0;...)`. Bare `loop` requires `break`. Original "One Loop" was stale; current `while` + `loop` `[x]`.

```aegis
loop item in items { ... }
loop { ... }               // infinite; requires break
while cond { ... }
```

**Errors as Values.** No `try`/`catch`/`throw`. `Result[T,E]` + `Option[T]`; `ok`/`err`/`some`/`none`; `?` propagation. Compiler rejects unhandled `Result`/`Option`.

5. AI-Optimized Constructs

5.1 Design by Contract

Functions can declare prerequisites and post-execution guarantees. This helps the LLM anchor its logic.

impl BankAccount {
    requires amount > 0
    ensures self.balance == old(self.balance) + amount
    fn deposit(mut self, amount: Int) -> Result[Empty, E] {
        self.balance = self.balance + amount
        return ok
    }
}


5.2 Native State Machines

To prevent temporal hallucinations (AI forgetting what state an application is in), states are first-class citizens.

state OrderState {
    Pending, Paid, Shipped
}

// The compiler enforces that transition methods are only available
// when the struct is in the correct state.
impl Order @ OrderState::Pending {
    fn process_payment(mut self) {
        // ... logic ...
        self.transition(OrderState::Paid)
    }
}


5.3 Tag-Based Modules

No folder-path imports. The AI imports namespaces globally via tags.

@module user_auth

struct User { ... }


To use in another file:

import @user_auth

fn login(user: user_auth.User) { ... }


6. Standard Library (Initial Directives)

The std library must be highly generous. AI shouldn't write custom HashMaps or string manipulation algorithms. Provide optimized, single-way-to-do-it implementations for:

std.Collections (List, Map, Set)

std.Net (HTTP client/server native implementations)

std.IO (File system operations returning strict Result types)

7. Compilation Targets

Compilation is target-parameterized. `--target <triple>` selects the codegen target (effective target = CLI > `AEGIS_TARGET` env > host), and emitted objects follow that target's format (COFF/ELF) and ABI. The language surface is target-independent; only the runtime ships per target as prebuilt objects so the toolchain can be distributed without its C source. Initially supported: x86_64-pc-windows-msvc and x86_64-unknown-linux-gnu.