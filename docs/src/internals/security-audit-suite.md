# Security Audit Suite Design (Aegis)

This document designs (but does not implement) a project for evaluating the
security and safety of applications built with Aegis. It targets four areas:
memory safety, concurrency safety, operational stealth/observability, and
network-facing attack resistance (including RCE).

## Goals

- Find memory leaks, use-after-free, double-free, and buffer overflows in
  Aegis programs and the runtime.
- Detect data races and deadlocks in threaded builds (`--threads N`).
- Assess how much a running Aegis binary reveals about itself
  (symbols, paths, error messages, timing, file artifacts).
- Evaluate the HTTP server and FFI surfaces for injection, traversal, DoS,
  and remote code execution.
- Produce repeatable, automatable reports suitable for CI.

## Non-goals

- No changes to the compiler or runtime in this design.
- No claim of formal verification; this is an empirical audit suite.

## Threat model

Assets:
- Source code and embedded data in the binary.
- Host filesystem and process memory.
- Network clients and downstream services.

Adversaries:
- Remote unauthenticated HTTP client.
- Malicious input files / environment variables.
- Local user with shell access.
- Supply-chain attacker modifying stdlib or runtime objects.

Trust boundaries:
- Aegis program <-> C runtime (FFI).
- Aegis program <-> filesystem/network.
- Worker threads <-> shared state (SharedList/SharedMap, actor instances).

## Suite architecture

```
aegis-security-suite/
  fuzz/                 # libFuzzer/AFL harnesses
  memcheck/             # ASan/TSan/UBSan/Valgrind configs
  concurrency/          # race/deadlock stress programs
  net/                  # HTTP attack corpus + clients
  stealth/              # binary inspection + timing probes
  ffi/                  # FFI boundary abuse cases
  oracles/              # expected outcomes / invariants
  runner/               # CI driver, report aggregation
```

Each subproject ships Aegis programs plus harness scripts. Reports are JSON
with pass/fail, sanitizer output, and timing.

## 1. Memory safety

### Targets
- String operations (concat, split, substring, replace, interpolation).
- List/Map container growth and indexing.
- ARC retain/release on assignment and scope exit.
- Struct/enum boxing and closure env blocks.
- FFI handle lifetime (Handle[T]).

### Methods
- Build runtime and programs with AddressSanitizer + UndefinedBehaviorSanitizer
  on Linux (`-fsanitize=address,undefined` via clang).
- Run existing e2e suites under ASan.
- Add allocation stress tests: deep recursion, large lists/maps, repeated
  string concatenation.
- Valgrind `--leak-check=full` on representative binaries.
- Fuzz the lexer/parser/semantic with `cargo fuzz` (libFuzzer) to find panics
  and OOM.

### Invariants to check
- No leaks on normal exit (Valgrind clean).
- No use-after-free on closure capture and list/map aliasing.
- ARC refcounts return to zero for all owned containers.
- FFI handles are not dereferenced by Aegis code.

### Deliverables
- `memcheck/report.md` with sanitizer summaries.
- Regression tests added to `tests/e2e/` for any confirmed bug.

## 2. Concurrency safety

### Targets
- `--threads N` worker pool (MT3).
- Event queue mutex (MT2).
- Atomic ARC (MT1).
- SharedList/SharedMap (MT7).
- Actor instance state under concurrent events.
- Closure capture of mutable variables (MT9 enforcement).

### Methods
- TSan builds of threaded programs.
- Stress harness: many actors, high event rates, SharedList/SharedMap
  contention, closure-heavy workloads.
- Deadlock detection via timeout-based runner (kill if hung).
- Property tests: counters remain consistent, no lost updates.

### Invariants to check
- No data races reported by TSan.
- No deadlocks under bounded runtime.
- Actor state transitions are serialized per actor (affinity).
- Shared collections preserve invariants under concurrent push/pop/insert.

### Deliverables
- `concurrency/stress.aegis` programs and runner.
- TSan report with race locations.

## 3. Operational stealth / observability

### Targets
- Binary metadata (symbols, debug info, paths).
- Runtime error messages (paths, internal names).
- Timing side channels.
- File artifacts (`orders.csv`, `report_*.csv`, `.aegis/wal.log`, snapshot.json).
- Network behavior (keep-alive, error responses).

### Methods
- Inspect binaries with `strings`, `objdump`, `readelf`, PDB analysis.
- Check for embedded source paths and absolute paths.
- Measure response timing variance for secret-dependent branches.
- Audit file writes for predictable names and permissions.

### Invariants to check
- Release binaries are stripped (no debug symbols in shipped build).
- Error messages avoid absolute paths and internal identifiers.
- No temporary files left after crash.
- Predictable file names do not enable traversal or overwrite.

### Deliverables
- `stealth/checklist.md` with findings.
- Recommended compiler flags (strip, no debug info) documented.

## 4. Network and HTTP security

### Targets
- Request parsing (`parse_request`, `read_request`).
- Path handling and routing.
- Header handling and injection.
- Keep-alive and connection limits.
- TLS configuration.
- File writes triggered by requests (`/order`, `/report`).

### Attack corpus
- Malformed HTTP requests (missing terminators, oversized headers, CRLF injection).
- Path traversal (`../`, encoded slashes, null bytes).
- Header injection and duplicate headers.
- Slowloris / large body DoS.
- Keep-alive abuse (many requests on one connection).
- TLS misconfiguration (wrong cert, expired, hostname mismatch).

### Invariants to check
- Malformed requests return 400 without crash.
- No path traversal outside intended directory.
- No CRLF injection in responses.
- Connection and body size limits enforced.
- TLS verification rejects bad peers.

### Deliverables
- `net/corpus/` with request files.
- `net/report.json` with pass/fail per case.

## 5. FFI and RCE surface

### Targets
- `extern "C"` declarations and C layout structs.
- `export fn` ABI and parameter marshaling.
- Handle opacity and null safety.
- SQLite/OS module usage patterns.

### Methods
- Fuzz FFI boundaries with malformed inputs.
- Test null/invalid handles.
- Review for command injection in `os.exec`/`shell`.
- Review SQL string construction for injection.

### Invariants to check
- No unsafe dereference of handles in Aegis code.
- OS exec inputs are validated/escaped.
- SQL uses parameter binding, not string concatenation.

### Deliverables
- `ffi/review.md` with findings and mitigations.

## Tooling and CI integration

- Linux: ASan/TSan/UBSan + Valgrind + libFuzzer (cargo fuzz).
- Windows: debug builds with page heap (gflags) for heap corruption.
- Load testing: wrk/hey against `aegis_api` and Python baseline.
- Report aggregation: JSON -> markdown summary.
- Nightly runs on release builds.

## Success criteria

- Zero sanitizer errors on core suites.
- No crashes under fuzzing for 24 hours.
- HTTP server passes attack corpus with no 5xx or hangs.
- Documented hardening recommendations integrated into toolchain docs.

## Implementation notes (future)

- Add `--sanitize` build flag to compile with sanitizers.
- Add `aegis fuzz` subcommand for corpus replay.
- Add runtime counters for allocations and refcounts (debug builds).
- Consider seccomp/AppContainer for execution tier if added later.
