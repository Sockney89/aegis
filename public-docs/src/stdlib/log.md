# Logging

`stdlib/log.aegis` provides a small structured logger.

```aegis
let log = Log {}
log.set_level(1)
log.info("started")
log.warn("low disk")
```

| Method | Notes |
| --- | --- |
| `Log {}` / `new()` | fresh logger: level 1, stdout, no rotation |
| `set_level(n)` | 0=debug,1=info,2=warn,3=error |
| `set_file(path)` | write to file instead of stdout |
| `write_line(level, msg)` | low-level emit behind the level check |
| `debug/info/warn/error(msg)` | emit if level allows |

## New in 0.1.4

- set_json(on) - emit JSON lines (properly escapes backslashes and control chars).
- set_max_bytes(n) - size-based rotation (renames to .1).

## Context fields and destinations

| Method | Notes |
| --- | --- |
| `with(key, value)` | attach a context field to every following line (JSON member, or `key=value` in text mode) |
| `set_stderr()` | write to stderr instead of stdout or a file |

JSON lines carry the level as a name (`"level":"info"`) and every field from
`with`, e.g. `{"ts":"...","level":"warn","msg":"slow","request":"abc"}`.
File output appends through the file-handle API (no full reread per line), and
rotation still moves the old file to `<path>.1`.
