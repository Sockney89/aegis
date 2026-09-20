# Control flow

## Branches

```aegis
if cond { ... } else { ... }
```

`else if` chains are supported and are printed back canonically:

```aegis
if n >= 90 {
    grade = "A"
} else if n >= 80 {
    grade = "B"
} else {
    grade = "F"
}
```

The parser desugars `else if` into a nested `else { if ... }`; the deterministic
formatter recognises that shape and emits `else if` again, so formatting stays
idempotent.

Conditions must be `Bool`; a non-`Bool` condition is a type error.

## The single loop

There are no `for(i=0;...)` loops. Iteration and repetition use the keyword
`loop`:

```aegis
loop item in items { ... }   // iteration
loop { ... }                 // infinite; requires break
```

`break` and `continue` are available.

`loop c in s` also walks a `Str` one character at a time, binding `c` to a
fresh single-character `Str` each iteration:

```aegis
loop c in "a b" {
    if c == " " {
        // space
    }
}
```

Individual characters are also reachable with `s[i]`, which yields a
single-character `Str`. The loop pairs naturally with `match` on the
single-char binding (`"0" => ...`, `_ => ...`).

### Map iteration (L8)

`loop (k, v) in m` iterates a map's entries, binding the key to `k` and the
value to `v` each iteration:

```aegis
let scores = {"alice": 10, "bob": 7}
let mut total = 0
loop (name, score) in scores {
    total = total + score
}
```

`k` gets the map's key type and `v` its value type. Iterating something that
is not a `Map` is a type error (`loop (k, v) iterates a Map, got List(Int)`).
Entries arrive in hash-bucket order, which is unspecified — check aggregate
properties or key membership, not any particular sequence.

## match

Sum types destructure with `match`. Every arm is `pattern => { ... }` — the
body is a statement block and there are no commas between arms:

```aegis
match r {
    ok(v) => {
        println(str(v))
    }
    err(e) => {
        println("failed")
    }
}
```

`|` joins alternative patterns in one arm (`1 | 2 | 3 => { ... }`). `_` is
the catch-all wildcard, usable only as the whole pattern of an arm — it
cannot appear inside a constructor pattern (`err(_)` is not accepted; bind
the field as `err(e)` and ignore `e`). Patterns cover the error
constructors: `ok(v)` / `err(e)` for `Result[T, E]` and `some(v)` / `none`
for `Option[T]`. The compiler rejects unhandled `Result`/`Option`
scrutinees; `?` propagates them.

## Errors as values

Functions signal failure by returning `Result[T, Error]` (or `Option`). A
`?` propagates the error out of the enclosing function; otherwise a returned
`Result`/`Option` must be destructured before the program is accepted.

`ok`, `err`, `some`, and `none` are expressions (a payload is optional, so a
bare `ok` is valid). A method that returns nothing — no return type, or an
explicit `-> Empty` — must use a bare `return`; `return ok` is only valid when
the method's return type is a `Result`.