# Closures & higher-order methods

Lambdas are the expression form `|param: T| expr` and the block form
`|x: T| { ... }`. They are annotated as `Func(params -> result)` where stored
in a typed binding:

```aegis
let inc = |n: Int| n + 1          // Func(Int -> Int)
```

Closures **capture by value** from the enclosing scope, and (in this release)
capture must be scalar (`Int`, `Float`, `Str`, `Bool`). Referencing a
captured container value is a semantic error, as is nesting closure
definitions.

## Higher-order list methods

`List[T]` has first-class HOFs, lowered to C-runtime callbacks:

| Method | Signature | Description |
| --- | --- | --- |
| `map(f)` | `List[T].map(Func(T -> U)) -> List[U]` | transform each element |
| `filter(p)` | `List[T].filter(Func(T -> Bool)) -> List[T]` | keep where true |
| `fold(init, f)` | `fold(Func(B -> T -> B)) -> B` | left fold |
| `sort(lt)` | `List[T].sort(Func(T -> Bool)) -> List[T]` | stable sort by predicate |

```aegis
let evens = xs.filter(|x| x % 2 == 0)
let doubled = evens.map(|x| x * 2)
let total = doubled.fold(0, |acc: Int, x| acc + x)
```

`map`/`filter`/`fold`/`sort` return new lists; the input list is not mutated.
HOF predicates must return `Bool` and match the closure arity, both enforced
semantically.