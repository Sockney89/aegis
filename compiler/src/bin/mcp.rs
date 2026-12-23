//! aegis-mcp: Model Context Protocol (stdio) server for the streaming compiler.
//!
//! Exposes the S6 daemon's session model as MCP *tools* (create a compile
//! session, stream top-level items with live unresolved warnings, hit the EoS
//! gate, repair in the same session, sync/rollback, link the object) and the
//! language corpus as MCP *resources* (docs, stdlib, llms.txt) so agents can
//! bootstrap a fresh session by reading the specs instead of having them copied
//! into every sandbox.
//!
//! Transport: newline-delimited JSON-RPC 2.0 over stdio (the MCP stdio
//! framing). One line in from the client = one request/notification; the
//! server answers requests with one line out. Sessions live in-process and
//! persist across calls.
//!
//! Usage: aegis-mcp [--docs DIR] [--stdlib DIR] [--llms PATH] [--llms-full PATH] [--compiler EXE]

// The compiler modules vendored into this bin are partially consumed here, so
// silence the analyzer noise exactly like the other aux bins.
#![allow(dead_code)]

#[path = "../ast.rs"]
mod ast;

#[path = "../codegen.rs"]
mod codegen;

#[path = "../lexer.rs"]
mod lexer;

#[path = "../monomorphize.rs"]
mod monomorphize;

#[path = "../parser.rs"]
mod parser;

#[path = "../token.rs"]
mod token;

#[path = "../report.rs"]
mod report;

#[path = "../semantic.rs"]
mod semantic;

#[path = "../stream.rs"]
mod stream;

#[path = "../symbols.rs"]
mod symbols;

#[path = "../wal.rs"]
mod wal;

#[path = "../wire.rs"]
mod wire;

use report::{finish_analysis, opt_col, opt_line, JsonDiag, Report};
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, Instant};

const PROTOCOL_VERSION: &str = "2025-06-18";
const SERVER_NAME: &str = "aegis-mcp";
/// Default byte window for a `read_corpus` call.
const DEFAULT_CORPUS_CHUNK: usize = 8000;
/// `resources/read` bodies larger than this are truncated with a pointer to
/// `read_corpus`, so a big corpus cannot silently blow past a client's
/// tool-output limit.
const CORPUS_READ_CAP: usize = 12000;
/// Largest single request line accepted on stdio. A longer line is drained to
/// its terminator and rejected, so one oversized frame cannot exhaust server
/// memory. Override with AEGIS_MCP_MAX_LINE.
const DEFAULT_MAX_LINE: usize = 8 * 1024 * 1024;
/// Most live sessions a client may hold at once; a create past this is refused
/// so sessions cannot exhaust memory. Override with AEGIS_MCP_MAX_SESSIONS.
const DEFAULT_MAX_SESSIONS: usize = 64;
/// Wall-clock budget for `link_object`/`run_object` subprocesses before they
/// are killed. Override with AEGIS_MCP_TIMEOUT_SECS.
const DEFAULT_SUBPROCESS_TIMEOUT_SECS: u64 = 60;
/// Per-stream captured-output cap; excess bytes are drained and discarded so a
/// chatty program cannot exhaust server memory and still exits cleanly.
const SUBPROCESS_OUTPUT_CAP: usize = 1024 * 1024;

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Live,
    Done,
}

/// One in-process compile session, mirroring the daemon's per-connection
/// session but without the WebSocket: the agent holds a `session_id`.
struct Session {
    sc: stream::StreamCompiler,
    phase: Phase,
    workspace: Option<PathBuf>,
    snapshot_path: Option<PathBuf>,
    wal_root: Option<PathBuf>,
    emit_obj: Option<String>,
    main_spec: Option<String>,
    /// X-track: effective codegen/link target for this session.
    target: String,
}

impl Session {
    fn new(
        workspace: Option<&Path>,
        emit_obj: Option<String>,
        main_spec: Option<String>,
        target: String,
    ) -> Session {
        Session {
            sc: stream::StreamCompiler::new(),
            phase: Phase::Live,
            workspace: workspace.map(|w| w.to_path_buf()),
            snapshot_path: workspace.map(|w| w.join(".aegis").join("snapshot.json")),
            wal_root: workspace.map(|w| w.to_path_buf()),
            emit_obj,
            main_spec,
            target,
        }
    }

    /// Appends one top-level item to the project C-WAL (`<workspace>/.aegis/wal.log`)
    /// as a `chunk` record carrying its S3 wire encoding, so a future
    /// `create_session` on the same workspace can replay it (S10 reopen).
    fn wal_append(&self, item: &ast::Item) -> Result<(), String> {
        let Some(root) = &self.wal_root else {
            return Ok(());
        };
        let payload = wire::encode(item)?;
        let mut wal = wal::Wal::open(root)?;
        wal.append("chunk", &payload)?;
        Ok(())
    }

    /// Reads the whole project WAL back as `(op, payload)` records in order.
    fn wal_replay(&self) -> Result<Vec<wal::WalRecord>, String> {
        match &self.wal_root {
            Some(root) => {
                let wal = wal::Wal::open(root)?;
                wal.replay()
            }
            None => Ok(Vec::new()),
        }
    }

    fn stream_report(&self) -> String {
        let missing = self.sc.missing_list();
        let diags: Vec<JsonDiag> = missing
            .iter()
            .map(|m| {
                JsonDiag::warning(
                    "unresolved".into(),
                    m.warning_message(),
                    opt_line(m.line),
                    opt_col(m.col),
                    m.node.map(|n| n.0),
                )
            })
            .collect();
        report::report_to_string(&Report {
            ok: true,
            phase: "stream",
            input: "",
            diagnostics: diags,
            items: Some(self.sc.item_count()),
            checks: Some(self.sc.checks() as usize),
            artifact: None,
            ir: None,
        })
    }

    fn ingest(&mut self, item: &ast::Item) -> String {
        match self.wal_append(item) {
            Ok(()) => {}
            Err(e) => return format!("{}\nwal: {}", self.stream_report(), e),
        }
        self.sc.ingest(item);
        self.stream_report()
    }

    /// Ingests an item without touching the WAL. Used when replaying a project
    /// WAL into a fresh session on `create_session` — those chunks are already
    /// logged, appending again would duplicate them.
    fn ingest_replay(&mut self, item: &ast::Item) {
        self.sc.ingest(item);
    }

    /// End of stream. Returns (report text, session closed). A failed gate
    /// keeps the session Live so the fix can be streamed and re-eosed.
    /// A successful gate also keeps the session Live (S8: session continuity)
    /// so the agent can stream more chunks and re-eos.
    fn eos(&mut self) -> (String, bool) {
        match self.sc.eos() {
            Err(missing) => {
                let diags: Vec<JsonDiag> = missing
                    .iter()
                    .map(|m| {
                        JsonDiag::error(
                            "unresolved".into(),
                            m.error_message(),
                            opt_line(m.line),
                            opt_col(m.col),
                            m.node.map(|n| n.0),
                        )
                    })
                    .collect();
                (
                    report::report_to_string(&Report {
                        ok: false,
                        phase: "eos",
                        input: "",
                        diagnostics: diags,
                        items: Some(self.sc.item_count()),
                        checks: Some(self.sc.checks() as usize),
                        artifact: None,
                        ir: None,
                    }),
                    false,
                )
            }
            Ok(program) => {
                let mut reports: Vec<String> = Vec::new();
                // L4: generic structs/methods are expanded before semantic
                // analysis (matches the batch pipeline in main.rs). Without
                // this the streaming/MCP path leaves `Box[Int]` unresolved.
                let program = monomorphize::monomorphize(&program);
                let ok = finish_analysis(
                    &program,
                    self.main_spec.as_deref(),
                    &self.emit_obj,
                    &None, // exe is a batch-only artifact; use tool `link_object`
                    &None,
                    &None,
                    &None,
                    false,
                    true,
                    "<mcp>",
                    &[],
                    &[],
                    &self.target,
                    &mut |s| reports.push(s.to_string()),
                );
                let text = reports.join("\n");
                if text.trim().is_empty() {
                    (simple_json(ok, "eos", if ok { "done" } else { "failed" }), false)
                } else {
                    (text, false)
                }
            }
        }
    }

    fn sync(&self) -> String {
        let Some(path) = &self.snapshot_path else {
            return simple_json(false, "sync", "session has no workspace; create it with --workspace");
        };
        let snapshot = self.sc.freeze();
        let json = match serde_json::to_string(&snapshot) {
            Ok(j) => j,
            Err(e) => return simple_json(false, "sync", &format!("serialize: {}", e)),
        };
        if let Err(e) = write_atomic(path, json.as_bytes()) {
            return simple_json(false, "sync", &format!("write: {}", e));
        }
        serde_json::json!({ "ok": true, "verb": "sync", "path": path.display().to_string() })
            .to_string()
    }

    fn rollback(&mut self) -> String {
        let Some(path) = &self.snapshot_path else {
            return simple_json(false, "rollback", "session has no workspace; create it with --workspace");
        };
        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(e) => return simple_json(false, "rollback", &format!("read: {}", e)),
        };
        let snapshot: stream::StreamSnapshot = match serde_json::from_slice(&data) {
            Ok(s) => s,
            Err(e) => return simple_json(false, "rollback", &format!("parse: {}", e)),
        };
        let sc = match stream::StreamCompiler::resume(snapshot) {
            Ok(s) => s,
            Err(e) => return simple_json(false, "rollback", &e),
        };

        // Compaction point: the rollback removed items, so rewrite the project
        // WAL to exactly the restored item set. Otherwise the next reopen
        // would replay items the rollback just discarded.
        let wal_note = match self.compact_wal(&sc) {
            Ok(()) => "wal compacted".to_string(),
            Err(e) => format!("wal error: {}", e),
        };

        self.sc = sc;
        self.phase = Phase::Live;
        let items = self.sc.item_count();
        let checks = self.sc.checks();
        serde_json::json!({
            "ok": true,
            "verb": "rollback",
            "items": items.to_string(),
            "checks": checks.to_string(),
            "wal": wal_note,
        })
        .to_string()
    }

    /// Rewrites the project WAL so it contains exactly `sc`'s accumulated
    /// items (one `chunk` record per item, atomic replace). Used at rollback
    /// so a reopened session matches the restored state.
    fn compact_wal(&self, sc: &stream::StreamCompiler) -> Result<(), String> {
        let Some(root) = &self.wal_root else {
            return Ok(());
        };
        let snapshot = sc.freeze();
        let mut owned: Vec<(String, String)> = Vec::with_capacity(snapshot.items.len());
        for it in &snapshot.items {
            owned.push(("chunk".to_string(), wire::encode(it)?));
        }
        let records: Vec<(&str, &str)> = owned
            .iter()
            .map(|(op, payload)| (op.as_str(), payload.as_str()))
            .collect();
        wal::Wal::rewrite(root, &records)
    }
}

fn simple_json(ok: bool, verb: &str, note: &str) -> String {
    serde_json::json!({ "ok": ok, "verb": verb, "note": note }).to_string()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Captured result of a bounded subprocess run.
struct RunOut {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    timed_out: bool,
    truncated: bool,
    duration: Duration,
}

impl RunOut {
    /// stdout followed by stderr - what the text format renders.
    fn combined(&self) -> String {
        let mut text = self.stdout.clone();
        text.push_str(&self.stderr);
        text
    }
}

/// Run a command with a wall-clock timeout and a per-stream output cap. Output
/// past the cap is drained and discarded (so the child can still exit), and a
/// child that outlives `timeout` is killed. This keeps `link_object` and
/// `run_object` from wedging the server on a hang or exhausting memory on a
/// firehose.
fn run_capped(cmd: process::Command, timeout: Duration, cap: usize) -> io::Result<RunOut> {
    run_capped_supervised(cmd, timeout, cap, None)
}

/// `run_capped` with optional OS supervision (job object / process group,
/// limits, namespaces, Landlock) around the child.
fn run_capped_supervised(mut cmd: process::Command, timeout: Duration, cap: usize, sandbox: Option<&RunPolicy>) -> io::Result<RunOut> {
    cmd.stdin(process::Stdio::null());
    cmd.stdout(process::Stdio::piped());
    cmd.stderr(process::Stdio::piped());
    let mut guard = match sandbox {
        Some(rp) => Some(ChildGuard::prepare(&mut cmd, rp)?),
        None => None,
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if sandbox.map(|s| s.policy.network_deny).unwrap_or(false) => {
            return Err(io::Error::other(format!(
                "{} (network isolation failed - unprivileged user namespaces may be disabled)",
                e
            )))
        }
        Err(e) => return Err(e),
    };
    if let Some(g) = guard.as_mut() {
        if let Err(e) = g.after_spawn(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(e));
        }
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let h_out = std::thread::spawn(move || read_capped(stdout, cap));
    let h_err = std::thread::spawn(move || read_capped(stderr, cap));

    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None => {
                if start.elapsed() >= timeout {
                    match &guard {
                        Some(g) => g.kill_tree(&mut child),
                        None => {
                            let _ = child.kill();
                        }
                    }
                    let s = child.wait()?;
                    timed_out = true;
                    break s;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };

    let (out, out_trunc) = h_out.join().unwrap_or_default();
    let (err, err_trunc) = h_err.join().unwrap_or_default();
    Ok(RunOut {
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        code: status.code(),
        timed_out,
        truncated: out_trunc || err_trunc,
        duration: start.elapsed(),
    })
}

/// Image mime type from the leading bytes (extension-independent).
fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// Standard base64 with padding - embeds image bytes in MCP replies.
fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut i = 0;
    while i + 2 < data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(T[(n >> 6) as usize & 63] as char);
        out.push(T[n as usize & 63] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = (data[i] as u32) << 16;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(T[(n >> 6) as usize & 63] as char);
        out.push('=');
    }
    out
}

fn format_run(out: &RunOut) -> String {
    let mut text = out.combined();
    if out.truncated {
        text.push_str("\n[output truncated]");
    }
    if out.timed_out {
        text.push_str("\n[timed out; process killed]");
    }
    if text.trim().is_empty() && !out.timed_out {
        return format!("ok (exit {})", out.code.unwrap_or(-1));
    }
    text.push_str(&format!("exit {}", out.code.unwrap_or(-1)));
    text
}

/// Machine-readable form of a run: streams kept apart, plus exit status and
/// wall-clock duration. `audit_error` appears only when the audit write failed;
/// `limits` echoes the policy limits that were in force.
fn run_json(out: &RunOut, audit_error: Option<&str>, limits: Option<&Policy>) -> String {
    let mut v = serde_json::json!({
        "stdout": out.stdout,
        "stderr": out.stderr,
        "exit": out.code.unwrap_or(-1),
        "timed_out": out.timed_out,
        "truncated": out.truncated,
        "duration_ms": out.duration.as_millis() as u64,
    });
    if let Some(e) = audit_error {
        v["audit_error"] = serde_json::Value::String(e.to_string());
    }
    if let Some(p) = limits {
        v["limits"] = p.to_json()["limits"].clone();
    }
    v.to_string()
}

/// The environment for a `run_object` child: by default only what a program
/// needs to function - the server's secrets are not inherited - plus explicit
/// `K=V` lines from the caller. `inherit` restores full inheritance.
fn child_env(inherit: bool, extra: &str) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    use std::ffi::OsString;
    let mut env: Vec<(OsString, OsString)> = Vec::new();
    if inherit {
        for (k, v) in std::env::vars_os() {
            env.push((k, v));
        }
    } else {
        #[cfg(windows)]
        let keys = ["SystemRoot", "windir", "PATH", "PATHEXT", "TEMP", "TMP", "ComSpec"];
        #[cfg(not(windows))]
        let keys = ["HOME", "PATH", "TMPDIR", "LANG", "LC_ALL"];
        for key in keys {
            if let Some(v) = std::env::var_os(key) {
                env.push((OsString::from(key), v));
            }
        }
    }
    for line in extra.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(eq) = line.find('=') {
            let key = OsString::from(&line[..eq]);
            env.retain(|(k, _)| *k != key);
            env.push((key, OsString::from(&line[eq + 1..])));
        }
    }
    env
}

fn configure_env(cmd: &mut process::Command, env: &[(std::ffi::OsString, std::ffi::OsString)]) {
    cmd.env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
}

// ---------------------------------------------------------------------------
// Per-child OS supervision: job objects on Windows, process groups and
// rlimits on Linux. Raw FFI only - no extra crates.
// ---------------------------------------------------------------------------

/// Supervision attached to one spawned child. Prepared before spawn (so Unix
/// limits are in place at exec), bound right after.
struct ChildGuard {
    #[cfg(windows)]
    job: Option<windows_job::Job>,
    /// Process-group id (= child pid) on Unix, used for tree kill.
    #[cfg(unix)]
    pgid: Option<u32>,
    /// Limits were requested: an unarmed guard must fail the run, not run
    /// unrestricted.
    limits_requested: bool,
}

impl ChildGuard {
    fn prepare(cmd: &mut process::Command, rp: &RunPolicy) -> io::Result<ChildGuard> {
        #[cfg(windows)]
        {
            let _ = cmd;
            let job = windows_job::Job::create(&rp.policy);
            if job.is_none() && rp.policy.has_limits() {
                return Err(io::Error::other(
                    "cannot create a job object for the requested limits",
                ));
            }
            Ok(ChildGuard { job, limits_requested: rp.policy.has_limits() })
        }
        #[cfg(unix)]
        {
            unix_child::install(cmd, &rp.policy, &rp.root, &rp.exe_dir)?;
            Ok(ChildGuard { pgid: None, limits_requested: rp.policy.has_limits() })
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (cmd, rp);
            Ok(ChildGuard { limits_requested: false })
        }
    }

    /// Bind to the spawned child. An error means requested limits could not
    /// be armed, so the caller must kill the child instead of running it.
    fn after_spawn(&mut self, child: &process::Child) -> Result<(), String> {
        #[cfg(windows)]
        {
            let assigned = match &self.job {
                Some(job) => job.assign(child),
                None => false,
            };
            if !assigned {
                self.job = None;
                if self.limits_requested {
                    return Err("cannot assign the child to its job object".to_string());
                }
            }
        }
        #[cfg(unix)]
        {
            self.pgid = Some(child.id());
        }
        #[cfg(not(any(windows, unix)))]
        let _ = child;
        Ok(())
    }

    /// Kill the child and everything it spawned.
    fn kill_tree(&self, child: &mut process::Child) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
            return;
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            unix_child::kill_group(pgid);
            return;
        }
        let _ = child.kill();
    }
}

#[cfg(windows)]
mod windows_job {
    use super::Policy;
    use std::os::windows::io::AsRawHandle;
    use std::process;

    type Handle = *mut std::ffi::c_void;
    type Bool = i32;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    const JOB_OBJECT_LIMIT_PROCESS_TIME: u32 = 0x0000_0002;
    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *mut std::ffi::c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *mut std::ffi::c_void, len: u32) -> Bool;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool;
        fn TerminateJobObject(job: Handle, code: u32) -> Bool;
        fn CloseHandle(h: Handle) -> Bool;
    }

    pub struct Job {
        handle: Handle,
    }

    impl Job {
        /// A job that is always killed when its last handle closes (so no
        /// child outlives the server), with the policy limits applied.
        pub fn create(policy: &Policy) -> Option<Job> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let mut info = ExtendedLimits::default();
                info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if policy.memory_mb > 0 {
                    info.basic.limit_flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.process_memory_limit =
                        (policy.memory_mb as usize).saturating_mul(1024 * 1024);
                }
                if policy.cpu_secs > 0 {
                    info.basic.limit_flags |= JOB_OBJECT_LIMIT_PROCESS_TIME;
                    info.basic.per_process_user_time_limit =
                        (policy.cpu_secs as i64).saturating_mul(10_000_000);
                }
                if policy.processes > 0 {
                    info.basic.limit_flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                    info.basic.active_process_limit = policy.processes as u32;
                }
                let ok = SetInformationJobObject(
                    handle,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &mut info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<ExtendedLimits>() as u32,
                );
                if ok == 0 {
                    CloseHandle(handle);
                    return None;
                }
                Some(Job { handle })
            }
        }

        pub fn assign(&self, child: &process::Child) -> bool {
            unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as Handle) != 0 }
        }

        /// Raw job handle, for a custom spawn that assigns before resume.
        pub fn raw(&self) -> *mut std::ffi::c_void {
            self.handle
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.handle, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Spawn through CreateProcessW so a STARTUPINFOEX (AppContainer security
/// capabilities) can be supplied - std::process::Command cannot express that.
/// Pipes, job assignment and wait/kill mirror the std path.
#[cfg(windows)]
mod win_spawn {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    pub type Handle = *mut c_void;

    /// PSECURITY_CAPABILITIES payload for the process attribute.
    #[repr(C)]
    pub struct SecurityCapabilities {
        pub app_container_sid: *mut c_void,
        pub capabilities: *mut c_void,
        pub capability_count: u32,
        pub reserved: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct StartupInfoW {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32,
        y: u32,
        x_size: u32,
        y_size: u32,
        x_chars: u32,
        y_chars: u32,
        fill: u32,
        flags: u32,
        show: u16,
        reserved2: u16,
        reserved2_ptr: *mut u8,
        std_in: Handle,
        std_out: Handle,
        std_err: Handle,
    }

    #[repr(C)]
    struct StartupInfoExW {
        info: StartupInfoW,
        attr_list: *mut c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        process: Handle,
        thread: Handle,
        pid: u32,
        tid: u32,
    }

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit: i32,
    }

    const STARTF_USESTDHANDLES: u32 = 0x100;
    const CREATE_SUSPENDED: u32 = 0x4;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
    const HANDLE_FLAG_INHERIT: u32 = 0x1;
    const PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES: usize = 0x0002_0009;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const WAIT_OBJECT_0: u32 = 0;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreatePipe(read: *mut Handle, write: *mut Handle, attrs: *mut SecurityAttributes, size: u32) -> i32;
        fn SetHandleInformation(h: Handle, mask: u32, flags: u32) -> i32;
        fn CreateProcessW(
            app: *const u16,
            cmdline: *mut u16,
            proc_attrs: *mut c_void,
            thread_attrs: *mut c_void,
            inherit: i32,
            flags: u32,
            env: *const c_void,
            cwd: *const u16,
            start: *mut StartupInfoExW,
            info: *mut ProcessInformation,
        ) -> i32;
        fn ResumeThread(thread: Handle) -> u32;
        fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(h: Handle) -> i32;
        fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> i32;
        fn UpdateProcThreadAttribute(
            list: *mut c_void,
            flags: u32,
            attr: usize,
            value: *mut c_void,
            size: usize,
            prev: *mut c_void,
            ret_size: *mut usize,
        ) -> i32;
        fn DeleteProcThreadAttributeList(list: *mut c_void);
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// MSVCRT-style argument quoting (the inverse of the C runtime's parser).
    pub fn quote_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains(' ') && !arg.contains('\t') && !arg.contains('"') {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(backslashes * 2 + 1));
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    out.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                    out.push(ch);
                }
            }
        }
        out.push_str(&"\\".repeat(backslashes * 2));
        out.push('"');
        out
    }

    fn env_block(env: &[(std::ffi::OsString, std::ffi::OsString)]) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        // CreateProcess (and the AppContainer setup in particular) expects the
        // block sorted case-insensitively; an unsorted block fails name lookups
        // with ERROR_ENVVAR_NOT_FOUND.
        let mut pairs: Vec<&(std::ffi::OsString, std::ffi::OsString)> = env.iter().collect();
        pairs.sort_by(|a, b| {
            let ka = a.0.to_string_lossy().to_uppercase();
            let kb = b.0.to_string_lossy().to_uppercase();
            ka.cmp(&kb)
        });
        let mut block: Vec<u16> = Vec::new();
        for (k, v) in pairs {
            block.extend(k.encode_wide());
            block.push('=' as u16);
            block.extend(v.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    /// A created process plus its captured streams.
    pub struct Child {
        process: Handle,
        pub pid: u32,
        stdout: Option<File>,
        stderr: Option<File>,
        code: Option<u32>,
    }

    pub struct Spec<'a> {
        pub exe: &'a Path,
        pub args: &'a [String],
        pub cwd: &'a Path,
        pub env: &'a [(std::ffi::OsString, std::ffi::OsString)],
        pub container: Option<&'a SecurityCapabilities>,
        /// Job object assigned before the process is resumed.
        pub job: Option<Handle>,
    }

    pub fn spawn(spec: &Spec) -> io::Result<Child> {
        unsafe {
            let inherit = SecurityAttributes { length: std::mem::size_of::<SecurityAttributes>() as u32, descriptor: std::ptr::null_mut(), inherit: 1 };
            let mut in_r: Handle = std::ptr::null_mut();
            let mut in_w: Handle = std::ptr::null_mut();
            let mut out_r: Handle = std::ptr::null_mut();
            let mut out_w: Handle = std::ptr::null_mut();
            let mut err_r: Handle = std::ptr::null_mut();
            let mut err_w: Handle = std::ptr::null_mut();
            let mut attrs = inherit;
            if CreatePipe(&mut in_r, &mut in_w, &mut attrs, 0) == 0
                || CreatePipe(&mut out_r, &mut out_w, &mut attrs, 0) == 0
                || CreatePipe(&mut err_r, &mut err_w, &mut attrs, 0) == 0
            {
                return Err(io::Error::last_os_error());
            }
            /* stdin is closed: the child sees EOF. in_r stays inheritable so the
               child's stdin handle is valid; the parent's copy is closed below. */
            CloseHandle(in_w);
            /* only the parent ends stay non-inheritable */
            SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);

            let mut cmdline: Vec<u16> = Vec::new();
            for c in quote_arg(&spec.exe.to_string_lossy()).encode_utf16() {
                cmdline.push(c);
            }
            for a in spec.args {
                cmdline.push(' ' as u16);
                for c in quote_arg(a).encode_utf16() {
                    cmdline.push(c);
                }
            }
            cmdline.push(0);
            let app = wide(&spec.exe.to_string_lossy());
            let cwd = wide(&spec.cwd.to_string_lossy());
            let env = env_block(spec.env);

            let mut si: StartupInfoExW = std::mem::zeroed();
            si.info.cb = std::mem::size_of::<StartupInfoExW>() as u32;
            si.info.flags = STARTF_USESTDHANDLES;
            si.info.std_in = in_r;
            si.info.std_out = out_w;
            si.info.std_err = err_w;

            /* attribute list must be pointer-aligned; the capabilities struct
               must outlive CreateProcessW (the list stores a pointer to it) */
            let mut attr_buf: Vec<usize> = Vec::new();
            let mut caps_storage = SecurityCapabilities {
                app_container_sid: std::ptr::null_mut(),
                capabilities: std::ptr::null_mut(),
                capability_count: 0,
                reserved: 0,
            };
            if let Some(caps) = spec.container {
                let mut size = 0usize;
                InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
                attr_buf = vec![0usize; (size + std::mem::size_of::<usize>() - 1) / std::mem::size_of::<usize>()];
                let list = attr_buf.as_mut_ptr() as *mut c_void;
                if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
                    return Err(io::Error::last_os_error());
                }
                caps_storage.app_container_sid = caps.app_container_sid;
                caps_storage.capabilities = caps.capabilities;
                caps_storage.capability_count = caps.capability_count;
                caps_storage.reserved = caps.reserved;
                let mut cap_ptr = caps_storage;
                if UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                    &mut cap_ptr as *mut SecurityCapabilities as *mut c_void,
                    std::mem::size_of::<SecurityCapabilities>(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                si.attr_list = list;
            }

            let mut pi = ProcessInformation { process: std::ptr::null_mut(), thread: std::ptr::null_mut(), pid: 0, tid: 0 };
            let mut flags = CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
            if spec.container.is_some() {
                /* a confined child gets no console: it could not access the
                   parent's console object anyway, and loader init would fail */
                flags |= CREATE_NO_WINDOW;
            }
            let created = CreateProcessW(
                app.as_ptr(),
                cmdline.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1,
                flags,
                env.as_ptr() as *const c_void,
                cwd.as_ptr(),
                &mut si,
                &mut pi,
            );
            /* parent copies of the child ends */
            CloseHandle(in_r);
            CloseHandle(out_w);
            CloseHandle(err_w);
            if !attr_buf.is_empty() {
                DeleteProcThreadAttributeList(attr_buf.as_mut_ptr() as *mut c_void);
            }
            if created == 0 {
                CloseHandle(out_r);
                CloseHandle(err_r);
                return Err(io::Error::last_os_error());
            }
            if let Some(job) = spec.job {
                AssignProcessToJobObject(job, pi.process);
            }
            if ResumeThread(pi.thread) == u32::MAX {
                TerminateProcess(pi.process, 1);
                CloseHandle(pi.thread);
                CloseHandle(pi.process);
                CloseHandle(out_r);
                CloseHandle(err_r);
                return Err(io::Error::last_os_error());
            }
            CloseHandle(pi.thread);
            Ok(Child {
                process: pi.process,
                pid: pi.pid,
                stdout: Some(File::from_raw_handle(out_r as _)),
                stderr: Some(File::from_raw_handle(err_r as _)),
                code: None,
            })
        }
    }

    impl Child {
        pub fn take_stdout(&mut self) -> Option<File> {
            self.stdout.take()
        }

        pub fn take_stderr(&mut self) -> Option<File> {
            self.stderr.take()
        }
        pub fn try_wait(&mut self) -> io::Result<Option<u32>> {
            if let Some(c) = self.code {
                return Ok(Some(c));
            }
            let r = unsafe { WaitForSingleObject(self.process, 0) };
            if r == WAIT_OBJECT_0 {
                let mut code: u32 = STILL_ACTIVE;
                unsafe {
                    GetExitCodeProcess(self.process, &mut code);
                }
                self.code = Some(code);
                return Ok(Some(code));
            }
            Ok(None)
        }

        pub fn wait(&mut self) -> io::Result<u32> {
            if let Some(c) = self.code {
                return Ok(c);
            }
            unsafe {
                WaitForSingleObject(self.process, INFINITE);
            }
            match self.try_wait()? {
                Some(c) => Ok(c),
                None => Ok(STILL_ACTIVE),
            }
        }

        pub fn kill(&mut self) -> io::Result<()> {
            unsafe {
                TerminateProcess(self.process, 1);
            }
            Ok(())
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.process);
            }
        }
    }
}

/// Windows AppContainer confinement: a container SID with no capabilities has
/// no network access, and it only sees files ACL-granted to its SID. This is
/// what makes `network: "deny"` / `fs: "workspace"` enforceable on Windows.
#[cfg(windows)]
mod win_container {
    use std::ffi::c_void;
    use std::io;

    pub type Sid = *mut c_void;

    #[repr(C)]
    struct SidAndAttributes {
        sid: Sid,
        attributes: u32,
    }

    #[repr(C)]
    struct TrusteeW {
        multiple_trustee: *mut TrusteeW,
        multiple_operation: u32,
        trustee_form: u32,
        trustee_type: u32,
        name: *mut u16,
    }

    #[repr(C)]
    struct ExplicitAccessW {
        access_permissions: u32,
        access_mode: u32,
        inheritance: u32,
        trustee: TrusteeW,
    }

    const SE_FILE_OBJECT: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 4;
    const GRANT_ACCESS: u32 = 1;
    const TRUSTEE_IS_SID: u32 = 0;
    const TRUSTEE_IS_UNKNOWN: u32 = 0;
    const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 3;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_EXECUTE: u32 = 0x2000_0000;
    const ERROR_ALREADY_EXISTS_HRESULT: i32 = 0x8007_00B7u32 as i32;
    const SECURITY_APP_PACKAGE_AUTHORITY: u32 = 15;

    #[link(name = "userenv")]
    unsafe extern "system" {
        fn CreateAppContainerProfile(
            name: *const u16,
            display: *const u16,
            desc: *const u16,
            capabilities: *mut SidAndAttributes,
            count: u32,
            sid: *mut Sid,
        ) -> i32;
        fn DeriveAppContainerSidFromAppContainerName(name: *const u16, sid: *mut Sid) -> i32;
        fn GetAppContainerFolderPath(sid_string: *const u16, path: *mut *mut u16) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(p: *mut c_void);
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertSidToStringSidW(sid: Sid, out: *mut *mut u16) -> i32;
        fn GetNamedSecurityInfoW(
            object: *const u16,
            object_type: u32,
            info: u32,
            owner: *mut Sid,
            group: *mut Sid,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn SetEntriesInAclW(
            count: u32,
            entries: *const ExplicitAccessW,
            old: *mut c_void,
            new: *mut *mut c_void,
        ) -> u32;
        fn SetNamedSecurityInfoW(
            object: *mut u16,
            object_type: u32,
            info: u32,
            owner: Sid,
            group: Sid,
            dacl: *mut c_void,
            sacl: *mut c_void,
        ) -> u32;
        fn FreeSid(sid: Sid) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(p: *mut c_void) -> *mut c_void;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The AppContainer SID for `name`, created on first use. The caller owns
    /// it and must release it with `free_sid`.
    pub fn container_sid(name: &str) -> io::Result<Sid> {
        let wname = wide(name);
        let wdisplay = wide("Aegis MCP sandbox");
        let wdesc = wide("Confinement for agent-launched programs");
        let mut sid: Sid = std::ptr::null_mut();
        let hr = unsafe {
            CreateAppContainerProfile(wname.as_ptr(), wdisplay.as_ptr(), wdesc.as_ptr(), std::ptr::null_mut(), 0, &mut sid)
        };
        if hr < 0 && hr != ERROR_ALREADY_EXISTS_HRESULT {
            return Err(io::Error::other(format!("CreateAppContainerProfile failed: 0x{:08x}", hr as u32)));
        }
        if hr == ERROR_ALREADY_EXISTS_HRESULT as i32 || sid.is_null() {
            let hr2 = unsafe { DeriveAppContainerSidFromAppContainerName(wname.as_ptr(), &mut sid) };
            if hr2 < 0 || sid.is_null() {
                return Err(io::Error::other(format!("DeriveAppContainerSid failed: 0x{:08x}", hr2 as u32)));
            }
        }
        Ok(sid)
    }

    pub fn free_sid(sid: Sid) {
        if !sid.is_null() {
            unsafe {
                FreeSid(sid);
            }
        }
    }

    /// The AppContainer profile folder (`...\Packages\<name>\AC`) for `sid`.
    pub fn folder_path(sid: Sid) -> io::Result<std::path::PathBuf> {
        let mut s: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut s) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut out: *mut u16 = std::ptr::null_mut();
        let hr = unsafe { GetAppContainerFolderPath(s, &mut out) };
        unsafe {
            LocalFree(s as *mut c_void);
        }
        if hr < 0 || out.is_null() {
            return Err(io::Error::other(format!("GetAppContainerFolderPath failed: 0x{:08x}", hr as u32)));
        }
        let mut len = 0usize;
        while unsafe { *out.add(len) } != 0 {
            len += 1;
        }
        let path = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(out, len) });
        unsafe {
            CoTaskMemFree(out as *mut c_void);
        }
        Ok(std::path::PathBuf::from(path))
    }

    /// Grant the container SID access to `path` (a file or directory; directory
    /// grants inherit to children created later, and existing entries are
    /// granted explicitly because Windows does not propagate the new ACE).
    pub fn grant(path: &std::path::Path, sid: Sid, write: bool) -> io::Result<()> {
        grant_one(path, sid, write)?;
        if path.is_dir() {
            grant_children(path, sid, write, 0)?;
        }
        Ok(())
    }

    fn grant_children(dir: &std::path::Path, sid: Sid, write: bool, depth: usize) -> io::Result<()> {
        if depth > 16 {
            return Ok(());
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return Ok(()),
        };
        for entry in entries.flatten() {
            let p = entry.path();
            grant_one(&p, sid, write)?;
            if p.is_dir() {
                grant_children(&p, sid, write, depth + 1)?;
            }
        }
        Ok(())
    }

    fn grant_one(path: &std::path::Path, sid: Sid, write: bool) -> io::Result<()> {
        let mut wpath = wide(&path.to_string_lossy());
        let mut dacl: *mut c_void = std::ptr::null_mut();
        let mut desc: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wpath.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut desc,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let mut perms = GENERIC_READ | GENERIC_EXECUTE;
        if write {
            perms |= GENERIC_WRITE;
        }
        let entry = ExplicitAccessW {
            access_permissions: perms,
            access_mode: GRANT_ACCESS,
            inheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            trustee: TrusteeW {
                multiple_trustee: std::ptr::null_mut(),
                multiple_operation: 0,
                trustee_form: TRUSTEE_IS_SID,
                trustee_type: TRUSTEE_IS_UNKNOWN,
                name: sid as *mut u16,
            },
        };
        let mut new_dacl: *mut c_void = std::ptr::null_mut();
        let rc2 = unsafe { SetEntriesInAclW(1, &entry, dacl, &mut new_dacl) };
        let result = if rc2 != 0 {
            Err(io::Error::from_raw_os_error(rc2 as i32))
        } else {
            let rc3 = unsafe {
                SetNamedSecurityInfoW(
                    wpath.as_mut_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    new_dacl,
                    std::ptr::null_mut(),
                )
            };
            if rc3 != 0 {
                Err(io::Error::from_raw_os_error(rc3 as i32))
            } else {
                Ok(())
            }
        };
        unsafe {
            if !new_dacl.is_null() {
                LocalFree(new_dacl);
            }
            if !desc.is_null() {
                LocalFree(desc);
            }
        }
        let _ = SECURITY_APP_PACKAGE_AUTHORITY;
        result
    }
}

#[cfg(unix)]
mod unix_child {
    use super::Policy;
    use std::io;
    use std::path::Path;
    use std::process;

    const SIGKILL: i32 = 9;

    #[cfg(target_os = "linux")]
    #[repr(C)]
    struct Rlimit {
        cur: u64,
        max: u64,
    }

    #[cfg(target_os = "linux")]
    const RLIMIT_CPU: i32 = 0;
    #[cfg(target_os = "linux")]
    const RLIMIT_NPROC: i32 = 6;
    #[cfg(target_os = "linux")]
    const RLIMIT_AS: i32 = 9;

    unsafe extern "C" {
        fn setpgid(pid: i32, pgid: i32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
        #[cfg(target_os = "linux")]
        fn setrlimit(resource: i32, rlim: *const Rlimit) -> i32;
        #[cfg(target_os = "linux")]
        fn unshare(flags: i32) -> i32;
    }

    #[cfg(target_os = "linux")]
    const CLONE_NEWUSER: i32 = 0x1000_0000;
    #[cfg(target_os = "linux")]
    const CLONE_NEWNET: i32 = 0x4000_0000;

    /// Filesystem confinement through Landlock (Linux 5.13+). The ruleset
    /// allows read+exec on the exe directory and the system roots a dynamic
    /// program needs, read/write on the workspace, and nothing else.
    #[cfg(target_os = "linux")]
    mod landlock {
        use std::ffi::{c_char, CString};
        use std::io;
        use std::os::unix::ffi::OsStrExt;
        use std::path::Path;

        #[repr(C)]
        struct RulesetAttr {
            handled_access_fs: u64,
        }

        #[repr(C)]
        struct PathBeneathAttr {
            allowed_access: u64,
            parent_fd: i32,
        }

        const CREATE_RULESET: i64 = 444;
        const ADD_RULE: i64 = 445;
        const RESTRICT_SELF: i64 = 446;
        const RULE_PATH_BENEATH: i32 = 1;
        const CREATE_RULESET_VERSION: usize = 1;
        const PR_SET_NO_NEW_PRIVS: i32 = 38;
        const O_PATH: i32 = 0o10000000;
        const O_CLOEXEC: i32 = 0o2000000;

        const EXECUTE: u64 = 1 << 0;
        const WRITE_FILE: u64 = 1 << 1;
        const READ_FILE: u64 = 1 << 2;
        const READ_DIR: u64 = 1 << 3;
        const REMOVE_DIR: u64 = 1 << 4;
        const REMOVE_FILE: u64 = 1 << 5;
        const MAKE_CHAR: u64 = 1 << 6;
        const MAKE_DIR: u64 = 1 << 7;
        const MAKE_REG: u64 = 1 << 8;
        const MAKE_SOCK: u64 = 1 << 9;
        const MAKE_FIFO: u64 = 1 << 10;
        const MAKE_BLOCK: u64 = 1 << 11;
        const MAKE_SYM: u64 = 1 << 12;
        const REFER: u64 = 1 << 13;
        const TRUNCATE: u64 = 1 << 14;

        const READ_EXEC: u64 = EXECUTE | READ_FILE | READ_DIR;
        const FULL: u64 = EXECUTE | WRITE_FILE | READ_FILE | READ_DIR | REMOVE_DIR | REMOVE_FILE
            | MAKE_CHAR | MAKE_DIR | MAKE_REG | MAKE_SOCK | MAKE_FIFO | MAKE_BLOCK | MAKE_SYM;

        unsafe extern "C" {
            fn syscall(num: i64, ...) -> i64;
            fn open(path: *const c_char, flags: i32, ...) -> i32;
            fn close(fd: i32) -> i32;
            fn prctl(option: i32, ...) -> i32;
        }

        fn open_path(p: &Path) -> Option<i32> {
            let c = CString::new(p.as_os_str().as_bytes()).ok()?;
            let fd = unsafe { open(c.as_ptr(), O_PATH | O_CLOEXEC) };
            if fd < 0 { None } else { Some(fd) }
        }

        fn abi_version() -> i64 {
            unsafe { syscall(CREATE_RULESET, std::ptr::null::<RulesetAttr>(), 0usize, CREATE_RULESET_VERSION) }
        }

        /// Path fds (opened before the fork) and the access each grants.
        pub struct Prepared {
            abi: i64,
            fds: Vec<(i32, u64)>,
        }

        impl Drop for Prepared {
            fn drop(&mut self) {
                for (fd, _) in self.fds.drain(..) {
                    unsafe {
                        close(fd);
                    }
                }
            }
        }

        /// Open the rule paths now (allocating is fine in the server) so the
        /// post-fork child only issues syscalls. Errors when Landlock is not
        /// available - the policy must fail closed.
        pub fn prepare(root: &Path, exe_dir: &Path) -> io::Result<Prepared> {
            let abi = abi_version();
            if abi < 1 {
                return Err(io::Error::other(
                    "Landlock is not available on this kernel (Linux 5.13+ is required)",
                ));
            }
            let mut fds: Vec<(i32, u64)> = Vec::new();
            match open_path(root) {
                Some(fd) => fds.push((fd, FULL)),
                None => return Err(io::Error::other(format!("cannot open workspace {}", root.display()))),
            }
            for p in [exe_dir, Path::new("/usr"), Path::new("/lib"), Path::new("/lib64"), Path::new("/etc")] {
                if let Some(fd) = open_path(p) {
                    fds.push((fd, READ_EXEC));
                }
            }
            if let Some(fd) = open_path(Path::new("/dev/null")) {
                fds.push((fd, READ_FILE | WRITE_FILE));
            }
            Ok(Prepared { abi, fds })
        }

        /// Create the ruleset and restrict the current process. Runs in the
        /// post-fork child: syscalls only, no allocation.
        pub fn restrict(mut prep: Prepared) -> io::Result<()> {
            unsafe {
                let mut handled = FULL;
                if prep.abi >= 2 {
                    handled |= REFER;
                }
                if prep.abi >= 3 {
                    handled |= TRUNCATE;
                }
                let attr = RulesetAttr { handled_access_fs: handled };
                let rfd = syscall(
                    CREATE_RULESET,
                    &attr as *const RulesetAttr,
                    std::mem::size_of::<RulesetAttr>(),
                    0usize,
                ) as i32;
                if rfd < 0 {
                    return Err(io::Error::last_os_error());
                }
                for (fd, access) in prep.fds.drain(..) {
                    let rule = PathBeneathAttr { allowed_access: access & handled, parent_fd: fd };
                    let r = syscall(
                        ADD_RULE,
                        rfd as i64,
                        RULE_PATH_BENEATH as i64,
                        &rule as *const PathBeneathAttr,
                        0usize,
                    ) as i32;
                    close(fd);
                    if r != 0 {
                        close(rfd);
                        return Err(io::Error::last_os_error());
                    }
                }
                if prctl(PR_SET_NO_NEW_PRIVS, 1usize, 0usize, 0usize, 0usize) != 0 {
                    close(rfd);
                    return Err(io::Error::last_os_error());
                }
                let rr = syscall(RESTRICT_SELF, rfd as i64, 0usize) as i32;
                close(rfd);
                if rr != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        }
    }

    /// Enter a fresh user+network namespace. Needs no privileges where
    /// unprivileged user namespaces are allowed; a kernel that refuses makes
    /// the spawn fail (the policy never silently degrades). The uid is left
    /// unmapped - the child sees `nobody` - which is enough for isolation and
    /// avoids the parent-side uid_map dance.
    #[cfg(target_os = "linux")]
    fn isolate_network() -> io::Result<()> {
        if unsafe { unshare(CLONE_NEWUSER | CLONE_NEWNET) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Put the child in its own process group (always, so the whole tree can
    /// be signalled) and apply the configured rlimits, network isolation and
    /// filesystem confinement before exec.
    pub fn install(cmd: &mut process::Command, policy: &Policy, root: &Path, exe_dir: &Path) -> io::Result<()> {
        use std::os::unix::process::CommandExt;
        let memory = policy.memory_mb;
        let cpu = policy.cpu_secs;
        let procs = policy.processes;
        let isolate_net = policy.network_deny;
        #[cfg(target_os = "linux")]
        let mut fs_prep = if policy.fs_workspace {
            Some(landlock::prepare(root, exe_dir)?)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let _ = (root, exe_dir);
        unsafe {
            cmd.pre_exec(move || {
                if setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                if isolate_net {
                    isolate_network()?;
                }
                #[cfg(target_os = "linux")]
                if let Some(p) = fs_prep.take() {
                    landlock::restrict(p)?;
                }
                #[cfg(target_os = "linux")]
                {
                    if memory > 0 {
                        let bytes = memory.saturating_mul(1024 * 1024);
                        let lim = Rlimit { cur: bytes, max: bytes };
                        if setrlimit(RLIMIT_AS, &lim) != 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    if cpu > 0 {
                        let lim = Rlimit { cur: cpu, max: cpu };
                        if setrlimit(RLIMIT_CPU, &lim) != 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                    if procs > 0 {
                        let lim = Rlimit { cur: procs, max: procs };
                        if setrlimit(RLIMIT_NPROC, &lim) != 0 {
                            return Err(io::Error::last_os_error());
                        }
                    }
                }
                #[cfg(not(target_os = "linux"))]
                let _ = (memory, cpu, procs, isolate_net);
                Ok(())
            });
        }
        Ok(())
    }

    pub fn kill_group(pgid: u32) {
        unsafe {
            kill(-(pgid as i32), SIGKILL);
        }
    }
}

fn read_capped<R: Read>(mut r: R, cap: usize) -> (Vec<u8>, bool) {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = n.min(cap - out.len());
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

enum ReadLine {
    Eof,
    Line(String),
    TooLong,
}

/// Read one newline-terminated line with a hard byte cap. A line past the cap
/// is drained to its terminator and reported as `TooLong` rather than buffered.
fn read_capped_line<R: BufRead>(r: &mut R, cap: usize) -> io::Result<ReadLine> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let available = r.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(ReadLine::Eof);
            }
            break;
        }
        match available.iter().position(|&b| b == b'\n') {
            Some(pos) => {
                if buf.len() + pos > cap {
                    r.consume(pos + 1);
                    return Ok(ReadLine::TooLong);
                }
                buf.extend_from_slice(&available[..pos]);
                r.consume(pos + 1);
                break;
            }
            None => {
                if buf.len() + available.len() > cap {
                    let len = available.len();
                    r.consume(len);
                    loop {
                        let avail = r.fill_buf()?;
                        if avail.is_empty() {
                            return Ok(ReadLine::TooLong);
                        }
                        match avail.iter().position(|&b| b == b'\n') {
                            Some(p) => {
                                r.consume(p + 1);
                                return Ok(ReadLine::TooLong);
                            }
                            None => {
                                let l = avail.len();
                                r.consume(l);
                            }
                        }
                    }
                }
                let len = available.len();
                buf.extend_from_slice(available);
                r.consume(len);
            }
        }
    }
    match String::from_utf8(buf) {
        Ok(s) => Ok(ReadLine::Line(s)),
        Err(_) => Ok(ReadLine::Line(String::new())),
    }
}

// ---------------------------------------------------------------------------
// tool implementations
// ---------------------------------------------------------------------------

struct Tools {
    sessions: HashMap<String, Session>,
    next_id: u64,
    compiler_exe: PathBuf,
    stdlib_dir: PathBuf,
    max_sessions: usize,
    timeout: Duration,
    policy: Policy,
    /// Background processes spawned by run_object, keyed by pid, so they can
    /// be listed, killed explicitly, or cleaned up with their session.
    children: HashMap<u32, BgChild>,
    /// The AppContainer SID used for confined runs (Windows), created once.
    #[cfg(windows)]
    container_sid: Option<win_container::Sid>,
    /// Whether the client can display image content blocks (from the
    /// initialize capabilities hint; true unless it says otherwise).
    client_images: bool,
}

/// One supervised background child.
struct BgChild {
    child: process::Child,
    guard: ChildGuard,
    session: String,
    exe: String,
    started_ms: u64,
}

/// A policy bound to one run's paths: the workspace root is where the child
/// runs and what `fs: "workspace"` confines it to, the exe directory must stay
/// readable/executable.
struct RunPolicy {
    policy: Policy,
    root: PathBuf,
    exe_dir: PathBuf,
}

/// Wall-clock milliseconds since the Unix epoch (0 if the clock is before it).
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Execution policy for children launched by `run_object`: capability
/// requests plus resource limits. Loaded from `AEGIS_MCP_POLICY` (inline JSON
/// or a file path) and refused when a request cannot be enforced.
#[derive(Clone, Debug, Default)]
struct Policy {
    network_deny: bool,
    fs_workspace: bool,
    memory_mb: u64,
    cpu_secs: u64,
    processes: u64,
}

impl Policy {
    /// Parse a policy document. Unknown keys are errors so a typo cannot
    /// silently disable a limit.
    fn parse(text: &str) -> Result<Policy, String> {
        let v: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("invalid policy JSON: {}", e))?;
        let obj = v.as_object().ok_or("policy must be a JSON object")?;
        let mut p = Policy::default();
        for (k, val) in obj {
            match k.as_str() {
                "network" => {
                    p.network_deny = match val.as_str() {
                        Some("inherit") => false,
                        Some("deny") => true,
                        _ => return Err("policy 'network' must be \"inherit\" or \"deny\"".into()),
                    }
                }
                "fs" => {
                    p.fs_workspace = match val.as_str() {
                        Some("inherit") => false,
                        Some("workspace") => true,
                        _ => return Err("policy 'fs' must be \"inherit\" or \"workspace\"".into()),
                    }
                }
                "limits" => {
                    let l = val.as_object().ok_or("policy 'limits' must be an object")?;
                    for (lk, lv) in l {
                        let n = lv.as_u64().ok_or_else(|| {
                            format!("policy limit '{}' must be a non-negative integer", lk)
                        })?;
                        match lk.as_str() {
                            "memory_mb" => p.memory_mb = n,
                            "cpu_secs" => p.cpu_secs = n,
                            "processes" => p.processes = n,
                            other => return Err(format!("unknown policy limit '{}'", other)),
                        }
                    }
                }
                other => return Err(format!("unknown policy key '{}'", other)),
            }
        }
        Ok(p)
    }

    fn has_limits(&self) -> bool {
        self.memory_mb > 0 || self.cpu_secs > 0 || self.processes > 0
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "network": if self.network_deny { "deny" } else { "inherit" },
            "fs": if self.fs_workspace { "workspace" } else { "inherit" },
            "limits": {
                "memory_mb": self.memory_mb,
                "cpu_secs": self.cpu_secs,
                "processes": self.processes,
            },
        })
    }
}

/// What this build can actually enforce. A policy requesting anything in
/// `unavailable` makes runs fail closed instead of silently running
/// unrestricted.
struct Capabilities {
    memory_limit: bool,
    cpu_limit: bool,
    process_limit: bool,
    tree_kill: bool,
    network_deny: bool,
    fs_confine: bool,
}

fn capabilities() -> Capabilities {
    Capabilities {
        memory_limit: cfg!(any(windows, target_os = "linux")),
        cpu_limit: cfg!(any(windows, target_os = "linux")),
        process_limit: cfg!(any(windows, target_os = "linux")),
        tree_kill: cfg!(any(windows, unix)),
        network_deny: cfg!(any(windows, target_os = "linux")),
        fs_confine: cfg!(any(windows, target_os = "linux")),
    }
}

impl Tools {
    fn call(&mut self, name: &str, args: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        match name {
            "create_session" => self.create_session(args),
            "close_session" => self.close_session(args),
            "stream_item" => self.stream_item(args),
            "stream_source" => self.stream_source(args),
            "stream_file" => self.stream_file(args),
            "eos" => self.eos(args),
            "sync" => self.tool_sync(args),
            "rollback" => self.tool_rollback(args),
            "chunk_source" => self.chunk_source(args),
            "read_workspace_file" => self.read_workspace_file(args),
            "link_object" => self.link_object(args),
            "link_dylib" => self.link_dylib(args),
            "run_object" => self.run_object(args),
            "kill_object" => self.kill_object(args),
            "list_processes" => self.list_processes(),
            "sandbox_status" => self.sandbox_status(),
            "sessions" => self.sessions_list(),
            other => (err_text(&format!("unknown tool '{}'", other)), true),
        }
    }

    fn create_session(
        &mut self,
        a: &serde_json::Map<String, serde_json::Value>,
    ) -> (String, bool) {
        if self.sessions.len() >= self.max_sessions {
            return (
                err_text(&format!(
                    "session limit reached ({}); close a session before opening another",
                    self.max_sessions
                )),
                true,
            );
        }
        let workspace = a.get("workspace").and_then(|v| v.as_str()).map(PathBuf::from);
        let reset = a.get("reset").and_then(|v| v.as_bool()).unwrap_or(false);
        if reset {
            if let Some(ws) = &workspace {
                let _ = std::fs::remove_file(ws.join(".aegis").join("wal.log"));
                let _ = std::fs::remove_file(ws.join(".aegis").join("snapshot.json"));
            }
        }
        let emit_obj = a.get("emit_obj").and_then(|v| v.as_str()).map(|s| {
            let p = PathBuf::from(s);
            match (&workspace, p.is_absolute()) {
                (Some(ws), false) => ws.join(&p).to_string_lossy().to_string(),
                _ => s.to_string(),
            }
        });
        let main = a.get("main").and_then(|v| v.as_str()).map(|s| s.to_string());
        let target = a.get("target").and_then(|v| v.as_str()).map(|s| s.to_string());
        let target = codegen::resolve_target(target.as_deref());
        let id = format!("mcp-{}", self.next_id);
        self.next_id += 1;
        let mut sess = Session::new(workspace.as_deref(), emit_obj, main, target);

        // Reopen: if the workspace has a project C-WAL from a previous session,
        // replay its `chunk` records so an existing program is live immediately
        // (items + symbol table) and only new changes need streaming.
        let mut replayed = 0usize;
        let mut wal_note = String::new();
        match sess.wal_replay() {
            Ok(records) => {
                for r in records {
                    if r.op != "chunk" {
                        continue;
                    }
                    match wire::decode(&r.payload) {
                        Ok((_schema, Some(item))) => {
                            sess.ingest_replay(&item);
                            replayed += 1;
                        }
                        _ => {}
                    }
                }
            }
            Err(e) => wal_note.push_str(&format!("; wal: {}", e)),
        }
        if replayed > 0 {
            wal_note.push_str(&format!("; reopened from wal ({} items)", replayed));
        }

        // Optional: preload seed modules so the agent can use stdlib methods
        // (String.is_digit, Stack, ...) without streaming the module by hand.
        // Preloads deliberately bypass the WAL (re-applied from disk per
        // session), so a crash mid-preload can never duplicate items.
        let mut loaded: Vec<String> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        if let Some(spec) = a.get("stdlib").and_then(|v| v.as_str()) {
            let trimmed = spec.trim();
            let names: Vec<String> = if trimmed.eq_ignore_ascii_case("all")
                || trimmed.eq_ignore_ascii_case("true")
            {
                list_stdlib_modules(&self.stdlib_dir)
            } else {
                trimmed
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            };
            for name in names {
                if !valid_module_name(&name) {
                    missing.push(format!("{} (invalid name)", name));
                    continue;
                }
                let path = self.stdlib_dir.join(format!("{}.aegis", name));
                match std::fs::read_to_string(&path) {
                    Ok(src) => match parse_items(&src) {
                        Ok(items) => {
                            for it in &items {
                                sess.ingest_replay(it);
                            }
                            loaded.push(name);
                        }
                        Err(e) => missing.push(format!("{} (parse: {})", name, e)),
                    },
                    Err(_) => missing.push(name),
                }
            }
        }

        self.sessions.insert(id.clone(), sess);
        let mut note = "created in-process compile session (Live)".to_string();
        if let Some(o) = &workspace {
            note.push_str(&format!("; workspace {}", o.display()));
        }
        note.push_str(&wal_note);
        if let Some(m) = a.get("main").and_then(|v| v.as_str()) {
            note.push_str(&format!("; entry {} (emit aegis_main needed to link)", m));
        }
        if !loaded.is_empty() {
            note.push_str(&format!("; preloaded stdlib [{}]", loaded.join(", ")));
        }
        if !missing.is_empty() {
            note.push_str(&format!("; stdlib not found [{}]", missing.join(", ")));
        }
        (
            serde_json::json!({ "ok": true, "session_id": id, "note": note }).to_string(),
            false,
        )
    }

    fn close_session(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        match a.get("session_id").and_then(|v| v.as_str()) {
            Some(id) => {
                self.sessions.remove(id);
                // Background children belong to the session that started
                // them: closing it stops them too.
                let pids: Vec<u32> = self
                    .children
                    .iter()
                    .filter(|(_, c)| c.session == id)
                    .map(|(pid, _)| *pid)
                    .collect();
                let killed = pids.len();
                for pid in pids {
                    if let Some(mut c) = self.children.remove(&pid) {
                        c.guard.kill_tree(&mut c.child);
                        let _ = c.child.wait();
                    }
                }
                (
                    serde_json::json!({ "ok": true, "closed": id, "killed": killed }).to_string(),
                    false,
                )
            }
            None => (err_text("missing 'session_id'"), true),
        }
    }

    fn stream_item(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let id = a.get("session_id").and_then(|v| v.as_str());
        let chunk = a.get("chunk").and_then(|v| v.as_str());
        let (Some(id), Some(chunk)) = (id, chunk) else {
            return (err_text("requires 'session_id' and 'chunk' (a wire chunk line like {\"schema\":3,\"item\":...})"), true);
        };
        let Some(sess) = self.sessions.get_mut(id) else {
            return (err_text(&format!("no such session '{}'", id)), true);
        };
        match wire::decode(chunk) {
            Ok((_schema, None)) => {
                let (text, _closed) = sess.eos();
                (text, false)
            }
            Ok((_schema, Some(item))) => (sess.ingest(&item), false),
            Err(e) => (err_text(&format!("wire: {}", e)), true),
        }
    }

    fn stream_source(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let id = a.get("session_id").and_then(|v| v.as_str());
        let src = a.get("source").and_then(|v| v.as_str());
        let (Some(id), Some(src)) = (id, src) else {
            return (err_text("requires 'session_id' and 'source' (one top-level item, e.g. an impl or struct)"), true);
        };
        let Some(sess) = self.sessions.get_mut(id) else {
            return (err_text(&format!("no such session '{}'", id)), true);
        };
        match parse_items(src) {
            Ok(items) if items.len() == 1 => (sess.ingest(&items[0]), false),
            Ok(items) => (
                err_text(&format!("expected exactly one top-level item, got {}", items.len())),
                true,
            ),
            Err(e) => (err_text(&format!("parse: {}", e)), true),
        }
    }

    fn stream_file(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let id = a.get("session_id").and_then(|v| v.as_str());
        let src = if let Some(p) = a.get("path").and_then(|v| v.as_str()) {
            match std::fs::read_to_string(p) {
                Ok(s) => Some(s),
                Err(e) => return (err_text(&format!("cannot read '{}': {}", p, e)), true),
            }
        } else {
            a.get("source").and_then(|v| v.as_str()).map(|s| s.to_string())
        };
        let (Some(id), Some(src)) = (id, src) else {
            return (err_text("requires 'session_id' and 'source' (or 'path')"), true);
        };
        let Some(sess) = self.sessions.get_mut(id) else {
            return (err_text(&format!("no such session '{}'", id)), true);
        };
        match parse_items(&src) {
            Ok(items) => {
                let mut reports = Vec::new();
                for it in &items {
                    reports.push(sess.ingest(it));
                }
                (serde_json::json!({ "ok": true, "count": items.len(), "reports": reports }).to_string(), false)
            }
            Err(e) => (err_text(&format!("parse: {}", e)), true),
        }
    }

    fn eos(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(id) = a.get("session_id").and_then(|v| v.as_str()) else {
            return (err_text("requires 'session_id'"), true);
        };
        let Some(sess) = self.sessions.get_mut(id) else {
            return (err_text(&format!("no such session '{}'", id)), true);
        };
        let (text, _closed) = sess.eos();
        let is_error = !text.contains("\"ok\": true");
        (text, is_error)
    }

    fn tool_sync(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(id) = a.get("session_id").and_then(|v| v.as_str()) else {
            return (err_text("requires 'session_id'"), true);
        };
        match self.sessions.get(id) {
            Some(sess) => (sess.sync(), false),
            None => (err_text(&format!("no such session '{}'", id)), true),
        }
    }

    fn tool_rollback(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(id) = a.get("session_id").and_then(|v| v.as_str()) else {
            return (err_text("requires 'session_id'"), true);
        };
        match self.sessions.get_mut(id) {
            Some(sess) => (sess.rollback(), false),
            None => (err_text(&format!("no such session '{}'", id)), true),
        }
    }

    /// Read a text file from the workspace (or any allowed root), with
    /// optional byte paging. This is how an agent reads back artifacts - the
    /// frame report, a golden file, an ASCII preview - that a run wrote.
    fn read_workspace_file(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        use std::io::{Read, Seek, SeekFrom};
        let Some(path) = self.resolve_path(a, "path") else {
            return (err_text("requires 'path'"), true);
        };
        let canonical = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), true),
        };
        if !self.path_allowed(&canonical) {
            return (
                err_text(&format!(
                    "path outside the allowed roots (session workspace / server cwd): {}",
                    path.display()
                )),
                true,
            );
        }
        let offset = a.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
        let length = a
            .get("length")
            .and_then(|v| v.as_u64())
            .unwrap_or(65536)
            .min(1024 * 1024);
        let mut f = match std::fs::File::open(&canonical) {
            Ok(f) => f,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), true),
        };
        if f.seek(SeekFrom::Start(offset)).is_err() {
            return (err_text("seek failed"), true);
        }
        let mut buf = vec![0u8; length as usize];
        let n = match f.read(&mut buf) {
            Ok(n) => n,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), true),
        };
        buf.truncate(n);
        match String::from_utf8(buf) {
            Ok(t) => (t, false),
            Err(_) => (
                err_text(
                    "file window is not valid UTF-8 (binary); read a text artifact such as the frame report",
                ),
                true,
            ),
        }
    }

    /// Read an image file from the allowed roots: base64 data plus its
    /// sniffed mime type. The tools/call handler wraps this as an MCP image
    /// content block (or a data-URI text block when the client asked for text).
    fn read_workspace_image(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, String, bool) {
        let Some(path) = self.resolve_path(a, "path") else {
            return (err_text("requires 'path'"), String::new(), true);
        };
        let canonical = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), String::new(), true),
        };
        if !self.path_allowed(&canonical) {
            return (
                err_text(&format!(
                    "path outside the allowed roots (session workspace / server cwd): {}",
                    path.display()
                )),
                String::new(),
                true,
            );
        }
        match std::fs::read(&canonical) {
            Ok(bytes) => (base64_encode(&bytes), sniff_mime(&bytes).to_string(), false),
            Err(e) => (err_text(&format!("read {}: {}", path.display(), e)), String::new(), true),
        }
    }

    fn chunk_source(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(path) = self.resolve_path(a, "path") else {
            return (err_text("requires 'path' to a .aegis source file"), true);
        };
        let canonical = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), true),
        };
        if !self.path_allowed(&canonical) {
            return (
                err_text(&format!(
                    "path outside the allowed roots (session workspace / server cwd): {}",
                    path.display()
                )),
                true,
            );
        }
        let src = match std::fs::read_to_string(&canonical) {
            Ok(s) => s,
            Err(e) => return (err_text(&format!("read {}: {}", path.display(), e)), true),
        };
        let shown = path.display().to_string();
        let items = match parse_items(&src) {
            Ok(items) => items,
            Err(e) => return (err_text(&format!("parse {}: {}", shown, e)), true),
        };
        match wire::encode_program(&ast::Program { items }) {
            Ok(lines) => (lines.join("\n"), false),
            Err(e) => (err_text(&format!("wire: {}", e)), true),
        }
    }

    fn link_object(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let (Some(obj), Some(exe)) = (self.resolve_path(a, "object"), self.resolve_path(a, "exe")) else {
            return (err_text("requires 'object' (.o) and 'exe' output path"), true);
        };
        if let Some(msg) = self.confine_error(&obj, "object") {
            return (err_text(&msg), true);
        }
        if let Some(msg) = self.confine_error(&exe, "exe") {
            return (err_text(&msg), true);
        }
        if !self.compiler_exe.exists() {
            return (
                err_text(&format!("compiler not found at {}", self.compiler_exe.display())),
                true,
            );
        }
        // Optional extra C sources (e.g. an FFI helper) compiled by clang
        // alongside the object — the batch `--emit-exe` recipe already accepts
        // `.c` inputs in `run_link`. Accept a JSON array or a JSON-encoded /
        // comma-separated string of `.c` paths. A JSON object (some hosts wrap
        // single values as `{"item": ...}`) is a caller error, not silently
        // dropped — otherwise the symbol shows up as "undefined" at link time
        // and the failure looks like a compiler bug.
        let mut extras: Vec<std::path::PathBuf> = Vec::new();
        if let Some(sources) = a.get("sources") {
            let items: Vec<String> = if let Some(arr) = sources.as_array() {
                let mut items = Vec::new();
                for s in arr {
                    match s.as_str() {
                        Some(s) => items.push(s.to_string()),
                        None => {
                            return (
                                err_text("sources must be a JSON array of .c paths or a string"),
                                true,
                            )
                        }
                    }
                }
                items
            } else if let Some(s) = sources.as_str() {
                // A host may send the array as a JSON-encoded string (e.g.
                // `"[\"geom_helpers.c\"]"`); parse it if it looks like JSON,
                // else split on commas and strip surrounding quotes/brackets.
                if s.trim_start().starts_with('[') {
                    match serde_json::from_str::<Vec<String>>(s) {
                        Ok(v) => v,
                        Err(_) => s.split(',').map(|p| p.trim().to_string()).collect(),
                    }
                } else {
                    s.split(',').map(|p| p.trim().to_string()).collect()
                }
            } else {
                return (
                    err_text("sources must be a JSON array of .c paths or a string, got an unsupported shape"),
                    true,
                );
            };
            for item in items {
                let p = item.trim().trim_matches('"');
                if p.is_empty() {
                    continue;
                }
                let resolved = self.resolve_path_str(a, p);
                if !resolved.exists() {
                    return (err_text(&format!("source not found: {}", resolved.display())), true);
                }
                if let Some(msg) = self.confine_error(&resolved, "source") {
                    return (err_text(&msg), true);
                }
                extras.push(resolved);
            }
        }
        let mut cmd = process::Command::new(&self.compiler_exe);
        cmd.arg(&obj);
        for e in &extras {
            cmd.arg(e);
        }
        cmd.arg("--emit-exe").arg(&exe);
        if let Some(t) = a.get("target").and_then(|v| v.as_str()) {
            cmd.arg("--target").arg(t);
        }
        let out = match run_capped(cmd, self.timeout, SUBPROCESS_OUTPUT_CAP) {
            Ok(o) => o,
            Err(e) => return (err_text(&format!("spawn compiler: {}", e)), true),
        };
        let mut text = format_run(&out);
        if out.code.unwrap_or(-1) != 0
            && out.combined().to_lowercase().contains("permission denied")
        {
            text.push_str(
                "\nHint: a running executable or loaded module cannot be overwritten on Windows; \
                 link to a different output path (e.g. app_v2.exe / module_v2.dll) or stop the \
                 running process first.",
            );
        }
        (text, out.timed_out || out.code.unwrap_or(-1) != 0)
    }

    fn link_dylib(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let (Some(obj), Some(dylib)) = (self.resolve_path(a, "object"), self.resolve_path(a, "dylib")) else {
            return (err_text("requires 'object' (.o) and 'dylib' output path"), true);
        };
        if let Some(msg) = self.confine_error(&obj, "object") {
            return (err_text(&msg), true);
        }
        if let Some(msg) = self.confine_error(&dylib, "dylib") {
            return (err_text(&msg), true);
        }
        if !self.compiler_exe.exists() {
            return (
                err_text(&format!("compiler not found at {}", self.compiler_exe.display())),
                true,
            );
        }
        let mut extras: Vec<std::path::PathBuf> = Vec::new();
        if let Some(sources) = a.get("sources") {
            let items: Vec<String> = if let Some(arr) = sources.as_array() {
                let mut items = Vec::new();
                for s in arr {
                    match s.as_str() {
                        Some(s) => items.push(s.to_string()),
                        None => {
                            return (
                                err_text("sources must be a JSON array of .c paths or a string"),
                                true,
                            )
                        }
                    }
                }
                items
            } else if let Some(s) = sources.as_str() {
                if s.trim_start().starts_with('[') {
                    match serde_json::from_str::<Vec<String>>(s) {
                        Ok(v) => v,
                        Err(_) => s.split(',').map(|p| p.trim().to_string()).collect(),
                    }
                } else {
                    s.split(',').map(|p| p.trim().to_string()).collect()
                }
            } else {
                return (
                    err_text("sources must be a JSON array of .c paths or a string, got an unsupported shape"),
                    true,
                );
            };
            for item in items {
                let p = item.trim().trim_matches('"');
                if p.is_empty() {
                    continue;
                }
                let resolved = self.resolve_path_str(a, p);
                if !resolved.exists() {
                    return (err_text(&format!("source not found: {}", resolved.display())), true);
                }
                if let Some(msg) = self.confine_error(&resolved, "source") {
                    return (err_text(&msg), true);
                }
                extras.push(resolved);
            }
        }
        let mut cmd = process::Command::new(&self.compiler_exe);
        cmd.arg(&obj);
        for e in &extras {
            cmd.arg(e);
        }
        cmd.arg("--emit-dylib").arg(&dylib);
        if let Some(t) = a.get("target").and_then(|v| v.as_str()) {
            cmd.arg("--target").arg(t);
        }
        let out = match run_capped(cmd, self.timeout, SUBPROCESS_OUTPUT_CAP) {
            Ok(o) => o,
            Err(e) => return (err_text(&format!("spawn compiler: {}", e)), true),
        };
        let mut text = format_run(&out);
        if out.code.unwrap_or(-1) != 0
            && out.combined().to_lowercase().contains("permission denied")
        {
            text.push_str(
                "\nHint: a running executable or loaded module cannot be overwritten on Windows; \
                 link to a different output path (e.g. module_v2.dll) or stop the running \
                 process first.",
            );
        }
        (text, out.timed_out || out.code.unwrap_or(-1) != 0)
    }

    /// Reap background children that have already exited.
    fn reap_children(&mut self) {
        self.children
            .retain(|_, c| !matches!(c.child.try_wait(), Ok(Some(_))));
    }

    /// Refuse a run when the policy asks for something this build cannot
    /// enforce - fail closed instead of running unrestricted.
    fn policy_gate(&self) -> Option<String> {
        let caps = capabilities();
        if self.policy.network_deny && !caps.network_deny {
            return Some(
                "policy requests network isolation, which is not enforceable on this platform yet; refusing to run"
                    .to_string(),
            );
        }
        if self.policy.fs_workspace && !caps.fs_confine {
            return Some(
                "policy requests filesystem confinement, which is not enforceable on this platform yet; refusing to run"
                    .to_string(),
            );
        }
        None
    }

    /// Report the active policy and what is actually enforced here.
    fn sandbox_status(&self) -> (String, bool) {
        let caps = capabilities();
        let mut enforced: Vec<&str> = vec!["path_containment", "env_scrub", "audit_log"];
        if caps.memory_limit { enforced.push("memory_limit"); }
        if caps.cpu_limit { enforced.push("cpu_limit"); }
        if caps.process_limit { enforced.push("process_limit"); }
        if caps.tree_kill { enforced.push("tree_kill"); }
        if caps.network_deny { enforced.push("network_deny"); }
        if caps.fs_confine { enforced.push("fs_confine"); }
        let mut unavailable: Vec<&str> = Vec::new();
        if !caps.network_deny { unavailable.push("network_deny"); }
        if !caps.fs_confine { unavailable.push("fs_confine"); }
        (
            serde_json::json!({
                "platform": std::env::consts::OS,
                "enforced": enforced,
                "unavailable": unavailable,
                "policy": self.policy.to_json(),
                "refused": self.policy_gate().is_some(),
            })
            .to_string(),
            false,
        )
    }

    /// Directory a run belongs to: the session workspace, else the server cwd.
    fn run_root(&self, a: &serde_json::Map<String, serde_json::Value>) -> PathBuf {
        a.get("session_id")
            .and_then(|v| v.as_str())
            .and_then(|sid| self.sessions.get(sid))
            .and_then(|s| s.workspace.clone())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Append a JSONL audit line for a run to `<workspace>/.aegis/audit.log`
    /// (server cwd when there is no session workspace). Best effort: returns a
    /// note on failure, never fails the run.
    fn audit(
        &self,
        a: &serde_json::Map<String, serde_json::Value>,
        exe: &Path,
        args: &[String],
        out: Option<&RunOut>,
        pid: Option<u32>,
    ) -> Option<String> {
        let root = self.run_root(a);
        let dir = root.join(".aegis");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Some(format!("audit: {}: {}", dir.display(), e));
        }
        let ts = unix_ms();
        let rec = serde_json::json!({
            "ts": ts,
            "session": a.get("session_id").and_then(|v| v.as_str()).unwrap_or(""),
            "tool": "run_object",
            "exe": exe.display().to_string(),
            "args": args.join(" "),
            "pid": pid,
            "exit": out.map(|o| o.code.unwrap_or(-1)),
            "timed_out": out.map(|o| o.timed_out).unwrap_or(false),
            "truncated": out.map(|o| o.truncated).unwrap_or(false),
            "duration_ms": out.map(|o| o.duration.as_millis() as u64),
            "policy": self.policy.to_json(),
        })
        .to_string();
        let path = dir.join("audit.log");
        match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            Ok(mut f) => {
                use std::io::Write;
                match writeln!(f, "{}", rec) {
                    Ok(_) => None,
                    Err(e) => Some(format!("audit: {}: {}", path.display(), e)),
                }
            }
            Err(e) => Some(format!("audit: {}: {}", path.display(), e)),
        }
    }

    /// Kill a background process started by `run_object`.
    fn kill_object(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(pid) = a.get("pid").and_then(|v| v.as_u64()) else {
            return (err_text("requires 'pid' (from a background run_object)"), true);
        };
        let pid = pid as u32;
        match self.children.remove(&pid) {
            Some(mut c) => {
                c.guard.kill_tree(&mut c.child);
                let exit = c.child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                (
                    serde_json::json!({ "ok": true, "pid": pid, "exit": exit }).to_string(),
                    false,
                )
            }
            None => (
                err_text(&format!("no tracked background process with pid {}", pid)),
                true,
            ),
        }
    }

    /// List the background processes started by `run_object`.
    fn list_processes(&mut self) -> (String, bool) {
        self.reap_children();
        let mut items: Vec<serde_json::Value> = self
            .children
            .iter()
            .map(|(pid, c)| {
                serde_json::json!({
                    "pid": pid,
                    "session": c.session,
                    "exe": c.exe,
                    "started_ms": c.started_ms,
                })
            })
            .collect();
        items.sort_by_key(|v| v["pid"].as_u64().unwrap_or(0));
        (serde_json::json!({ "processes": items }).to_string(), false)
    }

    /// Run a linked executable and capture stdout+stderr. `args` is an optional
    /// space-separated string; stdin is closed so a line reader sees EOF instead
    /// of blocking. This keeps the compile -> link -> run loop inside MCP, so a
    /// confined agent never needs a shell to execute what it built.
    fn run_object(&mut self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        if let Some(msg) = self.policy_gate() {
            return (err_text(&msg), true);
        }
        let Some(exe) = self.resolve_path(a, "exe") else {
            return (err_text("requires 'exe' (path to a linked executable)"), true);
        };
        // Canonicalize so a relative name resolves against the server's cwd and
        // the spawn never depends on the OS program search order.
        let exe = match std::fs::canonicalize(&exe) {
            Ok(p) => p,
            Err(_) => {
                return (err_text(&format!("executable not found at {}", exe.display())), true)
            }
        };
        if !self.path_allowed(&exe) {
            return (
                err_text(&format!(
                    "executable outside the allowed roots (session workspace / server cwd): {}",
                    exe.display()
                )),
                true,
            );
        }
        let args: Vec<String> = a
            .get("args")
            .and_then(|v| v.as_str())
            .map(|s| s.split_whitespace().map(|x| x.to_string()).collect())
            .unwrap_or_default();
        let background = a.get("background").and_then(|v| v.as_bool()).unwrap_or(false);
        let format = a.get("format").and_then(|v| v.as_str()).unwrap_or("text");
        if format != "text" && format != "json" {
            return (err_text("'format' must be \"text\" or \"json\""), true);
        }
        let inherit_env = a.get("inherit_env").and_then(|v| v.as_bool()).unwrap_or(false);
        let extra_env = a.get("env").and_then(|v| v.as_str()).unwrap_or("");
        let env = child_env(inherit_env, extra_env);
        let mut cmd = process::Command::new(&exe);
        cmd.args(&args);
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        configure_env(&mut cmd, &env);
        let rp = RunPolicy {
            policy: self.policy.clone(),
            root: self.run_root(a),
            exe_dir: exe.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from(".")),
        };
        if background {
            // The server's own stdout is the JSON-RPC channel: never let a
            // background child inherit it. Background runs have no capture.
            cmd.stdin(process::Stdio::null());
            cmd.stdout(process::Stdio::null());
            cmd.stderr(process::Stdio::null());
            let mut guard = match ChildGuard::prepare(&mut cmd, &rp) {
                Ok(g) => g,
                Err(e) => return (err_text(&format!("prepare sandbox: {}", e)), true),
            };
            match cmd.spawn() {
                Ok(mut child) => {
                    if let Err(e) = guard.after_spawn(&child) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return (err_text(&format!("prepare sandbox: {}", e)), true);
                    }
                    let pid = child.id();
                    self.reap_children();
                    self.children.insert(pid, BgChild {
                        child,
                        guard,
                        session: a.get("session_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        exe: exe.display().to_string(),
                        started_ms: unix_ms(),
                    });
                    let mut reply = serde_json::json!({ "ok": true, "pid": pid });
                    if let Some(note) = self.audit(a, &exe, &args, None, Some(pid)) {
                        reply["audit_error"] = serde_json::Value::String(note);
                    }
                    (reply.to_string(), false)
                }
                Err(e) => (err_text(&format!("spawn {}: {}", exe.display(), e)), true),
            }
        } else {
            #[cfg(windows)]
            if rp.policy.network_deny || rp.policy.fs_workspace {
                return match self.run_container(&exe, &args, &env, &rp) {
                    Ok(out) => self.finish_run(a, &exe, &args, out, format),
                    Err(e) => (err_text(&format!("spawn {}: {}", exe.display(), e)), true),
                };
            }
            let out = match run_capped_supervised(cmd, self.timeout, SUBPROCESS_OUTPUT_CAP, Some(&rp)) {
                Ok(o) => o,
                Err(e) => return (err_text(&format!("spawn {}: {}", exe.display(), e)), true),
            };
            self.finish_run(a, &exe, &args, out, format)
        }
    }

    /// Audit a finished foreground run and render it in the requested format.
    fn finish_run(
        &self,
        a: &serde_json::Map<String, serde_json::Value>,
        exe: &Path,
        args: &[String],
        out: RunOut,
        format: &str,
    ) -> (String, bool) {
        let note = self.audit(a, exe, args, Some(&out), None);
        let limits = if self.policy.has_limits() { Some(&self.policy) } else { None };
        let body = if format == "json" {
            run_json(&out, note.as_deref(), limits)
        } else {
            let mut text = format_run(&out);
            if let Some(n) = note {
                text.push_str(&format!("\n[{}]", n));
            }
            text
        };
        (body, out.timed_out || out.code.unwrap_or(-1) != 0)
    }

    /// Run a program inside the AppContainer (Windows): no capabilities means
    /// no network, and the container only sees files granted to its SID.
    #[cfg(windows)]
    fn run_container(
        &mut self,
        exe: &Path,
        args: &[String],
        env: &[(std::ffi::OsString, std::ffi::OsString)],
        rp: &RunPolicy,
    ) -> io::Result<RunOut> {
        let sid = match self.container_sid {
            Some(s) => s,
            None => {
                let s = win_container::container_sid("aegis-mcp-sandbox")?;
                self.container_sid = Some(s);
                s
            }
        };
        win_container::grant(&rp.root, sid, true)?;
        win_container::grant(exe, sid, false)?;
        let caps = win_spawn::SecurityCapabilities {
            app_container_sid: sid,
            capabilities: std::ptr::null_mut(),
            capability_count: 0,
            reserved: 0,
        };
        let job = windows_job::Job::create(&rp.policy);
        /* The AppContainer environment must carry LOCALAPPDATA - CreateProcess
           fails with ERROR_ENVVAR_NOT_FOUND without it - and TEMP/TMP should
           point inside the container profile so writes stay in the sandbox. */
        let ac = win_container::folder_path(sid)?;
        let ac_temp = ac.join("Temp");
        let _ = std::fs::create_dir_all(&ac_temp);
        let mut env: Vec<(std::ffi::OsString, std::ffi::OsString)> = env.to_vec();
        for (k, v) in [
            ("LOCALAPPDATA", ac.as_os_str()),
            ("TEMP", ac_temp.as_os_str()),
            ("TMP", ac_temp.as_os_str()),
        ] {
            env.retain(|(n, _)| !n.to_string_lossy().eq_ignore_ascii_case(k));
            env.push((std::ffi::OsString::from(k), v.to_os_string()));
        }
        let cwd = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut child = win_spawn::spawn(&win_spawn::Spec {
            exe,
            args,
            cwd: &cwd,
            env: &env,
            container: Some(&caps),
            job: job.as_ref().map(|j| j.raw()),
        })?;
        let stdout = child.take_stdout().ok_or_else(|| io::Error::other("no stdout pipe"))?;
        let stderr = child.take_stderr().ok_or_else(|| io::Error::other("no stderr pipe"))?;
        let h_out = std::thread::spawn(move || read_capped(stdout, SUBPROCESS_OUTPUT_CAP));
        let h_err = std::thread::spawn(move || read_capped(stderr, SUBPROCESS_OUTPUT_CAP));
        let start = Instant::now();
        let mut timed_out = false;
        let code = loop {
            match child.try_wait()? {
                Some(c) => break c,
                None => {
                    if start.elapsed() >= self.timeout {
                        let _ = child.kill();
                        timed_out = true;
                        break child.wait().unwrap_or(1);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        let (out, out_trunc) = h_out.join().unwrap_or_default();
        let (err, err_trunc) = h_err.join().unwrap_or_default();
        Ok(RunOut {
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
            code: Some(code as i32),
            timed_out,
            truncated: out_trunc || err_trunc,
            duration: start.elapsed(),
        })
    }

    fn sessions_list(&self) -> (String, bool) {
        let list: Vec<String> = self.sessions.keys().cloned().collect();
        (serde_json::json!({ "sessions": list }).to_string(), false)
    }

    /// Roots a `chunk_source` read may fall under: the server's working
    /// directory and every session's declared workspace. Anything canonical
    /// outside these is refused (arbitrary-file-read containment).
    fn allowed_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = Vec::new();
        // A host can pin the boundary explicitly; otherwise the server's
        // working directory is the default root.
        if let Some(pin) = std::env::var_os("AEGIS_MCP_ROOT") {
            if let Ok(c) = std::fs::canonicalize(pin) {
                roots.push(c);
            }
        } else if let Ok(cwd) = std::env::current_dir() {
            if let Ok(c) = std::fs::canonicalize(cwd) {
                roots.push(c);
            }
        }
        for s in self.sessions.values() {
            if let Some(ws) = &s.workspace {
                if let Ok(c) = std::fs::canonicalize(ws) {
                    roots.push(c);
                }
            }
        }
        roots
    }

    fn path_allowed(&self, canonical: &Path) -> bool {
        self.allowed_roots().iter().any(|r| canonical.starts_with(r))
    }

    /// Containment check for a path that may not exist yet (a link output):
    /// canonicalize the parent and re-attach the file name. `Some(error)` when
    /// the path falls outside the allowed roots or cannot be resolved.
    fn confine_error(&self, path: &Path, what: &str) -> Option<String> {
        let resolved = match std::fs::canonicalize(path) {
            Ok(c) => Some(c),
            Err(_) => {
                let parent = match path.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                    _ => PathBuf::from("."),
                };
                std::fs::canonicalize(&parent)
                    .ok()
                    .and_then(|p| path.file_name().map(|n| p.join(n)))
            }
        };
        match resolved {
            Some(c) if self.path_allowed(&c) => None,
            _ => Some(format!(
                "{} outside the allowed roots (session workspace / server cwd): {}",
                what,
                path.display()
            )),
        }
    }

    /// Resolve a path argument against the session workspace when it is
    /// relative, so `link_object`/`run_object` accept the same relative names
    /// the agent used for `create_session`'s `emit_obj`. Pass the `session_id`
    /// to opt in; otherwise the path is used as-is (server cwd).
    fn resolve_path(
        &self,
        a: &serde_json::Map<String, serde_json::Value>,
        key: &str,
    ) -> Option<PathBuf> {
        let raw = a.get(key)?.as_str()?;
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            return Some(p);
        }
        if let Some(sid) = a.get("session_id").and_then(|v| v.as_str()) {
            if let Some(ws) = self.sessions.get(sid).and_then(|s| s.workspace.as_ref()) {
                return Some(ws.join(&p));
            }
        }
        Some(p)
    }

    /// Resolve a bare path string (already validated to exist) against the
    /// session workspace when relative — used for extra C FFI sources passed
    /// to `link_object`. Prefers the explicit `session_id`, else the first
    /// session that declares a workspace.
    fn resolve_path_str(&self, a: &serde_json::Map<String, serde_json::Value>, raw: &str) -> PathBuf {
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            return p;
        }
        let ws = if let Some(sid) = a.get("session_id").and_then(|v| v.as_str()) {
            self.sessions.get(sid).and_then(|s| s.workspace.as_ref())
        } else {
            self.sessions
                .values()
                .find(|s| s.workspace.is_some())
                .and_then(|s| s.workspace.as_ref())
        };
        if let Some(ws) = ws {
            return ws.join(&p);
        }
        p
    }
}

/// A stdlib module name must be a bare identifier so it cannot escape the
/// stdlib directory via path separators or `..`.
fn valid_module_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Seed-module names available under the stdlib directory (`*.aegis` stems).
fn list_stdlib_modules(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("aegis") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    out.push(stem.to_string());
                }
            }
        }
    }
    out.sort();
    out
}

/// Parse an integer argument that may arrive as a JSON number or a string.
fn arg_usize(v: Option<&serde_json::Value>) -> Option<usize> {
    match v? {
        serde_json::Value::Number(n) => n.as_u64().map(|x| x as usize),
        serde_json::Value::String(s) => s.trim().parse::<usize>().ok(),
        _ => None,
    }
}

/// Cap a resource body for a single read; when too large, append a pointer to
/// `read_corpus` so the client can page instead of hitting its output limit.
fn cap_text(mut s: String, cap: usize) -> String {
    if s.len() <= cap {
        return s;
    }
    let total = s.len();
    let mut end = cap;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push_str(&format!(
        "\n\n[truncated at {} of {} bytes; use the read_corpus tool with offset={} to read on]",
        end, total, end
    ));
    s
}

fn parse_items(src: &str) -> Result<Vec<ast::Item>, String> {
    let tokens = lexer::Lexer::new(src)
        .tokenize()
        .map_err(|e| format!("{}:{}: {}", e.line, e.col, e.message))?;
    let program = parser::Parser::new(tokens)
        .parse_program()
        .map_err(|e| format!("{}:{}: {}", e.line, e.col, e.message))?;
    Ok(program.items)
}

fn err_text(msg: &str) -> String {
    format!("error: {}", msg)
}

// ---------------------------------------------------------------------------
// spec resources (the language corpus served from disk)
// ---------------------------------------------------------------------------

struct Resources {
    docs: PathBuf,
    stdlib: PathBuf,
    llms: Option<PathBuf>,
    llms_full: Option<PathBuf>,
}

impl Resources {
    fn list(&self) -> Vec<serde_json::Value> {
        let mut out: Vec<serde_json::Value> = Vec::new();
        if let Ok(entries) = walk_files(&self.docs) {
            for p in entries {
                if p.to_string_lossy().ends_with(".md") {
                    out.push(resource("aegis://docs/", &self.docs, &p, "text/markdown"));
                }
            }
        }
        if let Ok(entries) = walk_files(&self.stdlib) {
            for p in entries {
                if p.to_string_lossy().ends_with(".aegis") {
                    out.push(resource("aegis://stdlib/", &self.stdlib, &p, "text/plain"));
                }
            }
        }
        if let Some(p) = &self.llms {
            out.push(serde_json::json!({
                "uri": "aegis://llms.txt",
                "name": "llms.txt",
                "mimeType": "text/plain",
                "description": "TOC index of the language corpus (docs + stdlib)."
            }));
            let _ = p;
        }
        if let Some(p) = &self.llms_full {
            out.push(serde_json::json!({
                "uri": "aegis://llms-full.txt",
                "name": "llms-full.txt",
                "mimeType": "text/plain",
                "description": "Entire language corpus concatenated (~65 KB): too large for one read, page it with the read_corpus tool, or read the per-page docs."
            }));
            let _ = p;
        }
        out
    }

    fn read(&self, uri: &str) -> Result<String, String> {
        let rest = uri.strip_prefix("aegis://").ok_or_else(|| format!("unsupported uri '{}'", uri))?;
        if rest == "llms.txt" {
            return self.read_file(&self.llms, "llms.txt");
        }
        if rest == "llms-full.txt" {
            return self.read_file(&self.llms_full, "llms-full.txt");
        }
        let (root, rel) = if let Some(r) = rest.strip_prefix("docs/") {
            (&self.docs, r)
        } else if let Some(r) = rest.strip_prefix("stdlib/") {
            (&self.stdlib, r)
        } else {
            return Err(format!("unknown resource '{}'", uri));
        };
        let joined = root.join(rel);
        let canonical =
            std::fs::canonicalize(&joined).map_err(|e| format!("read {}: {}", uri, e))?;
        let root_can = std::fs::canonicalize(root).map_err(|e| format!("root: {}", e))?;
        if !canonical.starts_with(&root_can) {
            return Err(format!("resource outside root: '{}'", uri));
        }
        std::fs::read_to_string(&canonical).map_err(|e| format!("read {}: {}", uri, e))
    }

    fn read_file(&self, opt: &Option<PathBuf>, name: &str) -> Result<String, String> {
        match opt {
            Some(p) => std::fs::read_to_string(p).map_err(|e| format!("read {}: {}", name, e)),
            None => Err(format!("{} not configured; pass --llms/--llms-full", name)),
        }
    }
}

fn resource(prefix: &str, root: &Path, file: &Path, mime: &str) -> serde_json::Value {
    let rel = file.strip_prefix(root).unwrap_or(file);
    let uri = format!("{}{}", prefix, rel.to_string_lossy().replace('\\', "/"));
    serde_json::json!({
        "uri": uri,
        "name": uri.trim_start_matches("aegis://"),
        "mimeType": mime,
        "description": format!("Aegis spec document: {}", uri),
    })
}

fn walk_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 over stdio (MCP framing: one JSON object per line)
// ---------------------------------------------------------------------------

struct Server {
    tools: Tools,
    resources: Resources,
}

impl Server {
    fn handle(&mut self, msg: &serde_json::Value) -> Option<serde_json::Value> {
        let method = msg.get("method")?.as_str()?.to_string();
        let id: serde_json::Value = msg
            .get("id")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Null);
        match self.dispatch(&method, msg) {
            Ok(result) => Some(json_rpc(&id, result, None)),
            Err((code, message)) => Some(json_rpc(&id, serde_json::Value::Null, Some((code, message)))),
        }
    }

    fn dispatch(
        &mut self,
        method: &str,
        msg: &serde_json::Value,
    ) -> Result<serde_json::Value, (i64, String)> {
        let params = msg.get("params").unwrap_or(&serde_json::Value::Null);
        match method {
            "initialize" => {
                let client_ver = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or(PROTOCOL_VERSION)
                    .to_string();
                /* A client that cannot render images may say so in a _meta
                   hint; text output (a data URI) is the fallback. */
                self.tools.client_images = params
                    .pointer("/capabilities/_meta/images")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                Ok(serde_json::json!({
                    "protocolVersion": client_ver,
                    "capabilities": { "tools": {}, "resources": {} },
                    "serverInfo": { "name": SERVER_NAME, "version": "0.1.0" }
                }))
            }
            "ping" => Ok(serde_json::json!({})),
            "tools/list" => {
                Ok(serde_json::json!({ "tools": tool_definitions() }))
            }
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or((-32602i64, "tools/call needs 'name'".to_string()))?
                    .to_string();
                let args = params
                    .get("arguments")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_default();
                let content;
                let is_error;
                if name == "read_workspace_image" {
                    let (data, mime, err) = self.tools.read_workspace_image(&args);
                    is_error = err;
                    if err {
                        content = serde_json::json!([{ "type": "text", "text": data }]);
                    } else {
                        /* image by default; text (a data URI) when the caller
                           asks for it or the client said it cannot show images */
                        let mut want = "image";
                        if !self.tools.client_images {
                            want = "text";
                        }
                        if let Some(f) = args.get("format").and_then(|v| v.as_str()) {
                            want = f;
                        }
                        if want == "text" {
                            content = serde_json::json!([{ "type": "text", "text": format!("data:{};base64,{}", mime, data) }]);
                        } else {
                            content = serde_json::json!([{ "type": "image", "data": data, "mimeType": mime }]);
                        }
                    }
                } else {
                    let (text, err) = if name == "read_corpus" {
                        self.read_corpus(&args)
                    } else {
                        self.tools.call(&name, &args)
                    };
                    is_error = err;
                    content = serde_json::json!([{ "type": "text", "text": text }]);
                }
                Ok(serde_json::json!({
                    "content": content,
                    "isError": is_error
                }))
            }
            "resources/list" => {
                Ok(serde_json::json!({ "resources": self.resources.list() }))
            }
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(|v| v.as_str())
                    .ok_or((-32602i64, "resources/read needs 'uri'".to_string()))?;
                let full = self.resources.read(uri).map_err(|e| (-32602, e))?;
                let text = cap_text(full, CORPUS_READ_CAP);
                Ok(serde_json::json!({
                    "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": text }]
                }))
            }
            "shutdown" => {
                Ok(serde_json::json!({}))
            }
            other => Err((-32601, format!("method not found: {}", other))),
        }
    }

    /// Return a byte range of a corpus resource so a large document (such as
    /// `aegis://llms-full.txt`, ~65 KB) can be paged one window at a time.
    fn read_corpus(&self, a: &serde_json::Map<String, serde_json::Value>) -> (String, bool) {
        let Some(uri) = a.get("uri").and_then(|v| v.as_str()) else {
            return (err_text("requires 'uri' (e.g. aegis://llms-full.txt)"), true);
        };
        let full = match self.resources.read(uri) {
            Ok(t) => t,
            Err(e) => return (err_text(&e), true),
        };
        let total = full.len();
        let mut offset = arg_usize(a.get("offset")).unwrap_or(0).min(total);
        while offset > 0 && !full.is_char_boundary(offset) {
            offset -= 1;
        }
        let length = arg_usize(a.get("length"))
            .unwrap_or(DEFAULT_CORPUS_CHUNK)
            .max(1);
        let mut end = (offset + length).min(total);
        while end < total && !full.is_char_boundary(end) {
            end += 1;
        }
        let chunk = full.get(offset..end).unwrap_or("");
        let header = if end < total {
            format!(
                "[corpus {} bytes {}..{} of {} | next_offset={}]\n",
                uri, offset, end, total, end
            )
        } else {
            format!("[corpus {} bytes {}..{} of {} | end]\n", uri, offset, end, total)
        };
        (format!("{}{}", header, chunk), false)
    }
}

fn json_rpc(id: &serde_json::Value, result: serde_json::Value, err: Option<(i64, String)>) -> serde_json::Value {
    match err {
        Some((code, message)) => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
        None => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        }),
    }
}

fn tool_definitions() -> Vec<serde_json::Value> {
    fn type_schema(ty: &str) -> serde_json::Value {
        if let Some(inner) = ty.strip_suffix("[]") {
            serde_json::json!({ "type": "array", "items": { "type": inner } })
        } else {
            serde_json::json!({ "type": ty })
        }
    }
    fn tool(name: &str, description: &str, props: &[(&str, &str)], required: &[&str]) -> serde_json::Value {
        let mut properties = serde_json::Map::new();
        for (k, ty) in props {
            let mut prop = serde_json::Map::new();
            if let Some(obj) = type_schema(ty).as_object() {
                for (key, value) in obj {
                    prop.insert(key.clone(), value.clone());
                }
            }
            prop.insert("description".into(), serde_json::json!((*k).replace('_', " ")));
            properties.insert((*k).into(), serde_json::Value::Object(prop));
        }
        serde_json::json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required
            }
        })
    }

    vec![
        tool(
            "create_session",
            "Open an isolated, live compile session. Stream top-level items into it and get per-item semantic feedback BEFORE full compilation. Optional `stdlib` preloads seed modules (a comma-separated list like \"mathstr,stack\", or \"all\"). Pass `reset: true` to discard any stale `.aegis/wal.log`/snapshot from a previous session in the workspace. Returned session_id is used by stream_source/eos/sync/rollback.",
            &[
                ("workspace", "string"),
                ("emit_obj", "string"),
                ("main", "string"),
                ("stdlib", "string"),
                ("target", "string"),
                ("reset", "boolean"),
            ],
            &[],
        ),
        tool(
            "stream_source",
            "Stream ONE top-level item of Aegis source (a struct, impl, state/case, module tag...) into a session. It must be exactly one item. Returns the live stream report: unresolved references appear as warnings and clear the moment their defining chunk arrives.",
            &[("session_id", "string"), ("source", "string")],
            &["session_id", "source"],
        ),
        tool(
            "stream_file",
            "Stream an ENTIRE .aegis source (possibly multiple top-level items) into a session. Parses all items and ingests them in order, returning a per-item report. Prefer this over stream_source for whole files; stream_source remains for single items. Pass `path` to read the file from disk instead of `source`.",
            &[("session_id", "string"), ("source", "string"), ("path", "string")],
            &["session_id"],
        ),
        tool(
            "chunk_source",
            "Split an entire .aegis source file into wire chunks (one JSON line per top-level item, same as `compiler --ast-json`). Returns the chunk lines so you can inspect or forward them item by item.",
            &[("path", "string")],
            &["path"],
        ),
        tool(
            "read_workspace_file",
            "Read a text file from the session workspace (or another allowed root) - the frame report, a golden file, an ASCII preview - with optional byte paging. Binary windows are rejected: read text artifacts.",
            &[("path", "string"), ("offset", "integer"), ("length", "integer")],
            &["path"],
        ),
        tool(
            "read_workspace_image",
            "Read an image file from the allowed roots and return it as an MCP image content block (base64 data + sniffed mime type) - e.g. a frame PNG written by a GUI run. `format: \"text\"` returns a data URI text block instead (for clients that cannot display images). Binary-safe, unlike read_workspace_file.",
            &[("path", "string"), ("format", "string")],
            &["path"],
        ),
        tool(
            "eos",
            "Close the stream of a session and run the full analysis. If the session still references undefined symbols the gate FAILS with ok:false and the session STAYS open so you can stream the fix and call eos again. On success it returns ok:true with an artifact path (emit_obj) or a compile error report.",
            &[("session_id", "string")],
            &["session_id"],
        ),
        tool(
            "sync",
            "Freeze the session to <workspace>/.aegis/snapshot.json so a dropped connection does not lose state.",
            &[("session_id", "string")],
            &["session_id"],
        ),
        tool(
            "rollback",
            "Restore a session from its last sync snapshot (undoes everything streamed since).",
            &[("session_id", "string")],
            &["session_id"],
        ),
        tool(
            "link_object",
            "Link a compiled object into an executable: `compiler <object> [extra C sources] --emit-exe <exe>`. Needs AEGIS_CC/AEGIS_RUNTIME in the server environment. The object must have been emitted with a session entry point (--main S::m at create_session). Optional `sources` is an array of .c file paths (FFI helpers) compiled by clang alongside the object and the runtime; relative paths resolve against the session workspace. Optional `target` selects the triple (overrides env/host).",
            &[("object", "string"), ("exe", "string"), ("sources", "string[]"), ("target", "string")],
            &["object", "exe"],
        ),
        tool(
            "link_dylib",
            "Link a compiled object into a shared library: `compiler <object> [extra C sources] --emit-dylib <dylib>`. Used for hot-swap modules. Needs AEGIS_CC/AEGIS_RUNTIME. Optional `sources` and `target` as in link_object.",
            &[("object", "string"), ("dylib", "string"), ("sources", "string[]"), ("target", "string")],
            &["object", "dylib"],
        ),
        tool(
            "run_object",
            "Run a linked executable and capture its output. `args` is an optional space-separated argument string; stdin is closed (a program that reads a line sees EOF). Returns stdout+stderr followed by an `exit N` line. `format: \"json\"` returns `{stdout, stderr, exit, timed_out, truncated, duration_ms}` instead. By default the child gets a minimal environment (no server secrets); `env` adds newline-separated `K=V` pairs and `inherit_env: true` restores full inheritance. Every run is appended to `<workspace>/.aegis/audit.log`. Set `background: true` to spawn it without waiting (returns a pid) for long-running apps.",
            &[("exe", "string"), ("args", "string"), ("background", "boolean"), ("format", "string"), ("env", "string"), ("inherit_env", "boolean")],
            &["exe"],
        ),
        tool(
            "read_corpus",
            "Read a byte window of a corpus resource (`aegis://...`) so large documents can be paged. Returns a header line with the total size and `next_offset`, then the text. Pass `offset` to continue.",
            &[("uri", "string"), ("offset", "integer"), ("length", "integer")],
            &["uri"],
        ),
        tool(
            "kill_object",
            "Kill a background process started by `run_object` (`background: true`). Returns its pid and exit code; a pid that is not tracked is an error.",
            &[("pid", "integer")],
            &["pid"],
        ),
        tool(
            "list_processes",
            "List the background processes started by `run_object` (pid, session, exe, started_ms).",
            &[],
            &[],
        ),
        tool(
            "sandbox_status",
            "Report the active execution policy and what this platform actually enforces (limits, tree kill, network/filesystem isolation). A policy request that is not enforceable makes runs fail closed.",
            &[],
            &[],
        ),
        tool(
            "close_session",
            "Drop a session and free its state.",
            &[("session_id", "string")],
            &["session_id"],
        ),
    ]
}

/// Resolve a corpus path next to the running binary so an installed layout
/// (`<root>/bin/aegis-mcp.exe` + `<root>/docs/src`, `<root>/stdlib`, ...) works
/// without flags. Falls back to CWD-relative paths so the repo build keeps
/// working when run from the repo root.
fn neighbor_rel(exe: &Option<PathBuf>, rel: &str) -> Option<PathBuf> {
    let dir = exe.as_ref()?.parent()?;
    for root in [dir.parent()?, dir] {
        let cand = root.join(rel);
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

fn main() {
    let exe_current = std::env::current_exe().ok();
    let mut docs = neighbor_rel(&exe_current, "docs/src").unwrap_or_else(|| PathBuf::from("docs/src"));
    let mut stdlib = neighbor_rel(&exe_current, "stdlib").unwrap_or_else(|| PathBuf::from("stdlib"));
    let mut llms: Option<PathBuf> = neighbor_rel(&exe_current, "llms.txt")
        .or_else(|| Some(PathBuf::from("llms.txt")));
    let mut llms_full: Option<PathBuf> = neighbor_rel(&exe_current, "llms-full.txt")
        .or_else(|| Some(PathBuf::from("llms-full.txt")));
    let mut compiler_exe: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut next = || args.next();
        match arg.as_str() {
            "--docs" => docs = PathBuf::from(next().unwrap_or_else(|| {
                eprintln!("aegis-mcp: --docs needs a directory");
                process::exit(2);
            })),
            "--stdlib" => stdlib = PathBuf::from(next().unwrap_or_else(|| {
                eprintln!("aegis-mcp: --stdlib needs a directory");
                process::exit(2);
            })),
            "--llms" => llms = Some(PathBuf::from(next().unwrap_or_else(|| {
                eprintln!("aegis-mcp: --llms needs a path");
                process::exit(2);
            }))),
            "--llms-full" => llms_full = Some(PathBuf::from(next().unwrap_or_else(|| {
                eprintln!("aegis-mcp: --llms-full needs a path");
                process::exit(2);
            }))),
            "--compiler" => {
                compiler_exe = Some(PathBuf::from(next().unwrap_or_else(|| {
                    eprintln!("aegis-mcp: --compiler needs a path");
                    process::exit(2);
                })))
            }
            "-h" | "--help" => {
                println!("Usage: aegis-mcp [--docs DIR] [--stdlib DIR] [--llms PATH] [--llms-full PATH] [--compiler EXE]");
                println!("MCP stdio server for the Aegis streaming compiler (JSON-RPC 2.0, one JSON object per line).");
                return;
            }
            other => {
                eprintln!("aegis-mcp: unknown option: {}", other);
                process::exit(2);
            }
        }
    }

    let compiler_exe = compiler_exe.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .map(|p| p.with_file_name(if cfg!(windows) { "compiler.exe" } else { "compiler" }))
            .unwrap_or_else(|| PathBuf::from("compiler"))
    });

    // Execution policy: AEGIS_MCP_POLICY is inline JSON or a file path. A
    // malformed policy is fatal - it must never silently mean "no limits".
    let policy = match std::env::var("AEGIS_MCP_POLICY") {
        Ok(spec) if !spec.trim().is_empty() => {
            let text = if spec.trim_start().starts_with('{') {
                spec
            } else {
                match std::fs::read_to_string(&spec) {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("aegis-mcp: policy {}: {}", spec, e);
                        std::process::exit(2);
                    }
                }
            };
            match Policy::parse(&text) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("aegis-mcp: {}", e);
                    std::process::exit(2);
                }
            }
        }
        _ => Policy::default(),
    };

    let mut server = Server {
        tools: Tools {
            sessions: HashMap::new(),
            next_id: 1,
            compiler_exe,
            stdlib_dir: stdlib.clone(),
            max_sessions: env_usize("AEGIS_MCP_MAX_SESSIONS", DEFAULT_MAX_SESSIONS),
            timeout: Duration::from_secs(env_u64("AEGIS_MCP_TIMEOUT_SECS", DEFAULT_SUBPROCESS_TIMEOUT_SECS)),
            policy,
            children: HashMap::new(),
            #[cfg(windows)]
            container_sid: None,
            client_images: true,
        },
        resources: Resources {
            docs,
            stdlib,
            llms,
            llms_full,
        },
    };

    // Contain panics from the in-process lexer/parser/semantic/codegen so a
    // hostile input can at worst fail one request, not kill the server.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("aegis-mcp: contained panic in tool handler");
        default_hook(info);
    }));

    let max_line = env_usize("AEGIS_MCP_MAX_LINE", DEFAULT_MAX_LINE);
    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();

    loop {
        let line = match read_capped_line(&mut reader, max_line) {
            Ok(ReadLine::Eof) => break,
            Ok(ReadLine::Line(l)) => l,
            Ok(ReadLine::TooLong) => {
                let reply = json_rpc(
                    &serde_json::Value::Null,
                    serde_json::Value::Null,
                    Some((-32700, format!("request line exceeds {} bytes", max_line))),
                );
                let _ = writeln!(out, "{}", reply);
                let _ = out.flush();
                continue;
            }
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let msg: serde_json::Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if msg.get("method").is_none() {
            // responses to requests we never sent; ignore
            continue;
        }
        if let Some(method) = msg.get("method").and_then(|m| m.as_str()) {
            if method == "exit" {
                break;
            }
            if msg.get("id").is_none() {
                // notification: no reply expected
                continue;
            }
        }
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| server.handle(&msg)));
        let reply = match reply {
            Ok(r) => r,
            Err(_) => {
                let id = msg.get("id").cloned().unwrap_or(serde_json::Value::Null);
                Some(json_rpc(
                    &id,
                    serde_json::Value::Null,
                    Some((-32603, "internal error: tool handler panicked".to_string())),
                ))
            }
        };
        if let Some(reply) = reply {
            if let Err(e) = writeln!(out, "{}", reply) {
                eprintln!("aegis-mcp: write: {}", e);
                break;
            }
            let _ = out.flush();
        }
    }

    // Do not leave background children running after the server is gone.
    for (_, mut c) in server.tools.children.drain() {
        c.guard.kill_tree(&mut c.child);
        let _ = c.child.wait();
    }
}
#[cfg(all(test, windows))]
mod win_spawn_tests {
    use super::win_spawn;
    use std::io::Read;

    #[test]
    fn spawns_captures_and_waits() {
        let exe = std::path::PathBuf::from(std::env::var("COMSPEC").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string()));
        let args = vec!["/c".to_string(), "echo hello-from-win-spawn".to_string()];
        let cwd = std::env::temp_dir();
        let env = vec![
            (std::ffi::OsString::from("SystemRoot"), std::ffi::OsString::from("C:\\Windows")),
            (std::ffi::OsString::from("PATH"), std::ffi::OsString::from("C:\\Windows\\System32")),
        ];
        let spec = win_spawn::Spec { exe: &exe, args: &args, cwd: &cwd, env: &env, container: None, job: None };
        let mut child = win_spawn::spawn(&spec).expect("spawn");
        let pid = child.pid;
        assert!(pid > 0);
        let code = child.wait().expect("wait");
        assert_eq!(code, 0);
        let mut out = String::new();
        child.take_stdout().unwrap().read_to_string(&mut out).expect("read stdout");
        assert!(out.contains("hello-from-win-spawn"), "stdout: {}", out);
    }

    #[test]
    fn spawns_in_container() {
        use std::ffi::OsString;
        let sid = super::win_container::container_sid("aegis-mcp-sandbox-test").expect("sid");
        let caps = win_spawn::SecurityCapabilities {
            app_container_sid: sid,
            capabilities: std::ptr::null_mut(),
            capability_count: 0,
            reserved: 0,
        };
        let exe = std::path::PathBuf::from(std::env::var("COMSPEC").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string()));
        let args = vec!["/c".to_string(), "echo in-container".to_string()];
        let cwd = std::env::temp_dir();
        let mut env: Vec<(OsString, OsString)> = Vec::new();
        for k in ["SystemRoot", "windir", "PATH", "PATHEXT", "TEMP", "TMP", "ComSpec", "LOCALAPPDATA"] {
            if let Some(v) = std::env::var_os(k) {
                env.push((OsString::from(k), v));
            }
        }
        let spec = win_spawn::Spec { exe: &exe, args: &args, cwd: &cwd, env: &env, container: Some(&caps), job: None };
        let result = win_spawn::spawn(&spec);
        super::win_container::free_sid(sid);
        let mut child = result.expect("spawn in container");
        let code = child.wait().expect("wait");
        let mut out = String::new();
        child.take_stdout().unwrap().read_to_string(&mut out).expect("read");
        assert_eq!(code, 0, "stdout: {}", out);
        assert!(out.contains("in-container"), "stdout: {}", out);
    }
}
