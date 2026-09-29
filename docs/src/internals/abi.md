# Runtime ABI

The C runtime (`compiler/runtime/runtime.c`) provides storage management and
the operations too far from source to be worth generating inline.

## Containers

A `List[T]` value is a two-field struct:

```c
struct aegis_list {
    int64_t len;      // logical length
    int64_t cap;      // allocated capacity
    int64_t *data;    // element slots (i64 for scalars, pointers for refs)
    int64_t rc;       // reference count
};
```

The Aegis value is `{ i64 len, ptr handle }`. The compiler keeps the length
mirror in the value struct so `length()` is a load, not a call; mutating ops
resynchronize it (`list_resync`). The handle is a pointer to the struct above.

| Helper | Signature | Role |
| --- | --- | --- |
| `aegis_list_alloc(cap)` | -> i64 ptr | new list |
| `aegis_list_append(list, v)` | -> i64 | grow + store, return len |
| `aegis_list_pop(list)` | -> i64 | truncate + return last element |
| `aegis_list_len(list)` | -> i64 | authoritative length |
| `aegis_list_get/set` | (list, idx) | element access |
| `aegis_env_alloc/get/set/retain/release` | | closure environment slots |

## String / list / map allocation helpers (L3c)

Modifying or allocating strings needs C-level work:

| Helper | Signature | Role |
| --- | --- | --- |
| `aegis_str_trim(str)` | -> char* | allocate trimmed copy |
| `aegis_str_split(str, delim)` | -> list handle | split into `List[Str]` |
| `aegis_list_join(list, sep)` | -> char* | join elements into a string |
| `aegis_str_to_upper(str)` | -> char* | ASCII uppercase copy |
| `aegis_str_to_lower(str)` | -> char* | ASCII lowercase copy |
| `aegis_str_repeat(str, n)` | -> char* | repeated string (fresh) |
| `aegis_list_contains(list, v)` | -> i64 0/1 | membership probe |
| `aegis_list_index_of(list, v)` | -> i64 | first match index, -1 absent |
| `aegis_list_reverse(list)` | -> list handle | fresh reversed copy |

`aegis_str_split` reuses the container helpers (`aegis_list_alloc(0)` +
`aegis_list_append`), and the compiler wraps the returned handle back into an
Aegis list value with `aegis_list_len` + `make_list_value`.

## Closures (L3a)

Closures are `i64(i64 env, args...) -> i64` function pointers paired with a
heap environment slot block. Environments are capture-by-value and scalar
only; the runtime retains/releases them for the closure's lifetime, and the
compiler emits saved/stored body closures so the environment is restored
around every indirect call.
## Opaque handles (I2)

A `Handle[Tag]` needs nothing from the runtime: it is a bare LLVM `ptr`, and
`null` is LLVM's null pointer. `==` / `!=` lower to `icmp eq`/`icmp ne` on the
two pointers, so identity comparison is a single instruction with no runtime
call. There is deliberately no refcount, no free, and no destructor path: a
handle is only as valid as the C library that issued it, and freeing it is a
call into that library (`fclose`, `sqlite3_close`) like any other extern call.

A pointer handle still rides the i64 *slot* ABI when it is stored in a
container, exactly like `Str`: `to_slot64` is a `ptrtoint` and `from_slot64`
an `inttoptr`, so a `List[Handle[Db]]` round-trips without widening shims.

## Out params (I3)

An extern out param `out name: T` is declared in the module as a plain pointer
argument (`ptr`); the C callee sees `T*`. At the call site the compiler emits an
`alloca` of `basic_ty(T)` (a pointer for `Handle`/`Str`, the I1 width for
scalars), zero-invisible — it passes the allocation's address and, after the
call, `define_var(name, slot, T, is_ref: false)` binds the local to that slot.
Reads of `name` are ordinary loads from the slot, and a later `name = x` is an
ordinary store (out locals are mutable). The `is_ref: false` slot means the i64
container path (`to_slot64`/`from_slot64`) applies if an out value is stored in
a `List`, with no widening shim needed.

## C-string marshaling (I4)

The runtime already models a string as a NUL-terminated heap buffer (`i8*`),
so the outbound half of the boundary is zero-copy: `Str` params hand C the
pointer directly. Inbound, codegen wraps every `-> Str` extern result and every
`out name: Str` readback: `load the raw char*`, `call aegis_str_from_cstr`
(`strlen` + `malloc` + copy, NULL maps to the empty string), and use the copy
as the Str value — storing it back into the out slot so the bound local reads
the snapshot. The intrinsic declarations `aegis_str_cstr`/`aegis_str_from_cstr`
are exempt from the wrap (`is_str_marshal_intrinsic`), so calling them never
double-copies. Because strings are never freed (there is no string `free`
path in the runtime), the snapshot is as durable as any other string produced
by `aegis_str_cat` / `aegis_str_of_int`.