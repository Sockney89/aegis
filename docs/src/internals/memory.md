# Memory and allocation policy

How Aegis programs use heap memory, what is reclaimed, and what is
intentionally not. The authoritative ABI details live in `abi.md`; this page
is the working inventory and measurement record for the reclamation work.

## Allocation classes

| Class | Allocated by | Reclaimed today | Notes |
| --- | --- | --- | --- |
| Owned strings | `aegis_str_alloc` | never | Immutable; views borrow parent bytes. |
| String views | `str_view` | never | 24-byte header over the parent's bytes. |
| Enum/struct boxes | `aegis_box_alloc` | never (planned: refcounted with drop glue) | Payloads stored in container slots. |
| `List` bookkeeping | `aegis_list_alloc_typed` | ARC (`rc`) + deep release of element slots by `elem_kind` | Element slots hold one reference each. |
| `Map` bookkeeping | `aegis_map_alloc_typed` | ARC (`rc`) + deep release of value slots by `val_kind` | String keys are borrowed. |
| Closure environments | `aegis_env_alloc` | ARC (`rc`); capture slots released by kind | Kinds: scalar/List/Map/String/env. |
| `StrBuf` buffers | `aegis_buf_new` | Explicit `aegis_buf_free` / `StrBuf.free` | No automatic release. |
| FFI handles | C libraries | Manual close | Sockets, processes, pools, Db. |

## Rules

- A container slot owns exactly one reference to whatever heap object it
  holds; the compiler retains on store and the container releases on
  overwrite, removal, or death.
- Slot kinds are conservative: an unknown kind (0) is never released, so a
  missing type annotation leaks rather than double-frees.
- Strings and boxes are never freed, so any pointer into them stays valid for
  the whole program; that is what makes zero-copy views and the C boundary
  sound.
- Reference cycles (a container that holds itself) are leaked by design.

## Measurement

`tests/e2e/membench.aegis` (run through `tools/bench-mem.ps1` / `.sh`) churns
the three heap classes and reports peak RSS.

| Date | Runtime state | Peak RSS |
| --- | --- | --- |
| 2026-12-18 | before typed containers | 16.7 MB |
| 2026-12-18 | R-2 deep container release | 17.1 MB |
| 2026-12-18 | R-3 box refcount + drop glue | 8.7 MB |

RSS is dominated by the string phase, so it is a coarse regression signal
only. Per-class reclamation is proven by the LeakSanitizer gate
(`tools/leak.ps1` / `leak.sh`): a class that is not reclaimed shows up as a
leaked allocation unless it is in `tools/lsan.supp`.
