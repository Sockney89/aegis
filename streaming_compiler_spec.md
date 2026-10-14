Aegis Compiler Extension: Streaming Architecture & C-WAL

1. Vision: The Stateful Compiler Daemon

Traditional compilers are stateless, batch-processing engines (read file $\rightarrow$ compile $\rightarrow$ exit). Aegis flips this paradigm. To optimize for AI agent interaction, the Aegis compiler operates as a stateful daemon (a persistent background service).

The AI agent does not write raw text to a file system. Instead, it streams AST (Abstract Syntax Tree) logical chunks directly to the compiler's open API (via WebSockets or gRPC).

2. The Compilation Write-Ahead Log (C-WAL)

To prevent context loss during crashes or network drops, the compiler implements a database-style Write-Ahead Log.

Stream Ingestion: The agent streams a chunk of code (e.g., an impl block).

Disk First (C-WAL): The daemon appends this chunk to .aegis/c_wal.log with a sequential Transaction ID.

Memory Second: The daemon parses the chunk into the live, in-memory AST and LLVM IR.

Crash Recovery: On reboot, the daemon silently replays the C-WAL to reconstruct the exact live Symbol Table.

Directive for OpenCode: Implement the C-WAL parser first. The agent should be able to send commands like ROLLBACK TO TX_ID_42 to revert its own hallucinated rabbit holes without touching Git.

3. Deferred Linking & Live Symbol Table

Because AI generates code linearly but applications are non-linear, the compiler must support out-of-order streaming.

When the agent calls a struct or function that hasn't been streamed yet (e.g., Database.connect()), the compiler does not fail.

It registers an Unresolved Symbol placeholder in the live Symbol Table.

It returns a non-fatal warning to the agent: {"status": "ok", "unresolved": ["Database.connect"]}.

4. The EoS (End of Stream) Checkpoint

When the agent finishes a logical milestone, it sends the EoS signal. The compiler enforces strict determinism here:

Validation: The compiler scans the global Symbol Table and evaluates all requires/ensures contracts across modules.

SUSPENDED State: If unresolved symbols exist, the compiler rejects the build, freezes the AST in a SUSPENDED state, and returns the exact list of missing implementations to the agent.

Resolution: The agent streams just the missing chunks. No need to resend the whole project.

5. Auto-Materialization (File System Inversion)

The AI agent is completely abstracted from the file system. It does not create files or manage directories.

The agent streams blocks tagged with namespaces (e.g., @module banking).

Upon successful EoS (or a manual SYNC command), the compiler executes a Materialize pass.

The compiler traverses the validated AST and writes perfectly formatted source code to the src/ directory, automatically grouping blocks by their tags into files like src/banking.ag.

Directive for OpenCode: The AST-to-Source formatter must be deterministic. There is only one valid way to format Aegis code. This ensures Git diffs remain pristine.

6. Dual-Layer Version Control

Layer 1 (Macro): Standard git commit operates on the materialized src/ directory. This is for human code review, CI/CD, and deployment.

Layer 2 (Micro): The .aegis/c_wal.log records the agent's token-by-token thought process and reversions. This is kept out of Git (added to .gitignore), serving as an ephemeral workspace for the AI.

7. Architecture Resolutions (v0.2)

The following decisions resolve the open design points of v0.1. They were folded in during the initial compiler scaffolding and may be revisited as implementation progresses.

7.1 Process Model
- Dual-mode binary: the compiler ships both a batch CLI (read file -> lex -> parse -> exit) and a `--daemon` mode. CI and tooling use the batch CLI; AI agents use the daemon.
- The daemon runs as a persistent background service exposed over WebSocket (tokio-tungstenite). gRPC is deferred until a concrete need appears.
- Daemon concurrency follows the language's own philosophy: a single-writer compilation/state thread receives ordered updates; no shared mutable memory between handler and compiler state.

7.2 Live State Model (Revised)
- LIVE structure = in-memory AST registry + live Symbol Table (including Unresolved placeholders). This is the source of truth between chunk writes.
- LLVM IR is NOT kept incrementally live. Incrementally rebuilding an LLVM module per streamed chunk is prohibitively complex and fragile. Instead, LLVM IR is generated fresh at the EoS checkpoint (or on-demand debug build). This overrides the "Memory Second" wording in section 2; the in-memory AST/symbol table is the live artifact.

7.3 C-WAL Format
- Append-only log at .aegis/c_wal.log.
- Framing: length-prefixed JSON records, one record per transaction. A transaction = one logical chunk (one top-level item: @module, struct, impl, state, import) carrying a monotonic Transaction ID. Length-prefixing keeps embedded newlines safe; LF is the only line ending.
- Atomic append: each record is written in a single write() so partial records only ever appear at the tail.
- Crash recovery: replay the log from record 1 to rebuild live state. Torn tail records (the only tolerated corruption) are discarded.
- Rollback: ROLLBACK TO TX_ID_N truncates the log at record N, then replays from scratch to rebuild state. No AST diffing is required.
- Global ordering: within a module, chunks are appended in stream order; cross-module interleaving is allowed and resolved by the Symbol Table at EoS.

7.4 Wire Protocol
- The agent streams serialized JSON AST chunks (serde) of top-level Item nodes, not raw source text. Canonical source is produced later by the deterministic formatter.
- Every AST node carries a stable NodeID (integer, file-local unique), required by both the --json error emitter (blueprint Phase 4) and C-WAL transaction references.
- Records carry a schema version to allow future AST evolution.

7.5 Deferred Linking & EoS (Confirmed)
- Unknown symbols register an Unresolved placeholder in the Symbol Table; a non-fatal {"status":"ok","unresolved":[...]} is returned immediately.
- At EoS: scan the global Symbol Table, evaluate requires/ensures contracts across modules, and reject the build if any unresolved symbol or broken contract remains. The AST freezes in SUSPENDED state showing the exact missing-implementation list.
- Materialize runs only after a successful EoS or on explicit SYNC (which snapshots current state even with unresolved symbols).

7.6 Materialization (File System Inversion)
- The agent never touches the file system. The compiler's Materialize pass writes deterministic, canonical Aegis source.
- Files are grouped by @module tag: src/<module>.ag. Untagged items go to src/root.ag.
- The AST-to-source formatter is the single canonical formatting definition ("one way to format"). Ingestion-time formatting rejection is deferred (see open questions); only materialization enforces formatting initially.

7.7 LLVM Backend Constraint
- Backend via inkwell. inkwell feature flags pin a specific LLVM major version: the installed LLVM runtime and the inkwell feature must match exactly. IR generation, ARC retain/release injection, and the event/actor runtime are all Phase 3 work behind this pin.

7.8 Compilation Target
- A session carries an optional target triple (create_session target=...). It is threaded unchanged through streaming, EoS, object emission, and link, so the streaming path is target-aware end to end. When omitted, the effective target defaults to the host (CLI > AEGIS_TARGET env > host on the batch path).
- The runtime links from prebuilt per-target objects (not runtime.c), so a session can emit and link for a target without the C source present.

7.9 Open Questions
- Q1 Wire format: JSON AST (chosen default, per section 7.4) vs canonical source text (more debuggable, reuses the frontend unchanged). Not yet locked.
- Q2 Formatting strictness at ingestion: reject non-canonical source at stream time, or only enforce at materialization. Default: materialization-only.
- Q3 The daemon's primary platform (affects WAL file locking and process lifecycle). Assumed Windows for now, matching the build host.
- Q4 Repository layout: RESOLVED - nested compiler/.git removed; single repo at project root, root .gitignore covers /compiler/target and /.aegis/.