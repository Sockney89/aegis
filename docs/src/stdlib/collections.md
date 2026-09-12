# Collections

Beyond the builtin containers, the standard library ships seed collections
written in Aegis itself under `stdlib/`.

## Stack (`stdlib/stack.aegis`)

```aegis
struct Stack { mut items: List[Int] }

impl Stack {
    fn push(mut self, v: Int) -> Empty
    requires !self.is_empty()
    fn pop(mut self) -> Int
    requires !self.is_empty()
    fn peek(self) -> Int
    fn is_empty(self) -> Bool
    fn len(self) -> Int
}
```

`push`/`pop` are O(1) over the list-backed buffer (`pop` uses the native
`List.pop()`). `peek` and `pop` are guarded by a `requires` contract, so a
program that pops an empty stack aborts with the requires diagnostic at
runtime.

```aegis
let s = Stack { items: [] }
s.push(10)
s.push(20)
let top = s.pop()        // 20
let n = s.len()          // 1
```

## Roadmap

The roadmap calls for `Set` and additional collections, plus `Map` aliases.
See [Roadmap](../roadmap.md) and `LANG_ROADMAP.md` in the repo root.