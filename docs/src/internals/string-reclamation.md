# String reclamation

Status: **prototype measured (R-5.1); the region language feature is not
implemented.** Containers and boxes are owned (R-2/R-3); strings and views
remain never-freed by policy unless a region is active.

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
   loop and CLI entry.

Until then, `tools/lsan.supp` keeps the string/view suppressions and services
rely on worker recycling.

## Rejected micro-optimization

Caching the NUL-terminated snapshot inside a view header (`aegis_str_data`)
was considered and rejected for now: it mutates a field other threads read
non-atomically, turning a benign leak into a data race. Region ownership
makes the snapshot unnecessary for region-scoped views.
