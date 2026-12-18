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
| `aegis_list_alloc(n)` | -> i64 ptr | new list with `n` logical elements (slots zeroed) |
| `aegis_list_append(list, v)` | -> i64 | grow + store, return len |
| `aegis_list_pop(list)` | -> i64 | truncate + return last element |
| `aegis_list_len(list)` | -> i64 | authoritative length |
| `aegis_list_get/set` | (list, idx) | element access |
| `aegis_env_alloc/get/set/retain/release` | | closure environment slots |

### Element ownership (W3.1 contract)

What a container slot holds depends on the element type:

- **Scalars** (Int/Float/Bool/sized widths) are copied into the i64 slot.
- **Strings** are `aegis_str*` pointers; strings are immutable and never
  freed, so a slot copy needs no retain/release.
- **Named structs and enum payloads** are heap-*boxed* on slot-in
  (`to_slot64`). A box is refcounted and carries the generated drop function
  for its payload, so its slot references are released like any other ARC
  value and the payload's own heap references are released when the last box
  reference dies. Since R-5.3 the header also carries the payload size and a
  copy callback (generated per type) used by region promotion.
- **Containers and closures** (List/Map/env) are slot-encoded handles
  with an ARC refcount: storing one retains it (`arc_retain_value`),
  releasing the owning slot/frame releases it. `rc == 0` poisons the
  handle against double release.

Consequence: mutating a nested container through an alias is visible to
every holder of that handle (`List[List[Int]]` inner mutation through
the outer slot), because the slot shares the same boxed/ARC'd storage.
There is no deep copy anywhere; there is no deep free either - see the
leak policy under the allocation helpers.

Longer-lived stores take their own reference. A struct field initialized
from a container retains it (unless the initializer hands over a fresh
handle), so the field outlives the initializer's scope. Closure returns
hand the env slot exactly one reference: a fresh handle is transferred,
a borrowed one is retained, and the closure's owned locals are released
before returning. A method that returns a container is analyzed as
fresh only when every return path hands back a fresh handle; shared
method names are treated conservatively as borrowing. A fresh temporary
with no local - a container receiver of a builtin method, a closure
operand passed to a HOF, a loop iterable - is adopted by the enclosing
block's release set (never by an aliasing accessor) instead of leaking.
A container local that is only an alias of a still-live source (never
reassigned, never returned, source never reassigned or index-released)
is not registered as owned: it takes no reference and is not released.

### Mutation and aliasing rules (W3.1)

- Containers are values at the language level only in assignment: `let b
  = a` for a List/Map copies the `{len, handle}` pair, not the elements;
  both bindings then alias the same backing store. Index assignment
  (`xs[i] = v`, `m[k] = v`) mutates the shared store.
- `slice`/`reverse`/`dedupe` produce a fresh store (copy); `append`,
  `pop`, `insert`, `remove`, index assignment mutate in place.
- Plain collections assume single-thread mutation (next subsection);
  the stdlib `Shared*` wrappers make mutation explicitly thread-safe.

### Thread-safety by API (W3.1 table)

| API | Contract |
| --- | --- |
| `List` / `Map` / `Queue` / `Deque` / `Stack` / `Set` | **Single-thread only.** No internal locking; concurrent mutation is undefined (see Thread safety). |
| `SharedList` / `SharedMap` / `SharedQueue` | Thread-safe: every operation takes the instance's internal mutex (condvar for the queue). Construction is a struct literal with fresh `aegis_mutex_new()`/`aegis_cond_new()` handles; `free()` releases them. May be captured **mutably** by closures in threaded builds (W3.3: their methods lock). |
| `Channel` | Thread-safe send/recv via mutex+condvar; single-consumer recommended (the `head` index is per-instance, not per-consumer). `recv` blocks until an item or `close`; `cap > 0` makes `send` block while full. Capturable like the `Shared*` wrappers. |
| `thread_spawn(closure)` | Detached, fire-and-forget (no join); the closure env is retained for the thread's lifetime. |
| Actors / event loop | Message-passing; payloads ride the thread-safe event queue. |

Compiler enforcement under `--threads > 1` (MT5): mutable globals and
closures capturing mutable locals are rejected (diagnostics `threading`);
sharing a plain collection across `thread_spawn` threads is *not*
enforced and remains the program's responsibility - use the `Shared*`
wrappers or channels.

## Strings (S5/S6)

An Aegis `Str` value is a pointer to a 24-byte header; owned strings keep
their bytes inline immediately after the header, one allocation per string:

```c
struct aegis_str {
    uint64_t len;    // byte length - .length() is a load, not strlen
    uint64_t hash;   // cached fnv1a_bytes result (0 = uncomputed)
    char    *data;   // len bytes + NUL at data[len]; bytes at (char*)(s+1)
};
```

Strings are immutable and **never freed** (no string `free`/ARC path exists),
so borrowed `data` pointers stay valid for the whole program - that is what
makes the outbound C boundary zero-copy and closure/event slot copies safe.
The cached hash is what the Map uses for `Str` keys (`map_hash` kind 3), so
repeated probes of the same key skip re-hashing; `hash==0` means "compute
lazily" (a computed 0 is stored as 1). String literals are emitted by
codegen as a constant `{ len, hash=0, data }` header global over a separate
NUL-terminated bytes global, content-interned so equal literals share one
pointer; the header stays writable because the runtime caches the hash into
it. The shared hash family is `fnv1a_bytes` (64-bit FNV-1a + finalizer,
seed `1469598103934665603`), used by `map_hash`, `aegis_hash_str`, and the
lazy `aegis_str_hash2` cache.

### Views (S6)

`substring`, `trim`, and `split` return zero-copy views: a fresh 24-byte
header whose `data` points into the parent's bytes (no byte copy). Views are
safe because strings are never freed - every parent outlives its views -
and views of views simply keep pointing into the original allocation. An
interior view is **not** NUL-terminated: the byte at `data[len]` belongs to
the parent. Consumers are therefore split in two:

- **Length-based** operations never need a terminator and never copy:
  `index_of`/`replace`/`split` scan with a `memmem`-style search over
  `(data, len)`, `print` uses `fwrite(data, 1, len)`, `to_int` parses by
  bounds, comparisons/hashing/`length` use the header fields.
- **NUL-walking** consumers (the outbound C boundary, `fopen` paths,
  `strtod`, the regex engine, `fprintf`) go through `aegis_str_data(s)`,
  which returns the borrowed pointer when `data[len] == '\0'` and
  materializes a leaked NUL-terminated snapshot otherwise - so only
  interior views pay, and only at that call site.

Whole-string `substring(0, len)` and a no-op `trim` return the receiver
itself (free identity); empty results share the single static empty string.

## String / list / map allocation helpers (L3c)

Modifying or allocating strings needs C-level work (all `Str` values are
`aegis_str*`):

| Helper | Signature | Role |
| --- | --- | --- |
| `aegis_str_trim(str)` | -> aegis_str* | zero-copy view of the trimmed span |
| `aegis_str_split(str, delim)` | -> list handle | split into `List[Str]` of view pieces |
| `aegis_list_join(list, sep)` | -> aegis_str* | join elements into a string |
| `aegis_str_to_upper(str)` | -> aegis_str* | ASCII uppercase copy |
| `aegis_str_to_lower(str)` | -> aegis_str* | ASCII lowercase copy |
| `aegis_str_repeat(str, n)` | -> aegis_str* | repeated string (fresh) |
| `aegis_list_contains(list, v)` | -> i64 0/1 | membership probe |
| `aegis_list_index_of(list, v)` | -> i64 | first match index, -1 absent |
| `aegis_list_reverse(list)` | -> list handle | fresh reversed copy |

`aegis_str_split` reuses the container helpers (`aegis_list_alloc(0)` +
`aegis_list_append`), and the compiler wraps the returned handle back into an
Aegis list value with `aegis_list_len` + `make_list_value`.

**Leak policy (ownership contract):** `aegis_list_free` releases only the
list's own slot array and bookkeeping. Nested elements - strings, boxed
structs/enums, and referenced containers - are intentionally **not**
released: strings are never freed (see Strings above), boxes are released
through their generated drop function when their last slot reference dies,
and a referenced container keeps its own ARC count. `aegis_buf_free` releases
a `StrBuf` backing buffer (the stdlib `StrBuf.free` calls it); an unfreed
buffer leaks exactly like a string. Callers therefore either retain
ownership or accept the documented leak; there is no deep-free path for
strings anywhere in the runtime.

## Regions (R-5.2)

A thread-local arena stack (`g_region`) backs the `region { ... }` statement:

| Helper | Signature | Role |
| --- | --- | --- |
| `aegis_region_push()` | -> i64 | push an arena frame (64 KiB blocks) |
| `aegis_region_pop()` | -> i64 | free every block of the top frame; contract fault if unbalanced |
| `aegis_region_bytes()` | -> i64 | live bytes in the top frame (0 outside) |
| `aegis_region_suspend()` | -> void* | clear the active arena, returning it (promotion copies) |
| `aegis_region_resume(prev)` | void | restore the arena suspended above |
| `aegis_str_promote(s)` | aegis_str* -> aegis_str* | deep-copy a string/view out of the region |
| `aegis_list_promote(l)` | int64_t* -> int64_t* | deep-copy a list, slots by `elem_kind` |
| `aegis_map_promote(m)` | int64_t* -> int64_t* | deep-copy a map, keys + value slots |

While a frame is active, `aegis_str_alloc` (inline bytes and view headers),
box headers and `aegis_buf_new` allocate from it through the internal
`region_alloc`, which grows a block list in 16-byte-aligned chunks and aborts
with an `oom` fault past the 4 GiB per-frame cap. Allocation is LIFO: a value
allocated inside a frame must not outlive its `pop` - the frontend's
`[region]` escape checker enforces that statically. Codegen emits a push for
each `region` statement and a pop on every exit path (block end, `break`,
`continue`, `return`, `?`).

R-5.3 promotion: when a value must leave the region, the analyzer records its
value expression and codegen copies it before the store, with the arena
suspended so the copy lands on the global heap. `Str` copies header and bytes
(a view's bytes, never the parent header); containers copy slot by slot;
`Named` payloads go through generated `aegis.copy.<Type>` glue, and box slots
clone via the header's size + copy callback. Types without copy glue are still
rejected at compile time.

## Fault reporting (M1 robustness)

Every fatal runtime path reports through one function and never resumes:

```
AEGIS FAULT [<kind>] <detail>
  context: <request or operation, optional>
```

Kinds: `contract`, `bounds`, `missing_key`, `division_by_zero`, `overflow`,
`null_handle`, `invalid_handle`, `closure_slot`, `event_payload`, `actor`,
`oom`, `stack_overflow`, `ffi`, `unreachable`. Contract messages carry
`Struct.method` and `file:line:col`. Integer division/remainder is checked at
every width (zero divisor, `INT_MIN / -1`) instead of relying on LLVM UB.

`--main` executables install a crash handler at entry: POSIX signal handlers
(`SIGSEGV/SIGFPE/SIGABRT/SIGBUS/SIGILL`, alternate stack for stack overflow,
`backtrace_symbols_fd`); Windows an unhandled-exception filter with
`CaptureStackBackTrace`. A fault sets a flag so `abort()` does not double-report.
`Result`-returning `main` prints its error payload before exiting.

`Http.serve` is a supervised S2 service (`aegis_service_start/wait/listener`):
the parent owns the listener and restarts crashed workers (backoff, circuit
breaker); POSIX workers are forked, Windows workers re-exec with an inherited
listener handle. `serve_inline` keeps the single-loop behavior.

## Thread safety (W1.3 / R6 contract)

- **Thread-local error/result buffers.** `g_tls_err` (TLS errors) and
  `g_exec_stdout/stderr/error` (process capture) are `_Thread_local`:
  each thread reads only its own last error/output; concurrent
  `aegis_os_exec` calls on different threads cannot overwrite each
  other's captured output, and `exec_stdout()`/`exec_error()` must be
  called on the thread that ran the exec.
- **Init-once process globals** (`g_wsa_init`, the crypto/SSL state, the
  interned one-byte string table) are not mutex-protected: they follow an
  init-once pattern where the first call initializes and later calls are
  no-ops. The byte-string table uses an atomic state so a racing thread
  waits for the initializer instead of observing half-written entries;
  the other flags write identical state. They are not hot paths, so no
  lock is taken.
- **Thread-local mutable state** (`g_tls_err`, the exec capture buffers,
  the PRNG state, the WebSocket close code): each thread has its own
  copy, so `rand_seed` and the last WS close code only affect the
  calling thread.
- **String hash cache** writes are relaxed atomics: concurrent readers
  of the same `aegis_str` observe either 0 or the final hash (the value
  never changes once computed), so the lazy cache is a defined race.
- **FFI callback registry** (`aegis_registry_set/get`) is mutex-guarded
  on both platforms; entries are never removed, so callback environments
  live for the whole program (see Callbacks).
- **Collections are thread-unsafe for shared mutation.** List/Map
  bookkeeping has no internal locking; the ARC atomics protect only the
  refcount. Concurrent structural mutation of the same List/Map from
  multiple threads is undefined. Shared mutation must opt in through the
  stdlib `SharedList`/`SharedMap`/`SharedQueue`/`Channel` (internally
  mutex-guarded) or message passing (actors); under `--threads`, the
  compiler rejects mutable globals and closures capturing *plain*
  mutable locals (MT5), while capturing the shared wrappers mutably is
  allowed (W3.3 - their methods lock). Sharing a plain collection across
  `thread_spawn` threads is not enforced and remains the program's
  responsibility.

## Process execution (W1.2 contract)

`aegis_os_exec` / `aegis_os_shell` are **synchronous**: the calling
thread blocks until the child exits. There is no timeout and no kill API
- the caller controls which program runs. Result accessors are
per-thread (`_Thread_local` slots), so concurrent execs on different
threads cannot overwrite each other's `exec_stdout()` /
`exec_stderr()` / `exec_error()`; read them on the thread that ran the
exec.

- **Spawn errors** (missing program, EACCES, fork/CreateProcess failure)
  return -1 with `exec_error()` set - in both capture and non-capture
  mode (POSIX reports the child's `errno` over a close-on-exec pipe;
  Windows fails in `CreateProcess`). A child that starts but fails
  reports its exit status instead (128+signal on POSIX).
- **Output capture is length-based**: whatever the child wrote before
  exiting is preserved exactly; partial output is not truncated at a
  NUL.
- **Inherited descriptors.** POSIX children inherit only descriptors
  without `O_CLOEXEC` (every runtime pipe sets `FD_CLOEXEC`); other
  application descriptors without the flag are inherited - standard
  fork/exec behavior. Windows children inherit exactly the capture pipe
  write ends and stdin, enforced with a `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`
  attribute so no other process handle leaks into the child.
- POSIX uses `fork` + `execvp`; between the two only async-signal-safe
  calls run, so in a multi-threaded program spawning is best-effort -
  prefer spawning from the main thread.

## Closures (L3a)

Closures are `i64(i64 env, args...) -> i64` function pointers paired with a
heap environment slot block. Environments are capture-by-value; each capture
slot carries a kind tag (0 scalar, 1 List, 2 Map, 3 String, 4 closure env) in a
parallel `kinds` array. The runtime retains captures on capture and releases
kinds 1/2/4 when the environment dies (strings are never freed); the compiler
emits saved/stored body closures so the environment is restored around every
indirect call.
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

C still sees `char*`. At the boundary the compiler converts both ways:

- **Outbound** (Aegis -> C): every `Str` argument at an extern call is
  lowered through `aegis_str_data(s)` - a NUL-terminated pointer into the
  `aegis_str`, borrowed for owned/suffix strings and a leaked snapshot for
  interior views (S6) - so C receives `char*`, usually with no copy. Because
  strings are never freed, the buffer outlives any C call (a callee may
  retain it).
  The intrinsic `aegis_str_cstr` is exempt (it takes an `aegis_str*`
  directly); every other extern sees the conversion.
- **Inbound** (C -> Aegis): codegen wraps every `-> Str` extern result and
  every `out name: Str` readback: `load the raw char*`, `call
  aegis_str_from_cstr` (snapshot into a fresh `aegis_str`, NULL maps to the
  shared empty string), and use the copy as the Str value - storing it back
  into the out slot so the bound local reads the snapshot. The intrinsics
  `aegis_str_cstr`/`aegis_str_from_cstr` are exempt from the return wrap
  (`is_str_marshal_intrinsic`), so calling them never double-copies.
  Because strings are never freed, the snapshot is as durable as any other
  string produced by `aegis_str_cat` / `aegis_str_of_int`.

## Callbacks (I5)

An extern signature declaring a param of type `fn(A, B) -> R` describes a C
function pointer with that exact C signature (`void` when `R` is `Empty`; the
cb signature only admits C-scalar and `Str` params — no containers, no
`Handle[Tag]`). Codegen lowers each closure argument at an extern call site in
two pieces:

1. **The closure itself** (`aegis.lambda.N`) — the normal L3 slot-function
   `i64 @aegis.lambda.N(i64 %env, i64 %a, ...)`, plus its env block whose slot 0
   stores the fn pointer.
2. **The thunk** (`aegis.cb.N`) — a real C-ABI function
   `{ret_ty} @aegis.cb.N({c_param_ty} %0, ...)` whose body:
   - looks its *own code address* up in the callback registry
     (`call ptr @aegis_registry_get(ptr @aegis.cb.N)`) to recover the env;
   - loads the closure fn pointer from env slot 0
     (`call i64 @aegis_env_get(ptr %cb.env, i64 0)`);
   - converts each C argument into an i64 slot (`cb_arg_to_slot` — bitcast for
     Float/Bool/sized widths, no-op for Int, `aegis_str_from_cstr` + slot for
     Str) and, when the slot fn returns a value, converts the slot result back
     (`cb_slot_to_ret` — bitcast to the C return type; for Str the slot's
     `aegis_str*` goes through `aegis_str_data` so C gets the borrowed
     `char*`);

   then `inttoptr`s the slot fn to `i64(i64, i64, ...)` and calls it
   indirectly, returning the marshaled result (a `void` thunk calls and `ret`s
   nothing).

The callsite that owns the closure records the pairing
(`call void @aegis_registry_set(ptr @aegis.cb.N, ptr %cb.env)`) right before
the extern call and passes the thunk address where C expects the callback. The
registry is a growable, mutex-guarded runtime table (runtime.c, next to
`aegis_env_set`), keyed by thunk address, and entries are never removed: an
env block stays retrievable for the whole program, so the C side may invoke
the callback after the calling statement has returned (e.g. a UDF or a
callback that only fires during a later call), and the captures it closes
over are still live. Per-call sites create fresh thunk+closure pairs, so a
callback registered in a loop captures per-iteration state correctly.

## C-layout extern structs (I6/I9)

`extern struct Name { f: T, ... }` is a `repr(C)`-equivalent: the C compiler
owns layout, Aegis never reorders or pads fields. Semantic analysis computes a
`c_size`/`c_align` per struct from the field set (scalars, `Handle[Tag]`, nested
extern structs) and rejects anything C cannot represent as raw data — owned
containers, Aegis structs, and `mut`/`pub` fields. A C-layout struct may be
returned by value (I9); a non-extern Aegis struct return is rejected.

Codegen declares each extern fn's struct params behind the host C ABI
(`codegen::is_c_struct`):

- **Windows x64 (COFF):** clang passes aggregates ≤8 bytes by value and anything
  larger **by reference**, so a >8-byte struct param is declared `ptr` and the
  callsite passes a pointer. A struct-typed local is an aggregate; the callsite
  passes that pointer directly when it already has one (a local/field backing
  def), or does `alloca` + `store` a literal copy and passes the alloca.
- **SysV (ELF):** up-to-16-byte aggregates pass by value, so the param is a
  `{ i64, i64 }`-style aggregate `param_ty`. The callsite builds a `StructValue`
  for literals or `load`s from the local's `PointerValue`.
- **`out name: T`** is `T*` on every target — the `ptr` param is the address of
  the fresh slot (I3), the C callee writes through it, and field reads pull from
  the backing store. `nil`/`null` `Handle[Tag]` fields ride as `i64 0`.

Struct **returns** by value (I9) mirror the param rules. When the aggregate does
not fit the target's register-return rule (**>8 bytes on Windows x64**, **>16 on
SysV**) the C callee returns through the hidden struct-return pointer, which the
front-end reproduces explicitly: the extern fn is declared `void` with a leading
`ptr` param, and the callsite allocates a slot in its entry block, passes the
slot's address as the first argument, and loads the aggregate back out. Smaller
aggregates return in registers and are bound directly; either way the result is
an ordinary struct value.

The IR snapshot asserts the param split literally (`declare i64 @pnt_sum(ptr,
ptr)` win64 vs `{ i64, i64 }, { i64, i64 }` SysV); the e2e suite links
`struct_host.c` so a clang-compiled host and the Aegis side agree on the same
structs (`struct stat`-shaped `Stats`, handle-chain `Node`, nested `Box`,
register- and sret-sized returns via `pnt_make`/`box_make`/`stats_make`).

## Hot-swap security (H5)

**Trust model.** The host owns a key ring, never the module directory. Set
`AEGIS_TRUSTED_KEYS` to a file of lines:

```
hmac-sha256       <keyid>  <hex key>
ecdsa-p256-sha256 <keyid>  <130 hex: 04||X||Y uncompressed point>
```

A module's `<module>.sig` is one line naming the algorithm and key id:

```
aegis-sig-v1 alg=hmac-sha256 keyid=dev1 sig=<64 hex>
aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig=<128 hex r||s>
```

A bare 64-hex `.sig` is the legacy v0 *integrity-only* checksum; it is never
treated as authenticity. Unknown fields/algorithms, duplicate keys, malformed
hex, oversized `.sig`, missing keys and bad digests all fail closed.

**Policy.** With a key ring configured, hot-swap requires a valid signature;
`AEGIS_ALLOW_UNSIGNED_MODULES=1` explicitly opts out for unsigned/legacy
modules only (a present-but-invalid signature is never bypassed). Without a
key ring, unsigned modules are allowed with a warning unless
`AEGIS_REQUIRE_SIGNED_MODULES=1`. `Module.verify` succeeds only for an
authenticated signature.

**Swap pipeline.** `Module.actor_hot_swap(actor_id(actor), path)` verifies the
path (regular file, allowlisted `.dll/.so/.dylib` extension, no `..`, no
symlink/reparse escape), the signature, then loads the candidate, checks the
version, calls `aegis_swap_init(ctx)` when exported, and migrates. Versions are
monotonic: authenticated modules may not claim version 0, and downgrades are
rejected. The module ABI is scalar-only:

```
export fn aegis_swap_version() -> Int
export fn aegis_swap_init(ctx: Int) -> Int            // 0 = success
export fn aegis_swap_migrate(old_state: Int) -> Int   // legacy: 0 = failure
export fn aegis_swap_migrate_ex(old_state: Int) -> Int // v2: INT64_MIN = failure
```

`migrate_ex` is preferred when present. On any failure the actor keeps its
instance, version, loaded module and event dispatch; the candidate is
unloaded. On success the previous module is unloaded after the commit. The
previous actor instance is intentionally not freed (a reentrant/in-flight
frame may still hold it).

Return codes: `0` ok, `-1` invalid actor / threaded build / reentrant swap,
`-2` verification or policy failure, `-3` load failure, `-4` init failure,
`-5` migration failure, `-6` version rejection or actor changed mid-swap.

Hot-swap is single-threaded only (MT6 excluded) and swapping the actor whose
handler is currently running is rejected. Signatures prove origin, not
sandboxing: a verified module is native code running in-process, so only
swap trusted signed modules.

**Audit.** When `AEGIS_WORKSPACE` is set, every swap attempt appends one line
to `<workspace>/.aegis/swap_audit.log` with actor, path, old/new version,
digest, result and reason. Fields are sanitized (control characters become
`_`), the append is a single `O_APPEND` write, and new files are `0600`
(POSIX). `Module.audit(workspace, path, result)` exposes the same log to
programs.