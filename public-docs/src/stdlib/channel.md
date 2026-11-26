# Channels

`Channel[T]` is a thread-safe FIFO queue for passing values between threads.
It now supports a **blocking** `recv`: `recv()` blocks until a value is
available or the channel is closed. `try_recv` remains non-blocking.

```aegis
let mut ch = Channel[Int] { items: [], closed: [], head: 0, lock: <mutex>, cond: <cond> }
ch.send(10)
ch.send(20)

match ch.try_recv() {
    some(n) => { println(str(n)) } // 10
    none => { println("empty") }
}

// blocking receive (waits until a value or close)
match ch.recv() {
    some(n) => { println(str(n)) } // 20
    none => { println("closed/empty") }
}

ch.close()
println(str(ch.is_closed())) // true
ch.free()
```

| Method | Returns | Behavior |
| --- | --- | --- |
| `send(value)` | `Empty` | Appends a value and wakes one waiter. |
| `try_recv()` | `Option[T]` | Removes and returns the oldest value, or `none`. Non-blocking. |
| `recv()` | `Option[T]` | Blocks until a value is available or the channel is closed. Returns `none` when closed and empty. |
| `close()` | `Empty` | Marks the channel closed and wakes all waiters. |
| `is_closed()` | `Bool` | Reports the closed flag. |
| `len()` | `Int` | Number of queued values. |
| `free()` | `Empty` | Releases the mutex and condition variable. |

`Channel[T]` is generic. Construct with all fields; `lock` and `cond` must be
fresh handles. Use `free()` when done to avoid leaking the handles.

The implementation uses a mutex + condition variable; `send` signals one waiter,
`close` broadcasts. Repeated receives no longer copy the whole list in the
blocking path? Actually `recv` still slices the list; for high-throughput use
`SharedQueue` instead.
