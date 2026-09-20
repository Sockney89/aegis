# Types & memory

## Value types

Primitives are single-slot machine values on the stack.

| Type | Example | Notes |
| --- | --- | --- |
| `Int` | `42` | 64-bit signed |
| `Float` | `3.5` | f64 |
| `Bool` | `true` | |
| `Str` | `"hi"` | ARC-copyable, `+` concatenates; `String` is a synonym |
| `Empty` | - | unit type, used for side-effecting methods |
| `List[T]` | `[1, 2, 3]` | runtime-allocated buffer, ARC reference counted |
| `Map[K, V]` | `{ "a": 1 }` | keyed buffer |
| `Func(params -> result)` | `\|x: Int\| x + 1` | closure, capture-by-value |
| `Option[T]` | `some(5)` / `none` | sum type |
| `Result[T, E]` | `ok` / `err(e)` | sum type |

`String` and `Str` name the same type; both spellings are accepted in type
annotations (`List[Str]` and `List[String]` are identical).

## User sum types (enums, L7)

`enum` declares a first-class sum type with named variants; each variant may
carry up to four payload fields (or none):

```aegis
enum Shape {
    Circle(Float),
    Rect(Float, Float),
    Empty,
}
```

Values are built with the variant path, exactly like a `State::Variant`:

```aegis
let c = Shape::Circle(2.0)
let r = Shape::Rect(3.0, 4.0)
let e = Shape::Empty
```

A `match` dispatches on the discriminant and binds payloads; the compiler
**proves coverage** — every variant must be handled (or a `_` catch-all arm
must exist):

```aegis
match s {
    Shape::Circle(radius) => { /* radius: Float */ }
    Shape::Rect(w, h)      => { /* w, h: Float */ }
    Shape::Empty           => { }
}
```

Missing a variant is a compile error: `non-exhaustive match on 'Shape':
missing Rect`. Variant arity and payload types are checked at construction
(`variant 'Shape::Circle' expects 1 payload argument, got 2`).

## Container ABI

A `List[T]` value is a two-field struct `{ i64 len, ptr handle }`; the handle
points at a `runtime::aegis_list` (`len`, `cap`, `data`, `rc`). The compiler
keeps the logical length mirrored in the value struct so reads do not need a
runtime call; mutations resync it. Strings and maps use the same
pointer-encoded scheme. All containers are reference counted; aliases are
tracked by the compiler and copied where the semantics require it.

## Memory & aliasing

- Stack-by-default: locals are alloca'd in the frame.
- Escape is inferred: values the compiler cannot keep on the stack become
  ARC pointers automatically. There is no `Box` or `Rc` spelling.
- There are **no nulls**. Optionality is modeled with `Option[T]`; the
  compiler tracks unhandled `Option`/`Result` values as an error.
- `mut` is visible to the compiler: assigning through an immutable binding is
  a compile error, as is mutating a list through an immutable binding
  (`xs.pop()` requires a `mut` list).