# File IO & stdin

These are value-level compiler builtins (like `print` / `argc`), implemented in
`compiler/runtime/runtime.c`. Failures are values: `read_file` and `read_line`
return `Result[String, String]`, and `write_file` returns `Result[Int, String]`
(bytes written). Files are read/written as raw bytes; `read_line` is the only
operation that strips a newline.

| Function | Returns | Notes |
| --- | --- | --- |
| `read_file(path)` | `Result[Str, Str]` | whole file; `err` when it cannot be opened/read |
| `write_file(path, content)` | `Result[Int, Str]` | bytes written; `err` on failure |
| `file_exists(path)` | `Bool` | |
| `read_line()` | `Result[Str, Str]` | one line from stdin, trailing newline stripped; `err` at EOF |

```aegis
match read_file("notes.txt") {
    ok(text) => { println(text) }
    err(why) => { println("read failed: " + why) }
}
match write_file("out.txt", "hello\n") {
    ok(n) => { println(str(n) + " bytes") }
    err(why) => { println(why) }
}
```

Paths are ordinary `String`s; the separator is not abstracted
(`"C:/tmp/a.txt"` and `"dir/file"` both work). The argument type is checked:
`read_file(42)` fails with `read_file path must be a String, got Int`.

A `match` on a `Result` binds its payload by reference, so a bound `String`
supports the full string surface. This needed a codegen fix (a match-bound
payload was treated as an lvalue slot); it is exercised by
`tests/e2e/io_suite.aegis`, which round-trips a scratch file passed as
`arg(1)` and checks the `err` path on a missing file.

The stdlib is not auto-loaded: these IO builtins need no `import`, but
seed-module methods (for example `String.replace`) require
`stdlib/mathstr.aegis` among the compiler inputs.
