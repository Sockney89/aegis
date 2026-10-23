# Standard library

The Aegis standard library has two layers:

1. **Compiler builtins** - methods the compiler lowers directly to LLVM. These are "sealed": you cannot
   redefine `String.length`, and the compiler type-checks their arguments.
2. **Aegis seed modules** - ordinary `struct`/`impl` files under `stdlib/`
   that implement collections and numeric string helpers on top of builtins. Each
   ships with a self-checking suite; a seed module is only in scope when its file
   is listed among the compiler inputs — the stdlib is not auto-loaded.

The compiler also exposes value-level builtins: `print(...)`, `println(...)`,
`str(v)` (stringify), and `argc` / `arg(i)` for program arguments.

- [Int & Float math](math.md)
- [String operations](string.md)
- [List operations](list.md)
- [Collections](collections.md)
- [JSON](json.md)
- [File IO & stdin](io.md)
- [OS & processes](os.md)
- [Time & randomness](time-rand.md)
## Seed modules vs builtins (provenance)

| Capability | Layer | Notes |
|---|---|---|
| String.length(), indexing s[i], concatenation +, equality/comparison | Builtin | Core string operations |
| List.length(), xs[i], .append(v), .pop(), .contains(x), .index_of(x), .reverse(), .slice(a,b), .dedupe() | Builtin | Lowered to runtime helpers |
| Map.length(), m[k], .contains(k), .insert(k,v), .remove(k), .get_or(k,d), .keys(), .values() | Builtin | Open-addressing runtime |
| Int.to_float(), Float.to_int(), Float.round()/ceil()/trunc()/pow/sin/cos/tan/log/log10/exp() | Builtin | libm-backed |
| Int.pow(Int), Float.format(digits), Int.pad(width) | Seed/impl (stdlib or sealed impl) | See notes per API |
| String.split/delim?, 	rim(), join(sep) (List[Str]), 	o_upper()/to_lower(), epeat(n), substring(), eplace(), index_of/contains variants, char predicates, pad_left/right() | Seed module (stdlib/mathstr.aegis) | Must be included as input |
| Collections: Stack[T], Set[T], Queue[T], Deque[T] | Seed modules (stdlib/stack.aegis, set.aegis, queue.aegis, deque.aegis) | Generic templates, include as inputs |
| JSON parsing/serialization | Seed module (stdlib/json.aegis) | Pure Aegis |
| OS access: env, cwd, mkdir/rmdir/remove/rename/copy, stat, pid/time, exec/shell | Seed module (stdlib/os.aegis) | Thin wrapper over the runtime's `aegis_os_*` helpers (Win32 + POSIX) |
| CSV/Table helpers | Seed modules (stdlib/csv.aegis, 	able.aegis) | Pure Aegis |
