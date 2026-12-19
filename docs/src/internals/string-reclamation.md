# String reclamation

Status: **R-5.2 landed - the `region { ... }` statement is implemented** with
a conservative compile-time escape checker, and **R-5.3 promotion landed** for
strings, lists/maps of copyable elements, structs, enums, boxes and
`Option`/`Result` at direct stores. Per-string ownership is still not
implemented: values outside regions remain never-freed by policy. Containers
and boxes are owned (R-2/R-3).

## Prototype results (R-5.1)

`tests/e2e/regionbench.aegis` churns the string-heavy paths (split/join/trim/
replace/substring/repeat, interpolation-free) in two modes; the region mode
wraps each iteration in `aegis_region_push`/`pop`. Peak RSS from
`tools/bench-region.ps1`:

| Iterations | plain | region |
| --- | --- | --- |
| 20,000 | 5.4 MB | 7.5 MB (startup dominates; not meaningful) |
| 200,000 | 110.7 MB | 19.0 MB |

Region memory is bounded while plain grows linearly: an **83% peak
reduction** at 200k, past the >50% decision threshold. Conclusion: proceed to
the taint analysis / `region` statement (R-5.2).

An earlier variant used `m.get_or(key, [])`, which raised the region peak to
29.7 MB: the unused default list is not released when the key exists (an
ownership gap recorded in `ownership.md`). ASan covers the prototype via the
`regionbench` entry in the leak manifests.

## R-5.2: the region statement

`region { ... }` is a statement (there is no expression form yet). The block
runs with a thread-local arena active; every string/view/box/buffer allocated
inside comes from it, and leaving the block - normally, by `break`/`continue`,
`return` or `?` - pops the arena and frees the whole scope in one shot.
`aegis_region_bytes()` reports the arena's live bytes (the suite asserts it
returns to 0 after the regions close).

Escape checking is conservative in v1: values created inside the region are
tainted, and a tainted value may not flow into an outer binding, field or
container, nor leave through `return`, `emit`, `?`, `spawn`, an event handler
or a closure. Tainted values may still be passed to scalar/read-only builtins
(`length`, `contains`, `print`, `str`, ...). Nested regions are flattened: the
outer arena outlives the inner one. A rejected program gets a
`semantic error [region]` diagnostic at the escaping statement;
`tests/e2e/regionbad.aegis` is the negative fixture.

R-5.3 promotion: an escaping value is no longer rejected when codegen has
copy glue for its type. The checker records the value expression and codegen
copies it with the arena suspended, so the copy lands on the global heap:

- `Str`: `aegis_str_promote` copies header and bytes (a view copies its bytes,
  never the parent header). Promoted strings follow the never-free policy.
- `List`/`Map`: `aegis_list_promote`/`aegis_map_promote` build a fresh global
  container and copy each slot by its runtime kind (nested containers
  recurse, string keys are copied, global closure envs are retained).
- Structs, enums and boxes: per-type `aegis.copy.<Type>` glue (the sibling of
  the R-3 drop glue) promotes every heap field in place; box slots clone
  through the copy callback the box header now carries.
- `Option`/`Result` at direct stores: only the active payload slot is copied.

Call arguments are promoted as well: `out.append(s)` copies `s` first when it
is an Ident with a promotable type. A promoted container argument is adopted
by the enclosing block, so the callee's retain (if it stores it) and the
block's release balance out. `emit` arguments follow the same rule, and a `?`
error payload is promoted by the declared error type (`?` on `Option`
propagates `none`, which carries no payload).

Still rejected: `Any`, tainted arguments that are not Idents or whose type is
not promotable, `spawn`, handlers and closures; `Option`/`Result` inside
container slots (their slots are stack wrappers). `Any` is rejected by design,
not as pending work: it is an untagged i64 slot, so a copy out of the arena can
be neither shallow (it would alias arena pointers and dangle when the arena
pops) nor deep (the runtime kind needed to copy the payload is erased). It
would become promotable only if `Any` gained runtime kind information.
Also deferred: the `region` expression form (needs block expressions, which
the language deliberately lacks) and wiring regions into the server loop and
CLI entry.

### Deferred by decision: `region` as an expression

`let x = region { ... }` requires the block itself to produce a value, i.e.
block expressions. Aegis is statement-oriented by design (`if`/`else` are
statements; no block yields a value), so this is not a region feature but a
language-identity decision. M3 decision: keep the region expression form
deferred; if it is ever pursued, design block expressions first as their own
milestone, and the region form follows once blocks have value semantics. The
statement form covers today's reclamation use cases.

## Why strings are different

A `Str` is a pointer to an `aegis_str` header. Owned strings keep their bytes
inline; views are a header borrowing a parent's bytes. Slots hold raw string
pointers and are released as kind 3 - a deliberate no-op - because:

- there is no per-string reference count today, and
- a view cannot be freed independently of its parent's bytes, so any release
  scheme must model the parent/child relation.

Containers and boxes were tractable because each slot owns exactly one
reference to one allocation. A string view owns a *header* while borrowing
*someone else's bytes*.

## Options

### A. Region scopes with promotion (recommended)

- Runtime: a thread-local arena stack. `aegis_str_alloc`, `str_view`,
  `aegis_box_alloc` and `aegis_buf_new` allocate from the top arena when one
  is active; `aegis_region_pop` frees every block at once.
- Language: a `region { ... }` statement. The compiler taints heap values
  produced inside the region; a tainted value stored into an outer binding,
  field, global or container is **promoted** - deep-copied to the global heap
  by generated per-type copy glue (the sibling of the drop glue from R-3).
  v1 (R-5.2) rejects those escapes instead; the promotion step is R-5.3.
- Pros: no per-string refcount, no atomic traffic, no per-slot retain; it is
  the "region runtime" half of the language identity; request-scoped memory
  becomes bounded and O(1) to release.
- Cons: needs a real taint/escape analysis and copy glue; regions interact
  with actor state (state must be outside the region, or promoted).
- Soundness rule: a view promoted out of a region must copy the bytes, not
  the header, because the parent may live in the region.

### B. Full string reference counting

- Header gains `rc` and a parent pointer; views retain their parent; every
  `Str` slot store retains and every release decrements.
- Pros: precise, no scopes, works in libraries.
- Cons: touches every slot store in codegen (the largest change of the
  three), atomic cost per store, and cycles are still leaked. The ABI header
  changes again. Not recommended before A.

### C. Keep never-free strings, reclaim at process boundaries

- Already shipped in spirit: supervised workers can now retire after N
  connections (`AEGIS_WORKER_RECYCLE_REQUESTS`, R-4), so a service's memory is
  bounded by recycling rather than by ownership.
- Pros: zero risk, immediate.
- Cons: does not help libraries, long-lived single processes, or the CLI.

## Recommendation

Adopt **A** after R-2/R-3, in this order:

1. Write the region semantics down (what may escape, what is promoted, how
   views of outer strings are treated) and prototype the arena with no
   escape checking behind an env flag.
2. Measure the ceiling on the HTTP request loop (`membench`) before building
   the analysis.
3. Implement taint analysis in the frontend, then copy glue in codegen
   (reusing the drop-glue field walk), then wire `region` into the server
   loop and CLI entry. **Done for the statement + escape rejection (R-5.2);
   copy glue and wiring remain (R-5.3).**

Until then, `tools/lsan.supp` keeps the string/view suppressions and services
rely on worker recycling.

## Rejected micro-optimization

Caching the NUL-terminated snapshot inside a view header (`aegis_str_data`)
was considered and rejected for now: it mutates a field other threads read
non-atomically, turning a benign leak into a data race. Region ownership
makes the snapshot unnecessary for region-scoped views.
