# Testing Helpers

`Test` provides lightweight assertion and reporting helpers for executable
test suites. It does not discover tests or change the process exit code by
itself; a suite normally tracks its own pass/fail count and returns it from
`main`.

```aegis
struct App {}

impl App {
    fn main(self) {
        let t = Test {}
        let mut passed = 0
        let mut failed = 0
        if t.assert_eq_int(2 + 2, 4, "addition") {
            passed = passed + 1
        } else {
            failed = failed + 1
        }
        t.run("basic checks", failed == 0)
        t.summary(passed, failed)
    }
}
```

| Method | Returns | Purpose |
| --- | --- | --- |
| `assert_true(condition, message)` | `Bool` | Reports a failed Boolean assertion. |
| `assert_eq_int(actual, expected, message)` | `Bool` | Compares two `Int` values. |
| `assert_eq_str(actual, expected, message)` | `Bool` | Compares two strings. |
| `run(name, passed)` | `Empty` | Prints `PASS` or `FAIL` for a named group. |
| `summary(passed, failed)` | `Empty` | Prints aggregate counts. |

Assertions print failure details and return `false`; they do not abort the
program. This makes the helper suitable for accumulating several failures.

## Property-based testing

Deterministic generators (seeded, replayable) and `for_all` drivers:

| Method | Returns | Notes |
| --- | --- | --- |
| `seed(s)` | `Empty` | reseeds the generators; printed on failure for replay |
| `gen_int(lo, hi)` | `Int` | inclusive range |
| `gen_str(max_len)` | `Str` | printable ASCII, length 0..max_len |
| `gen_bool()` | `Bool` | |
| `for_all_int(n, lo, hi, check, label)` | `Bool` | runs `n` cases; on failure prints input + seed |
| `for_all_str(n, max_len, check, label)` | `Bool` | |
| `for_all_bool(n, check, label)` | `Bool` | |

```aegis
let t = Test {}
t.seed(42)
let ok = t.for_all_int(200, -1000, 1000, |x: Int| x + 0 == x, "identity")
```

Annotate the closure's parameter type (`|x: Int|`): lambda parameter types
are not yet inferred from the receiving `fn` type.
