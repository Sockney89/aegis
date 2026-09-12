# Control flow

## Branches

```aegis
if cond { ... } else { ... }
```

Conditions must be `Bool`; a non-`Bool` condition is a type error.

## The single loop

There are no `for(i=0;...)` loops. Iteration and repetition use the keyword
`loop`:

```aegis
loop item in items { ... }   // iteration
loop { ... }                 // infinite; requires break
```

`break` and `continue` are available.

## match

Sum types destructure with `match`:

```aegis
match r {
    ok(v)  => println(str(v)),
    err(e) => println("failed")
}
```

Patterns cover the error constructors: `ok(v)` / `err(e)` for
`Result[T, E]` and `some(v)` / `none` for `Option[T]`. The compiler rejects
unhandled `Result`/`Option` scrutinees; `?` propagates them.

## Errors as values

Functions signal failure by returning `Result[T, Error]` (or `Option`). A
`?` propagates the error out of the enclosing function; otherwise a returned
`Result`/`Option` must be destructured before the program is accepted.