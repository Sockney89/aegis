# Closures & higher-order methods

Lambdas are the expression form `|param: T| expr` and the block form
`|x: T| { ... }`. They are annotated as `Func(params -> result)` where stored
in a typed binding:

```aegis
let inc = |n: Int| n + 1          // Func(Int -> Int)
```

Closures **capture by value** from the enclosing scope: scalars (`Int`, `Float`,
`Bool`) and, since L8, containers — `List`, `Map`, `String`. A captured
container is ARC-retained into the closure's environment block and released when
the closure is freed, so captured data stays alive for the closure's lifetime
and is cleaned up after. Capturing a `self` or a `Named` struct is a semantic
error, as is nesting closure definitions.

```aegis
let rank = {"a": 3, "b": 1, "c": 2}
let names = ["a", "b", "c"]
let ordered = names.sort(|x, y| rank.get_or(x, 0) - rank.get_or(y, 0))
```

A sort comparator (or any `map`/`filter`/`fold` predicate) may read a captured
map or list — the L8 gate pipeline is a filter -> map -> fold over a captured
map with no index bookkeeping.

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