# Post-0.4 Implementation Program

This is the execution plan for the nine remaining improvement areas requested
after Aegis 0.4.0. It is intentionally implementation-oriented: each
workstream has a scope boundary, dependencies, acceptance gates, and a
release-sized milestone. The plan excludes MT6 (multi-threaded hot-swap).

## Operating Rules

- Work in milestone-sized commits; each milestone must leave `cargo test`, the
  native E2E suite, and the Linux/WSL gate green.
- Preserve the C ABI and existing source compatibility unless a deliberate
  migration is documented first.
- Add a focused regression test before or with every correctness fix.
- Benchmark before and after performance work; do not accept a benchmark claim
  without a reproducible workload and accuracy check.
- Update `ROADMAP.md`, relevant internal notes, and user-facing docs whenever a
  public API, runtime contract, or observable behavior changes.
- Keep agent-first workflows working: MCP streaming, workspace diagnostics,
  JSON reports, and deterministic materialization remain release gates.

## Sequence

The recommended order is:

1. W1 Runtime correctness and remaining hardening
2. W2 String/character performance
3. W3 Core collections and shared-state ergonomics
4. W4 Networking and HTTP maturity
5. W5 Data and serialization depth
6. W6 OS/process and file-I/O depth
7. W7 Security and cryptography
8. W8 Observability and testing
9. W9 Language/tooling gaps

W1 and W2 reduce risk and improve the measurement foundation for the later
workstreams. W4-W7 may run in parallel after their shared runtime prerequisites
are complete. W8 should land before the larger W9 language changes so those
changes have stronger regression coverage.

## W1 - Runtime Correctness and Hardening

### Scope

- Finish remaining allocation/bounds items in R1/R2: nested container ownership
  policy, integer overflow checks in all size calculations, `sqrt` behavior,
  and `ord`/`chr` bounds.
- Finish the remaining process-execution review: inherited handles/file
  descriptors, child lifetime, timeout/termination behavior, partial output,
  and concurrent access to execution result storage.
- Resolve deferred R6 decisions with a documented model: thread-local error
  state, once-only initialization for process-global subsystems, and explicit
  thread-unsafe collection boundaries.
- Add sanitizer-oriented runtime tests where supported by the host toolchain.

### Milestones

- W1.1 allocation and integer-size audit
- W1.2 process, module, and audit-log safety
- W1.3 concurrency contract and global-state initialization
- W1.4 sanitizer/regression pass

### Acceptance gates

- No unchecked allocation-size multiplication in the audited runtime paths.
- No known runtime leak, UAF, double-release, or full-table infinite loop in
  the regression suite.
- Concurrent process calls do not overwrite another call's captured output.
- Windows and Linux runtime objects build from the same source and pass the
  runtime smoke tests.

## W2 - String and Character Performance

### Scope

- Extend the mutable runtime-backed `StrBuf` primitive with measured fast paths
  for append, reserve, numeric formatting, and file output.
- Add and use allocation-free byte access (`Str.byte_at`) in char-heavy stdlib
  and benchmark code.
- Audit string indexing, split, trim, replace, JSON/HTTP serialization, and
  CSV parsing for avoidable temporary strings.
- Add a tokenization benchmark and a serializer benchmark before optimizing
  further.
- Defer zero-copy string views and ARC loop optimization until measurements
  show W2 still needs them.

### Milestones

- W2.1 StrBuf benchmark and stdlib migration
- W2.2 char-heavy loop migration to `byte_at`
- W2.3 JSON/HTTP/CSV builder migration
- W2.4 before/after benchmark report and regression gate

### Acceptance gates

- `StrBuf.reserve` changes capacity behavior measurably and never regresses
  output correctness.
- Tokenization and serialization workloads have deterministic golden outputs.
- No new per-character allocation in the migrated hot loops.
- Benchmark results record throughput, latency, allocation count where
  available, and compiler/runtime versions.

## W3 - Collections and Shared-State Ergonomics

### Scope

- Complete collection correctness/performance gaps: string-aware dedupe,
  specialized or cached string-key hashing where measurements justify it,
  shared collection generalization, and bounded queue/channel behavior.
- Define the ownership contract for nested containers in lists/maps.
- Add SharedQueue, blocking channel primitives, condition variables, and
  read/write locking only where the runtime contract can remain explicit.
- Keep shared mutation opt-in and reject unsupported sharing under `--threads`.

### Milestones

- W3.1 collection benchmark matrix and ownership tests
- W3.2 string-key map/dedupe optimization
- W3.3 shared collection and blocking-channel API
- W3.4 threaded stress and race-oriented regression suite **`[x]` done**; see `ROADMAP.md` Concurrency W3.4; `tests/e2e/thread_stress.aegis`, `stress_thread`, `tools/tsan.sh`, `tools/leak.sh`, `tools/leak.ps1`, `tools/lsan.supp`. Verified `cargo test`, `tests/e2e.ps1`, `tests/e2e.sh`, `tools/leak.ps1`, `tools/tsan.sh`, TSan, leak. Remaining leak-gate policy R7.

### Acceptance gates

- Collection APIs specify ownership, mutation, and thread-safety behavior.
- Existing List/Map/Queue/Deque/Channel suites remain compatible.
- Shared collection stress runs without lost updates or deadlocks.

## W4 - Networking and HTTP Maturity

### Scope

- HTTP client: cookies, correct redirect method/body rules, multipart bodies,
  streaming bodies, retries, timeouts, and proxy support.
- HTTP server: routing trie, middleware, CORS, compression, chunked transfer,
  multipart parsing, request limits, rate limiting, and safe static files.
- Network layer: IPv6, Unix domain sockets, DNS abstraction, connection
  pooling, client certificates, ALPN/SNI improvements, and non-blocking APIs.
- WebSocket: client support, close-code handling, SSE helpers, and complete
  framing behavior.
- Add persistent-connection and pipelining examples to prevent benchmark
  harness connection setup from dominating measurements.

### Milestones

- W4.1 HTTP correctness/security (limits, routing, CORS, redirects)
- W4.2 streaming bodies and persistent connections
- W4.3 IPv6/Unix sockets/DNS/pooling
- W4.4 WebSocket/SSE/client maturity
- W4.5 HTTP/2 or gRPC feasibility decision (implementation only if justified)

### Acceptance gates

- Protocol fixtures cover malformed input, limits, keep-alive, pipelining,
  redirects, TLS, and connection shutdown.
- Load tests report throughput and p50/p95/p99 latency with connection reuse.
- No regression in TLS verification or WebSocket-over-TLS behavior.

## W5 - Data and Serialization Depth

### Scope

- SQLite driver implementing the existing DB traits: prepared statements,
  transactions, migrations, and error mapping.
- JSON: full Unicode escapes, streaming parser/encoder, schema validation,
  JSON Pointer/Path completion, and arbitrary-precision number policy.
- CSV/Table: typed columns, streaming encode/decode, import/export, and clear
  delimiter/quoting/error behavior.
- Serialization derives for structs and stable binary-format adapters where
  the ABI and ownership model are ready.
- Regex capture groups and structured match results.

### Milestones

- W5.1 SQLite trait driver
- W5.2 JSON correctness and streaming **[x]**; see ROADMAP.md Data (unicode escapes, depth limit, JsonStream, schema subset in jsonschema.aegis).
- W5.3 CSV/Table typed and streaming APIs **[x]**; see ROADMAP.md Data (CsvTable, CsvStream, encode_into, Table.markdown).
- W5.4 serialization/regex extensions **`[x]` regex done**; see `ROADMAP.md` Data (AST engine, captures, `Match` API); serialization derives landed (@derive(JsonCodec, CsvCodec)); binary formats remain open.

### Acceptance gates

- Golden fixtures and round-trip tests are shared across all formats.
- Large inputs are bounded/streamed rather than loaded unnecessarily.
- Error locations and malformed-input behavior are deterministic.

## W6 - OS, Process, and File-I/O Depth

### Scope

- Process streams: stdin/stdout/stderr streaming, wait/kill, signals, PTY,
  environment inheritance, working directory, detach/daemonize, and timeouts.
- File I/O: buffered readers/writers, byte arrays, file locks, metadata,
  directory walking, watching, and atomic/transactional update semantics.
- Platform directories and capabilities with Windows/POSIX behavior documented.

### Milestones

- W6.1 streaming child-process API
- W6.2 byte-oriented buffered file API **`[x]`**; see `ROADMAP.md` (stdlib/io.aegis File handles).
- W6.3 metadata, locks, watchers, and recursive filesystem semantics **`[~]`** metadata/walk, locks and non-recursive watching done; recursive watching and macOS kqueue/FSEvents remain.
- W6.4 platform capability matrix and examples

### Acceptance gates

- Child processes cannot hang indefinitely without an explicit policy.
- Partial writes, interrupted reads, and cleanup failures are surfaced.
- Windows/POSIX fixtures agree where semantics are intended to be portable.

## W7 - Security and Cryptography

### Scope

- Password hashing and secure credential storage guidance.
- Hashing: BLAKE2/BLAKE3 and legacy SHA-1 only where explicitly required.
- RSA/ECDSA signing and verification, X.509 parsing, and certificate policy.
- JWT algorithms beyond HS256, OAuth2/OIDC helpers, CSRF/session helpers.
- Sandboxing policy for subprocesses, filesystem access, and future execution
  tiers; keep compile-only agent workflows deterministic.

### Milestones

- W7.1 password hashing and secret-handling contract
- W7.2 hash/signature primitives
- W7.3 certificates and JWT algorithm coverage
- W7.4 OAuth/session/CSRF helpers and security review

### Acceptance gates

- Every cryptographic API names its security assumptions and failure modes.
- Negative tests cover malformed keys, signatures, certificates, and tokens.
- No insecure default (verification bypass, predictable randomness, or silent
  downgrade) is introduced.

## W8 - Observability and Testing

### Scope

- Structured logging: syslog/journald adapters, rotation policy, redaction,
  correlation IDs, and tracing/metrics integration.
- Test discovery, fixtures, coverage hooks, property-based testing, and
  deterministic subprocess/integration tests.
- Profiling/debug hooks, allocation counters, stack traces, and richer runtime
  diagnostics.
- Standard benchmark harnesses for runtime, stdlib, HTTP, and data workloads.

### Milestones

- W8.1 test discovery/fixtures and coverage hooks
- W8.2 property and fuzz testing for parser/runtime/protocol boundaries
- W8.3 structured observability and correlation
- W8.4 profiling, allocation telemetry, and benchmark reporting

### Acceptance gates

- New language/runtime changes include focused unit, negative, E2E, and Linux
  coverage where applicable.
- Benchmarks verify correctness before reporting performance.
- Diagnostics remain machine-readable for MCP/LSP consumers.

## W9 - Language and Tooling Gaps

### Scope

- FFI improvements: Str/structs in `export fn`, structs/handles in callbacks,
  varargs, and safer ownership annotations.
- Index assignment and richer generic constraints for data structures.
- Reproducible builds and cross-compilation completion beyond X1-X4.
- Revisit file-based imports and per-module incremental compilation only after
  the manifest workflow has real usage data.
- Plugin ABI and richer hot-swap are separate design milestones; do not couple
  them to MT6.

### Milestones

- W9.1 FFI surface expansion
- W9.2 language ergonomics (indexing/generic constraints)
- W9.3 reproducible build and cross-target verification
- W9.4 import/incremental-build design review

### Acceptance gates

- ABI changes have explicit compatibility tests and migration notes.
- Wire/streaming serialization remains stable for new language constructs.
- Reproducibility is verified from clean environments and pinned inputs.

## Explicit Exclusion

MT6, hot-swap in multi-threaded mode with stop-the-world/per-thread migration,
is not part of this nine-workstream program. It remains a separate optional
roadmap item and must not be pulled into W1-W9 acceptance criteria.

