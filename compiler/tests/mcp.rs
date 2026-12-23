//! S7: `aegis-mcp`, the Model Context Protocol (stdio) server for the streaming
//! compiler, exercised over a real JSON-RPC 2.0 / one-JSON-object-per-line
//! connection to the actual bin.
//!
//! - initialize / ping / tools/list / resources/list+read surface,
//! - the live repair loop over MCP tools: source chunk -> live warning -> EoS
//!   gate fails but the session stays open -> fix chunk clears it -> EoS emits
//!   a linkable object,
//! - sync/rollback persist and restore a session snapshot,
//! - link_object turns the emitted object into an executable,
//! - spec resources read from disk and reject path traversal.

use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn temp_dir(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-mcp-{}-{}-{}", name, std::process::id(), nanos));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}

impl Mcp {
    fn spawn(workspace: &std::path::Path, compiler: &str) -> Mcp {
        Mcp::spawn_env(workspace, compiler, &[])
    }

    fn spawn_env(workspace: &std::path::Path, compiler: &str, envs: &[(&str, &str)]) -> Mcp {
        let docs = workspace.join("docs");
        let stdlib = workspace.join("stdlib");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&stdlib).unwrap();
        std::fs::write(docs.join("spec.md"), "# The Aegis Spec\n\nThis is the draft.\n").unwrap();
        std::fs::write(stdlib.join("math.aegis"), "struct Math { mut n: Int }\n").unwrap();
        std::fs::write(workspace.join("llms.txt"), "llms index\n").unwrap();
        std::fs::write(workspace.join("llms-full.txt"), "llms full corpus\n").unwrap();

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aegis-mcp"));
        cmd.arg("--docs")
            .arg(&docs)
            .arg("--stdlib")
            .arg(&stdlib)
            .arg("--llms")
            .arg(workspace.join("llms.txt"))
            .arg("--llms-full")
            .arg(workspace.join("llms-full.txt"))
            .arg("--compiler")
            .arg(compiler)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn aegis-mcp");
        let stdin = child.stdin.take().expect("mcp stdin");
        let stdout = child.stdout.take().expect("mcp stdout");
        Mcp {
            child,
            stdin,
            out: BufReader::new(stdout),
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{}", line).expect("write to mcp");
        self.stdin.flush().expect("flush stdin");
    }

    fn recv(&mut self) -> String {
        let mut line = String::new();
        let n = self.out.read_line(&mut line).expect("read from mcp");
        assert!(n > 0, "mcp closed the pipe");
        line
    }

    fn req(&mut self, id: u64, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        let line = self.recv();
        let v: serde_json::Value = serde_json::from_str(&line).expect("response must be JSON");
        assert_eq!(v["id"], json!(id), "response id must echo request: {}", line);
        v
    }

    fn notify(&mut self, method: &str, params: serde_json::Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    fn tool(&mut self, id: u64, name: &str, args: serde_json::Value) -> (String, bool) {
        let r = self.req(id, "tools/call", json!({"name": name, "arguments": args}));
        let result = &r["result"];
        let text = result["content"][0]["text"].as_str().expect("tool text").to_string();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        (text, is_error)
    }

    fn shutdown(&mut self) {
        let _ = self.req(999, "shutdown", json!({}));
        self.notify("exit", json!({}));
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

const DRAFT_STRUCT: &str = "struct SumArgs { mut total: Int }";
const DRAFT_IMPL: &str = "impl SumArgs {\n  fn main(self) {\n    let mut s = SumArgs { total: 0 }\n    s.add(s.parse())\n  }\n  fn add(mut self, n: Int) { self.total = self.total + n }\n}";
const FIX_IMPL: &str = "impl SumArgs {\n  fn parse(self) -> Int { return 1 }\n}";

// ---------------------------------------------------------------------------
// protocol + spec-resource surface
// ---------------------------------------------------------------------------

#[test]
fn mcp_surface_tools_and_resources() {
    let ws = temp_dir("surface");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    let init = m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(init["result"]["serverInfo"]["name"], json!("aegis-mcp"), "{}", init);
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());
    m.notify("notifications/initialized", json!({}));

    let pong = m.req(2, "ping", json!({}));
    assert_eq!(pong["result"], json!({}), "{}", pong);

    let tools = m.req(3, "tools/list", json!({}));
    let names: Vec<String> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for want in ["create_session", "stream_source", "chunk_source", "eos", "sync", "rollback", "link_object", "run_object", "read_corpus", "close_session"] {
        assert!(names.contains(&want.to_string()), "tools must expose {}: {:?}", want, names);
    }
    let create = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "create_session")
        .expect("create_session tool");
    assert!(
        create["inputSchema"]["properties"].get("stdlib").is_some(),
        "create_session must advertise the stdlib preload parameter: {}",
        create
    );
    assert!(
        create["inputSchema"]["properties"].get("target").is_some(),
        "create_session must advertise the compilation target parameter: {}",
        create
    );

    // Every tool property must carry a valid JSON-Schema type keyword — never
    // a naively array-suffixed tag like "string[]" (the host provider rejects
    // the whole tool otherwise). Array params are "array" + "items".
    for t in tools["result"]["tools"].as_array().unwrap() {
        for (key, prop) in t["inputSchema"]["properties"].as_object().unwrap() {
            let ty = prop["type"].as_str().unwrap_or_else(|| {
                panic!(
                    "tool '{}' param '{}' must declare a JSON-Schema type, got {}",
                    t["name"], key, prop
                )
            });
            assert!(
                !ty.ends_with("[]"),
                "tool '{}' param '{}' must not use a 'string[]'-style type tag: {}",
                t["name"],
                key,
                prop
            );
            if ty == "array" {
                assert_eq!(
                    prop["items"]["type"],
                    json!("string"),
                    "tool '{}' param '{}' array items must be typed: {}",
                    t["name"],
                    key,
                    prop
                );
            }
        }
    }
    let link = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "link_object")
        .expect("link_object tool");
    assert_eq!(
        link["inputSchema"]["properties"]["sources"]["type"],
        json!("array"),
        "link_object sources must be an array schema: {}",
        link
    );
    assert!(
        link["inputSchema"]["properties"].get("target").is_some(),
        "link_object must advertise the compilation target parameter: {}",
        link
    );

    let res = m.req(4, "resources/list", json!({}));
    let uris: Vec<String> = res["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap().to_string())
        .collect();
    for want in ["aegis://docs/spec.md", "aegis://stdlib/math.aegis", "aegis://llms.txt", "aegis://llms-full.txt"] {
        assert!(uris.contains(&want.to_string()), "resources must expose {}: {:?}", want, uris);
    }

    let doc = m.req(5, "resources/read", json!({"uri": "aegis://docs/spec.md"}));
    let text = doc["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(text.contains("draft"), "{}", text);

    let bad = m.req(6, "resources/read", json!({"uri": "aegis://docs/../stdlib/math.aegis"}));
    assert!(bad["error"].is_object(), "path traversal must be rejected: {}", bad);

    let (corpus, is_err) = m.tool(7, "read_corpus", json!({"uri": "aegis://llms-full.txt"}));
    assert!(!is_err, "{}", corpus);
    assert!(corpus.contains("aegis://llms-full.txt"), "{}", corpus);
    assert!(corpus.contains("| end]"), "small corpus reads fully: {}", corpus);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// live repair loop over tools, sync/rollback, link
// ---------------------------------------------------------------------------

#[test]
fn mcp_repair_loop_sync_and_link() {
    let ws = temp_dir("loop");
    let obj = ws.join("app.o");
    let exe = ws.join("app.exe");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": obj.to_str().unwrap(),
            "main": "SumArgs::main"
        }
    }));
    let sid = created["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(sid.contains("\"session_id\":\"mcp-1\""), "first session is mcp-1: {}", sid);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_STRUCT}));
    assert!(!err, "struct adds no refs: {}", r);
    assert!(r.contains("\"items\": 1"), "{}", r);

    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_IMPL}));
    assert!(!err, "{}", r);
    assert!(r.contains("\"severity\": \"warning\""), "live warning: {}", r);
    assert!(r.contains("not yet defined"), "{}", r);
    assert!(r.contains("\"items\": 2"), "{}", r);

    let (r, err) = m.tool(5, "sync", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"verb\":\"sync\""), "{}", r);
    assert!(ws.join(".aegis").join("snapshot.json").exists(), "snapshot written");

    let (r, err) = m.tool(6, "stream_source", json!({"session_id": "mcp-1", "source": "struct Trash { }"}));
    assert!(!err && r.contains("\"items\": 3"), "trash item lands: {}", r);

    let (r, err) = m.tool(7, "rollback", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"items\":\"2\""), "rollback restores the snapshot: {}", r);

    let (r, err) = m.tool(8, "eos", json!({"session_id": "mcp-1"}));
    assert!(err, "gate must fail on the unresolved ref: {}", r);
    assert!(r.contains("\"ok\": false"), "{}", r);
    assert!(r.contains("unresolved method"), "{}", r);

    let (r, err) = m.tool(9, "stream_source", json!({"session_id": "mcp-1", "source": FIX_IMPL}));
    assert!(!err, "{}", r);
    assert!(!r.contains("unresolved"), "fix clears the warning: {}", r);

    let (r, err) = m.tool(10, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err, "clean EoS: {}", r);
    assert!(r.contains("\"ok\": true"), "{}", r);
    assert!(r.contains("\"phase\": \"done\""), "{}", r);
    assert!(r.contains("\"artifact\":"), "{}", r);
    assert!(obj.exists(), "object emitted after clean EoS");

    // chunk_source splits a source file on disk into wire chunks
    let split = ws.join("split.aegis");
    std::fs::write(&split, format!("{}\n{}", DRAFT_STRUCT, FIX_IMPL)).unwrap();
    let (r, err) = m.tool(11, "chunk_source", json!({"path": split.to_str().unwrap()}));
    assert!(!err && !r.is_empty(), "{}", r);
    assert_eq!(r.lines().count(), 2, "one chunk per top-level item: {}", r);
    assert!(r.starts_with("{\"schema\":") && r.contains("\"item\":"), "{}", r);

    if std::env::var("AEGIS_CC").is_ok() && std::env::var("AEGIS_RUNTIME").is_ok() {
        let (r, err) = m.tool(12, "link_object", json!({
            "object": obj.to_str().unwrap(),
            "exe": exe.to_str().unwrap()
        }));
        assert!(!err, "link must succeed: {}", r);
        assert!(exe.exists(), "executable must exist after link_object");
        assert!(r.contains("exit 0"), "{}", r);
    }

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// full cycle: stream -> eos -> link -> run, all through MCP tools
// ---------------------------------------------------------------------------

#[test]
fn mcp_full_cycle_streams_links_and_runs() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("full");
    let obj = ws.join("app.o");
    let exe = ws.join("app.exe");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { println(\"mcp run ok\") } }"
    }));
    assert!(!err, "{}", r);

    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "clean EoS: {}", r);
    assert!(obj.exists(), "object emitted after EoS");

    // Relative object/exe names resolve against the session workspace.
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link must succeed: {}", r);
    assert!(exe.exists(), "executable linked");

    // Relative run with no session_id: resolves against the server's cwd (the
    // workspace), which is how an agent host spawns the server.
    let (r, err) = m.tool(7, "run_object", json!({"exe": "app.exe"}));
    assert!(!err, "run must exit 0: {}", r);
    assert!(r.contains("mcp run ok"), "program output is captured: {}", r);
    assert!(r.contains("exit 0"), "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// X-track: a session's target threads through eos codegen and link_object, so
// the emitted object and executable are built for the requested triple.
// ---------------------------------------------------------------------------

#[test]
fn mcp_session_target_threads_to_codegen_and_link() {
    if std::env::var("AEGIS_CC").is_err() {
        eprintln!("skipping: set AEGIS_CC to exercise target-aware link");
        return;
    }
    let target = if cfg!(target_os = "windows") {
        "x86_64-pc-windows-msvc"
    } else {
        "x86_64-unknown-linux-gnu"
    };
    let ws = temp_dir("target");
    let obj = ws.join("app.o");
    let exe = ws.join("app.exe");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::main",
            "target": target
        }
    }));
    let text = created["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("mcp-1"), "{}", text);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { println(\"mcp target ok\") } }"
    }));
    assert!(!err, "{}", r);

    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "clean EoS: {}", r);
    assert!(r.contains("\"phase\": \"done\""), "{}", r);
    assert!(obj.exists(), "object emitted after EoS");

    let (r, err) = m.tool(6, "link_object", json!({
        "session_id": "mcp-1",
        "object": "app.o",
        "exe": "app.exe",
        "target": target
    }));
    assert!(!err, "link must succeed: {}", r);
    assert!(exe.exists(), "executable linked for the target");

    let (r, err) = m.tool(7, "run_object", json!({"exe": "app.exe"}));
    assert!(!err && r.contains("mcp target ok"), "target program runs: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// S10: project WAL — a fresh session on the same workspace replays the previous
// session's chunks, so an existing program is live immediately (quick load).
// ---------------------------------------------------------------------------

#[test]
fn mcp_wal_reopen_replays_prior_session_chunks_and_takes_deltas() {
    let ws = temp_dir("wal");
    let obj = ws.join("app.o");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    // Session 1 streams an existing program, then is closed without eos.
    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "SumArgs::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_STRUCT}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_IMPL}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "stream_source", json!({"session_id": "mcp-1", "source": FIX_IMPL}));
    assert!(!err, "{}", r);
    assert!(ws.join(".aegis").join("wal.log").exists(), "project WAL written on stream");

    // Close session 1; the WAL should have the 3 chunks.
    let (r, err) = m.tool(6, "close_session", json!({"session_id": "mcp-1"}));
    assert!(!err, "{}", r);

    // Session 2 on the same workspace: quick-load replays the 3 prior chunks,
    // so the program is complete without re-streaming it.
    let created = m.req(7, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "SumArgs::main"
        }
    }));
    let text = created["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("mcp-2"), "second session is mcp-2: {}", text);
    assert!(text.contains("reopened from wal (3 items)"), "WAL replay reported: {}", text);

    // The replay seeded real state: eos passes with no fresh streaming.
    let (r, err) = m.tool(8, "eos", json!({"session_id": "mcp-2"}));
    assert!(!err, "clean EoS on a reopened session: {}", r);
    assert!(r.contains("\"ok\": true"), "{}", r);
    assert!(obj.exists(), "object emitted from the replayed program");

    // And a delta still lands with the WAL appending the new chunk.
    let (r, err) = m.tool(9, "stream_source", json!({"session_id": "mcp-2", "source": "struct Trash { }"}));
    assert!(!err && r.contains("\"items\": 4"), "delta lands: {}", r);
    let (r, err) = m.tool(10, "sync", json!({"session_id": "mcp-2"}));
    assert!(!err, "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn mcp_wal_rollback_compacts_the_log() {
    let ws = temp_dir("walrb");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "SumArgs::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    // A complete program is streamed, then a snapshot is taken at 2 items.
    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_STRUCT}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": DRAFT_IMPL}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "sync", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"verb\":\"sync\""), "{}", r);

    // A third chunk lands and is rolled back.
    let (r, err) = m.tool(6, "stream_source", json!({"session_id": "mcp-1", "source": "struct Trash { }"}));
    assert!(!err && r.contains("\"items\": 3"), "{}", r);
    let (r, err) = m.tool(7, "rollback", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"items\":\"2\""), "{}", r);
    assert!(r.contains("\"wal\":\"wal compacted\""), "rollback compacts the WAL: {}", r);

    let (r, err) = m.tool(8, "close_session", json!({"session_id": "mcp-1"}));
    assert!(!err, "{}", r);

    // Reopen: the rolled-back chunk must NOT come back.
    let created = m.req(9, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "SumArgs::main"
        }
    }));
    let text = created["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("reopened from wal (2 items)"), "compacted WAL replays 2 items: {}", text);
    assert!(!text.contains("Trash"), "rolled-back chunk absent: {}", text);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// generics resolve through the streaming EoS path (monomorphize parity)
// ---------------------------------------------------------------------------

#[test]
fn mcp_streaming_eos_monomorphizes_generics() {
    let ws = temp_dir("gen");
    let obj = ws.join("gen.o");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "gen.o",
            "main": "App::run"
        }
    }));
    let _ = &obj;
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "struct Box[T] {\n    value: T,\n}"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl Box[T] {\n    fn get(self) -> T {\n        return self.value\n    }\n}"
    }));
    assert!(!err, "{}", r);

    let (r, err) = m.tool(5, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "struct App { }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(6, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App {\n    fn run(self) -> Int {\n        let b = Box[Int] { value: 42 }\n        return b.get()\n    }\n}"
    }));
    assert!(!err, "{}", r);

    let (r, err) = m.tool(7, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "generic EoS must pass: {}", r);
    assert!(obj.exists(), "object emitted after generic EoS");

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// link_object accepts extra C FFI sources
// ---------------------------------------------------------------------------

#[test]
fn mcp_link_object_accepts_c_sources() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link");
        return;
    }
    let ws = temp_dir("ffi");
    let exe = ws.join("app.exe");
    let c = ws.join("helper.c");
    std::fs::write(&c, "#include <stdint.h>\nint64_t helper_double(int64_t x) { return x * 2; }\n").unwrap();
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::run"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "extern \"C\" fn helper_double(x: Int) -> Int"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "struct App { }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App {\n    fn run(self) -> Int {\n        let v = helper_double(21)\n        println(\"ffi \" + str(v))\n        return 0\n    }\n}"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(6, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "{}", r);

    // Link with the extra C source; without it the symbol is undefined.
    let (r, err) = m.tool(7, "link_object", json!({
        "session_id": "mcp-1",
        "object": "app.o",
        "exe": "app.exe",
        "sources": ["helper.c"]
    }));
    assert!(!err, "link with C source must succeed: {}\nhelper at {}", r, c.display());
    assert!(exe.exists(), "executable linked");

    let (r, err) = m.tool(8, "run_object", json!({"exe": "app.exe"}));
    assert!(!err, "{}", r);
    assert!(r.contains("ffi 42"), "FFI helper result correct: {}", r);
    assert!(r.contains("exit 0"), "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// link_object rejects a malformed `sources` shape instead of silently
// dropping it (a `{"item": ...}` object used to slip through, leaving the
// symbol undefined at link time)
// ---------------------------------------------------------------------------

#[test]
fn mcp_link_object_rejects_malformed_sources() {
    let ws = temp_dir("m3");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (r, err) = m.tool(2, "link_object", json!({
        "session_id": "mcp-1",
        "object": "app.o",
        "exe": "app.exe",
        "sources": {"item": "helper.c"}
    }));
    assert!(err, "object-shaped sources must be rejected: {}", r);
    assert!(r.contains("sources must be"), "diagnostic must explain the shape: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// S8: session continuity — eos is non-terminal, agent can stream more after
// ---------------------------------------------------------------------------

#[test]
fn mcp_eos_is_non_terminal_session_stays_live() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("s8");
    let obj = ws.join("app.o");
    let exe = ws.join("app.exe");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    // Stream initial chunks (A + B): the session's entry (App::main) is in.
    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn greet(self) { println(\"hello\") } fn main(self) { self.greet() } }"
    }));
    assert!(!err, "{}", r);

    // First eos: succeeds, session stays live.
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "first EoS must succeed: {}", r);
    assert!(obj.exists(), "object emitted after first EoS");

    // Stream a new chunk (C) after a successful compile: session stays live.
    let (r, err) = m.tool(6, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn farewell(self) { println(\"bye\") } }"
    }));
    assert!(!err, "session stays live after EoS: {}", r);

    // Second eos: succeeds, object includes all three chunks.
    let (r, err) = m.tool(7, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "second EoS must succeed: {}", r);

    // Link and run: verify the program prints "hello" from the first chunk.
    let (r, err) = m.tool(8, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link must succeed: {}", r);
    assert!(exe.exists(), "executable linked");

    let (r, err) = m.tool(9, "run_object", json!({"exe": "app.exe"}));
    assert!(!err, "run must exit 0: {}", r);
    assert!(r.contains("hello"), "program output includes first chunk's method: {}", r);
    assert!(r.contains("exit 0"), "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// corpus paging + stdlib preload
// ---------------------------------------------------------------------------

#[test]
fn mcp_pages_corpus_and_preloads_stdlib() {
    let ws = temp_dir("page");
    let mut m = Mcp::spawn(&ws, compiler_exe());
    // Enlarge the served corpus so paging is actually exercised.
    let big: String = (0..2000).map(|i| format!("line {}\n", i)).collect();
    std::fs::write(ws.join("llms-full.txt"), &big).unwrap();

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (page1, err) = m.tool(2, "read_corpus", json!({"uri": "aegis://llms-full.txt", "length": 8000}));
    assert!(!err, "{}", page1);
    assert!(page1.starts_with("[corpus aegis://llms-full.txt bytes 0..8000 of "), "{}", page1);
    assert!(page1.contains("next_offset=8000"), "{}", page1);

    let (page2, err) = m.tool(3, "read_corpus", json!({"uri": "aegis://llms-full.txt", "offset": 8000, "length": 8000}));
    assert!(!err && page2.contains("next_offset=16000"), "{}", page2);

    let (created, err) = m.tool(4, "create_session", json!({"workspace": ws.to_str().unwrap(), "stdlib": "all"}));
    assert!(!err, "{}", created);
    assert!(created.contains("preloaded stdlib"), "{}", created);
    assert!(created.contains("math"), "{}", created);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// hardening: chunk_source is confined to the workspace / server cwd
// ---------------------------------------------------------------------------

#[test]
fn mcp_chunk_source_confines_reads() {
    let ws = temp_dir("confine");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let inside = ws.join("ok.aegis");
    std::fs::write(&inside, "struct Ok { }\n").unwrap();
    let (r, err) = m.tool(2, "chunk_source", json!({"path": inside.to_str().unwrap()}));
    assert!(!err, "workspace file must be readable: {}", r);
    assert!(r.starts_with("{\"schema\":") && r.contains("\"item\":"), "{}", r);

    let secret = std::env::temp_dir().join(format!("aegis-secret-{}.aegis", std::process::id()));
    std::fs::write(&secret, "struct Secret { }\n").unwrap();
    let (r, err) = m.tool(3, "chunk_source", json!({"path": secret.to_str().unwrap()}));
    assert!(err, "a path outside the workspace must be refused: {}", r);
    assert!(r.contains("outside"), "diagnostic names the confinement: {}", r);
    let _ = std::fs::remove_file(&secret);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// hardening: an oversized request line is rejected without buffering it all
// ---------------------------------------------------------------------------

#[test]
fn mcp_rejects_oversized_request_line() {
    let ws = temp_dir("toolong");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_MAX_LINE", "256")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let pad = "x".repeat(2000);
    m.send(&format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}",
        pad
    ));
    let line = m.recv();
    let v: serde_json::Value = serde_json::from_str(&line).expect("error reply is JSON");
    assert_eq!(v["error"]["code"], json!(-32700), "oversized line rejected: {}", line);

    // The server survived and still answers a normal request.
    let pong = m.req(10, "ping", json!({}));
    assert_eq!(pong["result"], json!({}), "{}", pong);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// hardening: live sessions are capped so a client cannot exhaust memory
// ---------------------------------------------------------------------------

#[test]
fn mcp_enforces_session_cap() {
    let ws = temp_dir("cap");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_MAX_SESSIONS", "2")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (r, err) = m.tool(2, "create_session", json!({}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(3, "create_session", json!({}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "create_session", json!({}));
    assert!(err, "third session must be refused: {}", r);
    assert!(r.contains("session limit"), "{}", r);

    // Closing a session frees a slot.
    let (r, err) = m.tool(5, "close_session", json!({"session_id": "mcp-1"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(6, "create_session", json!({}));
    assert!(!err, "slot must free after close: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// hardening: a stdlib name cannot escape the stdlib directory
// ---------------------------------------------------------------------------

#[test]
fn mcp_rejects_traversal_in_stdlib_names() {
    let ws = temp_dir("stdname");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (r, err) = m.tool(2, "create_session", json!({
        "workspace": ws.to_str().unwrap(),
        "stdlib": "..\\..\\secret"
    }));
    assert!(!err, "create still succeeds: {}", r);
    assert!(r.contains("invalid name"), "traversal name must be refused: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// hardening: a non-terminating program is killed at the timeout and its output
// is capped, so run_object cannot wedge the server or exhaust memory
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_times_out_and_caps_output() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("hang");
    let obj = ws.join("app.o");
    let exe = ws.join("app.exe");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_TIMEOUT_SECS", "2")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { loop { println(\"spin\") } } }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "{}", r);
    let _ = &obj;
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);
    assert!(exe.exists(), "executable linked");

    let started = std::time::Instant::now();
    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(err, "a non-terminating program must be reported as an error: {}", r);
    assert!(r.contains("timed out"), "timeout is named: {}", r);
    assert!(started.elapsed() < std::time::Duration::from_secs(30), "must not hang the server");

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// run_object in JSON mode keeps the streams apart and reports exit/duration
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_json_result() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("runjson");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": {
            "workspace": ws.to_str().unwrap(),
            "emit_obj": "app.o",
            "main": "App::main"
        }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let src = "impl App {\n    fn main(self) -> Result[Empty, Int] {\n        println(\"to-out\")\n        return err(3)\n    }\n}";
    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": src}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe", "format": "json"}));
    assert!(err, "a nonzero exit is an error result: {}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("json run result parses");
    assert_eq!(v["exit"], 3, "{}", v);
    assert_eq!(v["timed_out"], false, "{}", v);
    assert_eq!(v["truncated"], false, "{}", v);
    assert!(v["duration_ms"].is_u64(), "duration is reported: {}", v);
    assert!(v["stdout"].as_str().unwrap().contains("to-out"), "stdout kept: {}", v);
    assert!(v["stderr"].as_str().unwrap().contains("AEGIS MAIN ERROR"), "stderr kept: {}", v);
    assert!(!v["stdout"].as_str().unwrap().contains("AEGIS MAIN ERROR"), "streams stay separate: {}", v);

    // an unknown format is rejected rather than silently defaulting
    let (r, err) = m.tool(8, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe", "format": "xml"}));
    assert!(err && r.contains("format"), "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// run_object/link_object stay inside the allowed roots, like chunk_source
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_refuses_outside_paths() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("confine");
    let outside = std::env::temp_dir().join(format!("aegis-mcp-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { println(\"inside ok\") } }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    // the workspace copy runs
    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(!err && r.contains("inside ok"), "in-workspace run: {}", r);

    // a copy outside the roots is refused, absolute or relative
    std::fs::copy(ws.join("app.exe"), outside.join("app.exe")).unwrap();
    let abs = outside.join("app.exe");
    let (r, err) = m.tool(8, "run_object", json!({"exe": abs.to_str().unwrap()}));
    assert!(err && r.contains("outside the allowed roots"), "absolute escape: {}", r);
    let rel = format!("../{}/app.exe", outside.file_name().unwrap().to_str().unwrap());
    let (r, err) = m.tool(9, "run_object", json!({"exe": rel}));
    assert!(err && r.contains("outside the allowed roots"), "relative escape: {}", r);

    // link outputs are confined too
    let (r, err) = m.tool(10, "link_object", json!({
        "session_id": "mcp-1", "object": "app.o", "exe": abs.to_str().unwrap()
    }));
    assert!(err && r.contains("outside the allowed roots"), "link escape: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&outside);
}

// ---------------------------------------------------------------------------
// run_object does not inherit the server environment unless asked
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_env_policy() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("envpol");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_TEST_SECRET", "s3cr3t")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "extern \"C\" fn aegis_os_env_get(name: Str) -> Str"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { println(\"secret=[\" + aegis_os_env_get(\"AEGIS_TEST_SECRET\") + \"]\") } }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(6, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(7, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    // default: the server's secret is not inherited
    let (r, err) = m.tool(8, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(!err, "{}", r);
    assert!(!r.contains("s3cr3t"), "the server environment must not leak: {}", r);

    // explicit env is passed through
    let (r, err) = m.tool(9, "run_object", json!({
        "session_id": "mcp-1", "exe": "app.exe", "env": "AEGIS_TEST_SECRET=visible"
    }));
    assert!(!err && r.contains("visible"), "explicit env: {}", r);

    // inherit_env restores the old behavior
    let (r, err) = m.tool(10, "run_object", json!({
        "session_id": "mcp-1", "exe": "app.exe", "inherit_env": true
    }));
    assert!(!err && r.contains("s3cr3t"), "inherit_env: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// every run_object appends a JSONL audit record to the workspace
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_audit_log() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("audit");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"limits\":{\"memory_mb\":256}}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": "impl App { fn main(self) { println(\"audited\") } }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(!err, "{}", r);

    let log = std::fs::read_to_string(ws.join(".aegis").join("audit.log")).expect("audit log written");
    assert!(log.contains("\"tool\":\"run_object\""), "{}", log);
    assert!(log.contains("\"session\":\"mcp-1\""), "{}", log);
    assert!(log.contains("\"exit\":0"), "{}", log);
    assert!(log.contains("\"duration_ms\":"), "{}", log);
    assert!(log.contains("\"memory_mb\":256"), "the policy is recorded: {}", log);
    assert_eq!(log.lines().count(), 1, "one record per run: {}", log);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// background children are tracked and killable
// ---------------------------------------------------------------------------

#[test]
fn mcp_background_kill() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("bgkill");
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { loop { println(\"spin\") } } }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe", "background": true}));
    assert!(!err, "{}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("background reply is JSON");
    let pid = v["pid"].as_u64().expect("pid returned");
    assert_eq!(v["ok"], true, "{}", v);

    let (r, err) = m.tool(8, "kill_object", json!({"pid": pid}));
    assert!(!err, "kill: {}", r);
    // the pid is no longer tracked
    let (r, err) = m.tool(9, "kill_object", json!({"pid": pid}));
    assert!(err && r.contains("no tracked background process"), "second kill: {}", r);

    // a second background child is listed and dies with its session
    let (r, err) = m.tool(10, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe", "background": true}));
    assert!(!err, "{}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("background reply is JSON");
    let pid2 = v["pid"].as_u64().expect("pid returned");
    let (r, err) = m.tool(11, "list_processes", json!({}));
    assert!(!err, "{}", r);
    let lv: serde_json::Value = serde_json::from_str(&r).expect("list reply is JSON");
    let procs = lv["processes"].as_array().expect("processes array");
    assert_eq!(procs.len(), 1, "one tracked child: {}", lv);
    assert_eq!(procs[0]["pid"], pid2, "{}", lv);
    assert_eq!(procs[0]["session"], "mcp-1", "{}", lv);
    assert!(procs[0]["started_ms"].as_u64().unwrap() > 0, "{}", lv);
    let (r, err) = m.tool(12, "close_session", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"killed\":1"), "close kills the session's children: {}", r);
    let (r, err) = m.tool(13, "kill_object", json!({"pid": pid2}));
    assert!(err, "the child died with its session: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// read_workspace_file: paged text reads of workspace artifacts, contained
// ---------------------------------------------------------------------------

#[test]
fn mcp_read_workspace_file() {
    let ws = temp_dir("wsfile");
    std::fs::write(ws.join("frame.json"), "{\"elements\":[],\"hash\":42}").unwrap();
    std::fs::write(ws.join("bin.dat"), [0u8, 159, 146, 150]).unwrap();
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    // whole file
    let (r, err) = m.tool(2, "read_workspace_file", json!({"path": "frame.json"}));
    assert!(!err && r.contains("\"hash\":42"), "{}", r);
    // paged window
    let (r, err) = m.tool(3, "read_workspace_file", json!({"path": "frame.json", "offset": 16, "length": 4}));
    assert!(!err && r == "hash", "window: [{}]", r);
    // binary windows are rejected instead of silently corrupted
    let (r, err) = m.tool(4, "read_workspace_file", json!({"path": "bin.dat"}));
    assert!(err && r.contains("UTF-8"), "{}", r);
    // outside the allowed roots is refused
    let outside = std::env::temp_dir().join(format!("aegis-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, "secret").unwrap();
    let (r, err) = m.tool(5, "read_workspace_file", json!({"path": outside.to_str().unwrap()}));
    assert!(err && r.contains("outside the allowed roots"), "{}", r);
    let _ = std::fs::remove_file(&outside);
    // missing file
    let (r, err) = m.tool(6, "read_workspace_file", json!({"path": "nope.txt"}));
    assert!(err, "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// read_workspace_image: binary-safe artifact reads as MCP image content
// ---------------------------------------------------------------------------

#[test]
fn mcp_read_workspace_image() {
    let ws = temp_dir("wsimage");
    // the full 8-byte PNG signature, in a file whose extension says nothing
    std::fs::write(ws.join("frame.bin"), [137u8, 80, 78, 71, 13, 10, 26, 10]).unwrap();
    std::fs::write(ws.join("pic.dat"), [66u8, 77, 0, 0]).unwrap();
    let mut m = Mcp::spawn(&ws, compiler_exe());

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    // the mime type is sniffed from the bytes, not the extension
    let r = m.req(2, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": "frame.bin" }
    }));
    let item = &r["result"]["content"][0];
    assert_eq!(item["type"], "image", "{}", r);
    assert_eq!(item["mimeType"], "image/png", "{}", r);
    // the 8-byte PNG signature encodes to iVBORw0KGgo=
    assert_eq!(item["data"], "iVBORw0KGgo=", "{}", r);
    assert_eq!(r["result"]["isError"], false, "{}", r);

    let r = m.req(3, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": "pic.dat" }
    }));
    assert_eq!(r["result"]["content"][0]["mimeType"], "image/bmp", "{}", r);

    // format: "text" returns a data URI text block instead
    let r = m.req(4, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": "frame.bin", "format": "text" }
    }));
    let item = &r["result"]["content"][0];
    assert_eq!(item["type"], "text", "{}", r);
    assert_eq!(item["text"], "data:image/png;base64,iVBORw0KGgo=", "{}", r);

    // outside the allowed roots is refused
    let outside = std::env::temp_dir().join(format!("aegis-img-outside-{}.png", std::process::id()));
    std::fs::write(&outside, [1u8, 2, 3]).unwrap();
    let r = m.req(5, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": outside.to_str().unwrap() }
    }));
    assert_eq!(r["result"]["isError"], true, "{}", r);
    assert!(
        r["result"]["content"][0]["text"].as_str().unwrap().contains("outside the allowed roots"),
        "{}",
        r
    );
    let _ = std::fs::remove_file(&outside);

    m.shutdown();
    let _ = m.child.wait();

    // a client that declares it cannot display images gets text by default
    let mut m2 = Mcp::spawn(&ws, compiler_exe());
    m2.req(1, "initialize", json!({
        "protocolVersion": "2025-06-18",
        "capabilities": { "_meta": { "images": false } }
    }));
    m2.notify("notifications/initialized", json!({}));
    let r = m2.req(2, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": "frame.bin" }
    }));
    let item = &r["result"]["content"][0];
    assert_eq!(item["type"], "text", "{}", r);
    assert_eq!(item["text"], "data:image/png;base64,iVBORw0KGgo=", "{}", r);
    // an explicit format still wins over the hint
    let r = m2.req(3, "tools/call", json!({
        "name": "read_workspace_image",
        "arguments": { "path": "frame.bin", "format": "image" }
    }));
    assert_eq!(r["result"]["content"][0]["type"], "image", "{}", r);
    m2.shutdown();
    let _ = m2.child.wait();

    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// policy: status reporting and fail-closed refusal of unenforceable requests
// ---------------------------------------------------------------------------

#[test]
fn mcp_sandbox_status_reports_policy() {
    let ws = temp_dir("sandbox");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"limits\":{\"memory_mb\":64}}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (r, err) = m.tool(2, "sandbox_status", json!({}));
    assert!(!err, "{}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("status is JSON");
    assert_eq!(v["policy"]["limits"]["memory_mb"], 64, "{}", v);
    assert_eq!(v["policy"]["network"], "inherit", "{}", v);
    assert!(v["enforced"].to_string().contains("memory_limit"), "{}", v);
    assert_eq!(v["refused"], false, "{}", v);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn mcp_policy_unenforceable_is_refused() {
    // On Linux both network and filesystem confinement are enforceable, so
    // there is nothing left to refuse.
    if cfg!(any(windows, target_os = "linux")) {
        eprintln!("skipping: fs confinement is available here");
        return;
    }
    // Filesystem confinement is not enforceable on this platform: the
    // request must refuse runs instead of running unrestricted.
    let ws = temp_dir("sandboxrefuse");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"fs\":\"workspace\"}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let (r, err) = m.tool(2, "sandbox_status", json!({}));
    assert!(!err, "{}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("status is JSON");
    assert_eq!(v["refused"], true, "{}", v);
    assert!(v["unavailable"].to_string().contains("fs_confine"), "{}", v);

    // fail closed: the run is refused instead of running unrestricted
    let (r, err) = m.tool(3, "run_object", json!({"exe": "app.exe"}));
    assert!(err && r.contains("not enforceable"), "{}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// policy limits: a memory hog dies at the cap, a normal run is unaffected
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_memory_limit() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("memlim");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"limits\":{\"memory_mb\":128}}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let blob = "0123456789abcdef".repeat(8);
    let src = format!(
        "impl App {{ fn main(self) {{ if arg(1) == \"hog\" {{ let mut xs: List[Str] = []\n loop {{ xs.append(\"{}\") }} }}\n println(\"normal run\") }} }}",
        blob
    );
    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({"session_id": "mcp-1", "source": src}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    // a normal run under the same limits is unaffected
    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(!err && r.contains("normal run"), "normal run under limits: {}", r);

    // the hog is stopped at the cap, not by the timeout
    let (r, err) = m.tool(8, "run_object", json!({
        "session_id": "mcp-1", "exe": "app.exe", "args": "hog", "format": "json"
    }));
    assert!(err, "the hog must be stopped: {}", r);
    let v: serde_json::Value = serde_json::from_str(&r).expect("json run result");
    assert_eq!(v["timed_out"], false, "stopped by the limit, not the timeout: {}", v);
    assert_ne!(v["exit"], 0, "{}", v);
    assert_eq!(v["limits"]["memory_mb"], 128, "{}", v);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// policy limits: a CPU-bound program is stopped by the cpu_secs cap
// ---------------------------------------------------------------------------

#[test]
fn mcp_run_object_cpu_limit() {
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("cpulim");
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"limits\":{\"cpu_secs\":1}}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let (r, err) = m.tool(3, "stream_source", json!({"session_id": "mcp-1", "source": "struct App { }"}));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(4, "stream_source", json!({
        "session_id": "mcp-1",
        "source": "impl App { fn main(self) { let mut i = 0\n loop { i = i + 1 } } }"
    }));
    assert!(!err, "{}", r);
    let (r, err) = m.tool(5, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(6, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);

    let started = std::time::Instant::now();
    let (r, err) = m.tool(7, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe"}));
    assert!(err, "the CPU burner must be stopped: {}", r);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the cpu limit must fire before the timeout: {}",
        r
    );

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// network isolation: a denied run sees only its own loopback interface
// ---------------------------------------------------------------------------

#[test]
fn mcp_network_deny() {
    if !cfg!(any(windows, target_os = "linux")) {
        eprintln!("skipping: no network confinement on this platform");
        return;
    }
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let port = listener.local_addr().unwrap().port();

    // unconfined: the listener is reachable
    let ws = temp_dir("netallow");
    let mut m = Mcp::spawn(&ws, compiler_exe());
    let allowed = connect_probe(&mut m, &ws, port);
    assert!(
        allowed.contains("connect=") && !allowed.contains("connect=0"),
        "unconfined connect must succeed: {}",
        allowed
    );
    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);

    // confined: it is not
    let ws2 = temp_dir("netdeny");
    let mut m2 = Mcp::spawn_env(&ws2, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"network\":\"deny\"}")]);
    let denied = connect_probe(&mut m2, &ws2, port);
    assert!(
        denied.contains("connect=0"),
        "a denied run must not reach the network: {}",
        denied
    );
    m2.shutdown();
    let _ = m2.child.wait();
    let _ = std::fs::remove_dir_all(&ws2);
}

/// Build and run a TCP-connect probe, returning its output.
fn connect_probe(m: &mut Mcp, ws: &std::path::Path, port: u16) -> String {
    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));
    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);
    let items = [
        "struct App { }",
        "extern \"C\" fn aegis_tcp_init() -> Int",
        "extern \"C\" fn aegis_tcp_connect(host: Str, port: Int) -> Int",
        "extern \"C\" fn aegis_tcp_close_conn(conn: Int)",
        "impl App { fn main(self) {\n aegis_tcp_init()\n let a = arg(1)\n let mut port = 0\n let mut i = 0\n while i < a.length() {\n port = port * 10 + (a.byte_at(i) - 48)\n i = i + 1\n }\n let conn = aegis_tcp_connect(\"127.0.0.1\", port)\n println(\"connect=\" + str(conn))\n if conn != 0 { aegis_tcp_close_conn(conn) }\n } }",
    ];
    let mut id: u64 = 3;
    for it in items {
        let (r, err) = m.tool(id, "stream_source", json!({"session_id": "mcp-1", "source": it}));
        assert!(!err, "{}: {}", it, r);
        id += 1;
    }
    let (r, err) = m.tool(id, "eos", json!({"session_id": "mcp-1"}));
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    id += 1;
    let (r, err) = m.tool(id, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    assert!(!err, "link: {}", r);
    id += 1;
    let (r, _err) = m.tool(id, "run_object", json!({"session_id": "mcp-1", "exe": "app.exe", "args": port.to_string()}));
    r
}

// ---------------------------------------------------------------------------
// filesystem confinement: the workspace is writable, outside is not readable
// ---------------------------------------------------------------------------

#[test]
fn mcp_fs_confine() {
    if !cfg!(any(windows, target_os = "linux")) {
        eprintln!("skipping: no filesystem confinement on this platform");
        return;
    }
    if std::env::var("AEGIS_CC").is_err() || std::env::var("AEGIS_RUNTIME").is_err() {
        eprintln!("skipping: set AEGIS_CC and AEGIS_RUNTIME to exercise link+run");
        return;
    }
    let ws = temp_dir("fsconf");
    let outside = std::env::temp_dir().join(format!("aegis-fs-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, "outside-secret").unwrap();
    std::fs::write(ws.join("inside.txt"), "inside-ok").unwrap();
    let mut m = Mcp::spawn_env(&ws, compiler_exe(), &[("AEGIS_MCP_POLICY", "{\"fs\":\"workspace\"}")]);

    m.req(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    m.notify("notifications/initialized", json!({}));

    let created = m.req(2, "tools/call", json!({
        "name": "create_session",
        "arguments": { "workspace": ws.to_str().unwrap(), "emit_obj": "app.o", "main": "App::main" }
    }));
    assert!(created["result"]["content"][0]["text"].as_str().unwrap().contains("mcp-1"), "{}", created);

    let items = [
        "struct App { }",
        "extern \"C\" fn aegis_file_open(path: Str, mode: Int) -> Int",
        "extern \"C\" fn aegis_file_read_chunk(handle: Int, max: Int) -> Str",
        "extern \"C\" fn aegis_file_close_handle(handle: Int) -> Int",
        "impl App { fn main(self) {\n let hi = aegis_file_open(\"inside.txt\", 0)\n let inside = aegis_file_read_chunk(hi, 4096)\n aegis_file_close_handle(hi)\n let ho = aegis_file_open(arg(1), 0)\n println(\"outside_open=\" + str(ho))\n let hw = aegis_file_open(\"written.txt\", 1)\n println(\"write_open=\" + str(hw))\n aegis_file_close_handle(hw)\n println(\"inside=[\" + inside + \"]\") } }",
    ];
    let mut id: u64 = 3;
    for it in items {
        let (r, err) = m.tool(id, "stream_source", json!({"session_id": "mcp-1", "source": it}));
        assert!(!err, "{}: {}", it, r);
        id += 1;
    }
    let (r, err) = m.tool(id, "eos", json!({"session_id": "mcp-1"}));
    id += 1;
    assert!(!err && r.contains("\"ok\": true"), "EoS: {}", r);
    let (r, err) = m.tool(id, "link_object", json!({"session_id": "mcp-1", "object": "app.o", "exe": "app.exe"}));
    id += 1;
    assert!(!err, "link: {}", r);

    let (r, err) = m.tool(id, "run_object", json!({
        "session_id": "mcp-1", "exe": "app.exe", "args": outside.to_str().unwrap()
    }));
    assert!(!err, "run: {}", r);
    assert!(r.contains("inside=[inside-ok]"), "workspace reads work: {}", r);
    assert!(r.contains("outside_open=0"), "reads outside the workspace are denied: {}", r);
    assert!(ws.join("written.txt").exists(), "workspace writes work: {}", r);

    m.shutdown();
    let _ = m.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_file(&outside);
}
