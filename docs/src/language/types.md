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

## Opaque handles (I2)

`Handle[Tag]` is a C pointer that Aegis can hold and pass but never look
through. It is one pointer wide, like `Str`, and carries a phantom tag.

| Type | Example | Notes |
| --- | --- | --- |
| `Handle[Tag]` | `Handle[FILE]` | opaque C pointer; tag is phantom, never declared |

The tag exists for type safety only: `Handle[FILE]` and `Handle[sqlite3]` are
different types, so the compiler rejects passing one where the other is
expected, or comparing them with each other. It is not resolved, not declared,
and carries no runtime cost - two handles with the same tag are the same type,
and the tag is erased on the way to LLVM (both are `ptr`).

What a handle supports is deliberately tiny, because the C side owns the
memory: pass it to an `extern "C"` call, return it, store it in a local or a
struct field, compare it with `==` / `!=` (pointer identity), and test it
against `null`. Everything a raw pointer has and a safe language should not
expose is gone: `h.field` is an `opaque` error, and ordering (`h1 < h2`) is
rejected because pointers have no meaningful order.

```aegis
extern "C" fn sqlite3_open(path: Handle[CStr], db: Handle[Db]) -> Empty

struct Db { }

impl Db {
    fn close(self, h: Handle[Db]) -> Empty {
        if h == null {
            return
        }
        // ... hand h back to the C library
    }
}
```

`null` is the null pointer. Because it has no tag, it only fits where a handle
is expected, and it must be annotated to bind: `let h: Handle[Db] = null` is
fine, `let h = null` is an error. That is what keeps an untyped null from
being passed to a function expecting a different handle.

## Sized numeric widths (I1)

Beyond the i64 `Int` / f64 `Float` defaults, the compiler provides the sized
widths used at FFI and systems boundaries:

| Type | LLVM | Notes |
| --- | --- | --- |
| `i8` / `i16` / `i32` | i8 / i16 / i32 | signed, wraps on overflow |
| `u8` / `u16` / `u32` / `u64` | i8 / i16 / i32 / i64 | unsigned; `<`/`<=`/`>`/`>=` and `/`/`%` use unsigned semantics |
| `f32` | f32 | single-precision float |

Sized values are native widths at struct fields, method parameters/returns, and
`extern "C"` signatures — so a C function taking `uint32_t` binds exactly, with
no widening shim. Inside containers (List/Map) and event payloads they ride the
i64/f64 slot ABI, sign- or zero-extending on write and truncating on read.

Literals coerce ergonomically: `let x: u32 = 5` and `c + 1` (a bare integer
literal adopts the other operand's width). Between sized types and the i64/f64
defaults, conversion is explicit via the numeric conversion methods on any
numeric receiver:

```aegis
let a: i8 = 127
let b: i16 = -300
let c: u32 = 4000000000
let d: f32 = 1.5
let narrow = b.to_i8()      // truncates: -300 -> -44 (wraps)
let widen   = a.to_i64()    // 127
let u       = c.to_u64()    // 4000000000
let f64     = d.to_f64()    // 1.5 as f64
let f32     = f64.to_f32()  // back to f32
```

`to_int`/`to_float` (with `to_i64`/`to_f64` aliases) convert to the i64/f64
defaults; `to_i8()..to_u64()/to_f32()` convert to a sized width. Arithmetic
between two different widths is an error unless one side is a bare literal —
convert explicitly otherwise.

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