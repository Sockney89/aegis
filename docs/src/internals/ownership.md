# Slot ownership inventory

Who owns every heap value, and where it is released. This is the normative
checklist for reclamation changes: a new slot producer must name its owner and
its release site here.

## Kinds

Slots are `i64`. The tag stored alongside a slot says what it holds:

| Kind | Meaning | Release |
| --- | --- | --- |
| 0 | none / scalar / string / handle / unknown | never (conservative) |
| 1 | `List` handle | `aegis_list_release` |
| 2 | `Map` handle | `aegis_map_release` |
| 3 | `Str` pointer | never (strings are never freed) |
| 4 | closure env | `aegis_env_release` |
| 5 | box pointer | planned (drop glue) |

## Producers

| Producer | Retains? | Owner after the store |
| --- | --- | --- |
| `to_slot64` (general store) | yes for List/Map/Func | the destination slot |
| `container_to_slot64_noretain` (fresh handle handed over) | no | the destination slot |
| list/map literal element | via `to_slot64` | the new container |
| `append` / `insert` argument | via `to_slot64` | the container |
| index assignment `xs[i] = v` | new value via `to_slot64`; old value released by the container | the container |
| closure capture | yes (`aegis_env_retain`) | the env slot (kind-tagged) |
| struct field init/assign | yes (`arc_retain_value` / old released) | the field |
| `m[k]` / `.get` / `.get_or` read | no | borrowed from the container |
| `pop` | no (slot removed) | the caller's binding |
| `remove` | no (value released inside the runtime) | nobody |
| event enqueue payload | by codegen convention | event queue until dispatch |
| `Option`/`Result` payload | via `to_slot64` | the wrapper value |
| enum box payload | boxes are never freed (kind 5 planned) | the slot |

## Release sites

| Site | Releases |
| --- | --- |
| scope exit (`owned_containers`) | container locals |
| assignment to an owned local | the replaced value |
| index assignment | the replaced element (in the runtime) |
| `aegis_list_free` / `aegis_map_release` | every element by kind (R-2) |
| `aegis_env_release` | captures of kinds 1/2/4 |
| closure return | hands one reference to the env slot, releases local |
| `StrBuf.free` | the buffer |

## Known open gaps

- Boxes (kind 5) and their contents: refcounted with generated drop glue (R-3);
  a box retains its payload's heap fields at creation (R7b), so the box and a
  stack struct that was boxed from each own one reference.
- Stack struct locals: fields are released at scope exit when the value never
  escapes (R7b1); struct values copied between stack locations still share
  handles without retaining, so unconditional release awaits copy-site retains.
- Strings and views: never released unless a region is active. `region { ... }`
  (R-5.2) pops the arena on every exit path; an escaping value with copy glue
  is deep-copied to the global heap (R-5.3: strings, containers of copyable
  elements, structs, enums, boxes, Option/Result at direct stores), the rest is
  a compile error.
- An unused `get_or` default argument is not released when the key exists
  (one container leaked per call).
- `Option`/`Result` payload temporaries, event payload slots: retained but not
  released on every path; kind 0 in containers means they are not deep-released.
- Cycles: leaked by design.
- FFI handles: manual close.
