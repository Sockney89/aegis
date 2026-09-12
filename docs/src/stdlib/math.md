# Int & Float math

## Compiler builtins

| Receiver | Method | Returns | Notes |
| --- | --- | --- | --- |
| `Float` | `floor()` | `Float` | nearest integer below |
| `Float` | `sqrt()` | `Float` | |

```aegis
let a = 16.0.sqrt()    // 4.0
let b = 2.75.floor()   // 2.0
```

## Aegis seed methods (`stdlib/mathstr.aegis`)

`impl Float`, `impl Int`, and `impl String` are **sealed builtins**: they may
only be implemented in the standard library, and by-value semantics apply
(`self` is not a reference).

```aegis
impl Int {
    fn min(self, o: Int) -> Int { if self < o { return self } return o }
    fn max(self, o: Int) -> Int { if self > o { return self } return o }
    fn abs(self) -> Int        { if self < 0 { return -self } return self }
}
impl Float {
    fn min(self, o: Float) -> Float { if self < o { return self } return o }
    fn max(self, o: Float) -> Float { if self > o { return self } return o }
    fn abs(self) -> Float    { if self < 0.0 { return -self } return self }
    fn twice(self) -> Float  { return self * 2.0 }
}
impl String {
    fn starts_with(self, p: String) -> Bool { ... }
    fn ends_with(self, p: String) -> Bool   { ... }
    fn contains(self, sub: String) -> Bool  { ... }
}
```

Because these are ordinary methods on the sealed targets, the compiler
type-checks each argument the same way it checks any method:
`5.min("boom")` fails with `arg 0 of min: expected Int, got Str`.
Calling them on temporaries is supported: `5.min(9)`, `16.0.sqrt()`.