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

## Set (`stdlib/set.aegis`)

A `Map`-backed set of integers. `Map.remove` is a native builtin (see
[String operations](string.md)), so `remove` on a missing key returns `false`
rather than aborting.

```aegis
struct Set { mut data: Map[Int, Int] }

impl Set {
    fn add(mut self, v: Int) -> Empty
    fn remove(mut self, v: Int) -> Bool  // false if absent
    fn contains(self, v: Int) -> Bool
    fn is_empty(self) -> Bool
    fn len(self) -> Int
}
```

## Queue (`stdlib/queue.aegis`)

A FIFO queue backed by a grow-only `List` with a `head` index. `pop`/`peek`
are guarded by `requires !self.is_empty()`.

```aegis
struct Queue { mut items: List[Int], mut head: Int, mut len: Int }

impl Queue {
    fn push(mut self, v: Int) -> Empty
    requires !self.is_empty()
    fn pop(mut self) -> Int
    requires !self.is_empty()
    fn peek(self) -> Int
    fn is_empty(self) -> Bool
    fn len(self) -> Int
}
```

## Roadmap

The roadmap calls for additional collections (e.g. `Deque`), `Map` aliases,
and richer stdlib suites wired into CI. See
[Roadmap](../roadmap.md) and `LANG_ROADMAP.md` in the repo root.