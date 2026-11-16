# Agent and Executable Reliability Roadmap

This roadmap addresses a recurring failure mode: an agent reports a successful
build or test while the produced executable is stale, never executed, linked
against the wrong runtime, or unstable at runtime.

The objective is an evidence-based workflow in which every result clearly says
whether it proves parsing, semantic analysis, linking, execution, packaging, or
installation. This is a reliability program, not a language feature program.

## Reliability Vocabulary

Every tool and agent report must use these meanings:

- **Checked:** parsing and semantic analysis completed successfully.
- **Compiled:** LLVM/object generation completed successfully.
- **Linked:** a native executable/library was produced successfully.
- **Executed:** the newly produced artifact was launched.
- **Validated:** execution returned the expected exit status and checked output.
- **Packaged:** the artifact was tested from an extracted release archive.
- **Installed:** the artifact was tested through the installer in an isolated install root.

`Linked` never implies `Executed`. `Executed` never implies functional
correctness unless output, exit status, and expected assertions were checked.

## Required Agent Report

Agents working on an Aegis application must report this evidence:

```text
Static check: PASS/FAIL
Compiler tests: PASS (N passed, M skipped)
Native E2E: PASS/FAIL/SKIPPED
Executable:
  path: <absolute path>
  fresh build: yes/no
  launched: yes/no
  exit code: <integer>
  output checks: <summary>
Runtime:
  target: <triple>
  source/prebuilt: <path and kind>
  runtime fingerprint: <value or unavailable>
Package/install validation: PASS/FAIL/SKIPPED
```

An agent must not describe a result as “working” when only `cargo build`,
`--emit-obj`, link success, or a skipped native test has been observed.

## AR1 - Fresh Artifact and Execution Semantics

### Problems

- The compiler reports link success without executing the result.
- A failed link can leave an older executable in place.
- `aegis run` can derive a manifest output path rather than the exact custom
  `--emit-exe` path supplied by a caller.
- Tests and agents can run an old binary and attribute its behavior to new code.

### Work

- Make `aegis build` remove or isolate the requested output before linking.
- Prefer a temporary output followed by atomic rename on successful link.
- Print an absolute artifact path and a build identity after success.
- Make `aegis run` execute the exact output selected during its build step.
- Add a timeout, captured stdout/stderr, and exit-code reporting to `aegis run`.
- Add structured JSON fields for `checked`, `compiled`, `linked`, `executed`,
  `exit_code`, `stdout`, `stderr`, and `artifact`.
- Add an explicit `aegis test` or equivalent standardized application runner
  only after the `build`/`run` semantics are stable.

### Acceptance

- A failed build cannot leave a success-looking executable at the requested
  output path.
- A successful `aegis run` proves launch, timeout completion, expected exit
  status, and captured output.
- Custom output paths are executed exactly as requested.
- Tests cover missing executables, stale executables, nonzero exits, timeouts,
  and successful output.

## AR2 - Runtime Provenance and ABI Validation

### Problems

- `AEGIS_RUNTIME` wins based on existence alone.
- Prebuilt runtime objects are selected by filename only.
- Runtime changes do not automatically invalidate prebuilt objects.
- Packaging copies existing prebuilt files without proving freshness.

### Work

- Define a runtime ABI identity containing at least:
  - target triple;
  - pointer width and object format;
  - runtime ABI revision;
  - source/runtime fingerprint;
  - compiler/CRT build mode where relevant.
- Store the identity in a companion metadata file or a runtime-exported symbol.
- Validate `AEGIS_RUNTIME` target, object format, architecture, and ABI revision.
- Validate that the selected prebuilt runtime matches the requested target.
- Make a changed runtime source require an explicit prebuilt rebuild or use the
  source fallback with a visible warning.
- Make packaging fail when the prebuilt runtime is stale or metadata is absent.
- Include runtime provenance in compiler JSON reports and package diagnostics.

### Acceptance

- A wrong-target or wrong-ABI runtime is rejected before linking.
- A stale runtime produces a clear diagnostic rather than a random executable
  crash.
- Release packages record the exact runtime identity used for their artifacts.
- Source-tree and archive builds report the same runtime ABI identity.

## AR3 - Windows CRT and Toolchain Consistency

### Problems

- Runtime objects, C shims, and FFI sources can use different CRT modes.
- `AEGIS_CC` is checked for existence but not compatibility with the requested
  target or command-line style.
- The Windows Cargo configuration must be used from `compiler/`, but scripts
  can accidentally invoke Cargo with `--manifest-path` from another directory.

### Work

- Choose and document one supported Windows runtime build strategy.
- Build the prebuilt runtime, generated shim, and C inputs with compatible
  clang/CRT settings.
- Add a compiler toolchain probe that checks:
  - driver identity and version;
  - target support;
  - linker availability;
  - runtime/CRT mode;
  - required system libraries.
- Fail early when `AEGIS_CC` is MSVC `cl.exe`, an incompatible GCC driver, or a
  clang installation that cannot accept Aegis link arguments.
- Update Windows scripts to run Cargo from `compiler/`.
- Add a CRT ownership smoke test covering allocation, file state, and an FFI C
  helper that crosses the runtime boundary.

### Acceptance

- The same documented toolchain recipe builds runtime, shim, and FFI artifacts.
- The generated executable survives repeated allocation/file/FFI operations.
- The Windows E2E script no longer depends on an undocumented hard-coded LLVM
  path.

## AR4 - Strict Native Test Execution

### Problems

- Native integration tests can skip when tools are missing and still return 0.
- `cargo test` does not mean all native tests executed.
- Windows and Linux E2E scripts are not fully equivalent in command checking.

### Work

- Add a strict native-test mode that fails on required skips.
- Print a machine-readable test summary containing passed, failed, skipped, and
  executed-native counts.
- Make the release profile require strict native execution.
- Make E2E scripts use explicit command failure checks for every compiler,
  linker, and runtime invocation.
- Remove stale-binary risk by using isolated temporary output directories and
  deleting outputs before each case.
- Parameterize LLVM/clang paths while preserving the documented defaults.
- Keep expected negative tests separate from positive application execution.

### Acceptance

- A missing clang/lld/runtime causes a clear failure in strict release mode.
- Every positive executable fixture is launched and has an asserted exit code.
- Windows and Linux reports use the same result vocabulary.

## AR5 - Runtime Stress and Sanitizer Coverage

### Required fixtures

- Concurrent list sorting.
- Closure lifetime across `thread_spawn`.
- Delayed-event insertion while timers drain.
- Actor state containing lists, maps, and closures.
- Concurrent actor hot-swap.
- Simultaneous `Os.exec` calls.
- Large and overflow-boundary string/list/map inputs.
- Oversized, fragmented, truncated, and invalid WebSocket frames.
- Long-running HTTP keep-alive and threaded-server workloads.

### Work

- Add deterministic functional fixtures first.
- Add AddressSanitizer/UndefinedBehaviorSanitizer builds where supported.
- Run repeated stress loops with fixed seeds and bounded timeouts.
- Record platform-specific exclusions explicitly rather than silently skipping.
- Add runtime allocation counters for selected benchmarks.

### Acceptance

- No sanitizer finding in the supported host configurations.
- Concurrency fixtures have reproducible failure seeds.
- Runtime failures include the operation, target, iteration, and fixture input.

## AR6 - Package and Installer Validation

### Problems

- Package smoke tests validate only one small generated application.
- Installed binaries are checked for version but not for a full compile/run.
- Release packaging can copy stale runtime objects.

### Work

- Make the extracted archive compile and run a representative application
  covering stdlib, JSON, file I/O, and an FFI-free HTTP or socket path.
- Make the installed archive compile and run the same application.
- Validate every packaged executable can at least start with `--version` or
  `--help`.
- Validate package runtime provenance against the staged metadata.
- Repeat checksum and smoke validation against downloaded/published assets, not
  only local files before upload.

### Acceptance

- Windows and Linux package smoke tests execute the installed toolchain.
- A stale/missing runtime object fails packaging.
- The downloaded release archive produces the same smoke result as the local
  staged archive.

## AR7 - Agent Corpus and Workflow Corrections

### Documentation corrections

- State that `cargo test` can contain skipped native tests.
- Distinguish `aegis check`, `aegis build`, and `aegis run`.
- Document runtime resolution order and target/ABI requirements.
- Document `AEGIS_CC` compatibility requirements.
- Correct MCP `run_object` output/exit-status behavior.
- Use exact resource URIs returned by `resources/list`.
- Correct stdlib preload instructions.
- State that final executable linking requires a compatible C driver and target
  runtime even when the runtime is bundled in a package.

### Corpus validation

- Regenerate `llms.txt` and `llms-full.txt` from corrected source pages.
- Scan source docs and generated corpus for stray markers/control characters.
- Add a documentation test that rejects stale commands and contradictory
  runtime/build claims.

## Release Gate

A reliability-focused release candidate must pass AR1-AR7. The release report
must include explicit evidence for each level:

```text
static check: PASS
compiler tests: PASS (passed/skipped counts)
native E2E: PASS
sanitizer/runtime stress: PASS or documented platform exclusion
archive smoke: PASS
installer smoke: PASS
downloaded-asset smoke: PASS
```

No agent may summarize a link-only result as an application test result.
