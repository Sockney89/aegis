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
| 5 | box pointer | `aegis_box_release` (generated drop glue) |

## Producers

| Producer | Retains? | Owner after the store |
| --- | --- | --- |
| `to_slot64` (general store) | yes for List/Map/Func; a Named value is copied into a box the slot owns | the destination slot |
| `container_to_slot64_noretain` (fresh handle handed over) | no | the destination slot |
| list/map literal element | fresh container: handed over (`slot_for_store`); else `to_slot64` | the new container |
| `append` / `insert` argument | via `to_slot64` | the container |
| index assignment `xs[i] = v` | new value via `to_slot64`; old value released by the container | the container |
| closure capture | yes (`aegis_env_retain`; kind 5 for a boxed Named struct) | the env slot (kind-tagged) |
| struct field init/assign | yes (`arc_retain_value` / old released) | the field |
| `m[k]` / `.get` / `.get_or` read | no | borrowed from the container |
| `pop` | no (slot removed) | the caller's binding |
| `remove` | no (value released inside the runtime) | nobody |
| event enqueue payload | by codegen convention | event queue until dispatch |
| `Option`/`Result` payload | via `to_slot64` | the wrapper value |
| enum box payload | the slot owns one box reference | the slot (released via kind 5) |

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
  stack struct that was boxed from each own one reference. Closure env slots
  holding a boxed struct are tagged kind 5 and released with the env.
- Stack struct locals: a constructed struct local releases its fields at
  scope exit unconditionally (R7b2), and a local initialized from another
  owner (`Ident`/field/index copy) retains first so both release exactly once.
  A `return` releases the fields without dropping the compile-time entries, so
  sibling paths after the return still emit their own drops. Value blocks
  (`if`/match arm/`region` expressions) hand their tail out as an owned
  reference: a block-local owner transfers it, a borrowed value is retained,
  and a region tail is promoted at its own site before the block releases.
  Remaining gaps: assignment overwrite releases the old value only for
  tracked container locals and struct fields (other targets still leak the
  replaced payload), struct values read out of a container slot are treated as
  borrowed (pop transfers the slot's box but the binding never releases it -
  leak, never a double free), and `expr_fresh_container` still uses
  name matching for free-standing functions (receiver-type-aware freshness is
  the follow-up). Match-expression arms hand out owned references too (a
  borrowed arm value is retained, a block arm transfers), so a match result is
  tracked by its binding like any other value block.
- Boxed slots: a `Named` value stored into a slot (list/map element,
  `Option`/`Result` payload, enum box, event argument) is copied into a heap box
  owned by the slot - whether the source is a struct value or a reference.
  Borrowing a stack reference would dangle once the frame returns (this used to
  be a use-after-free; the box is released by the slot's drop glue).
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
