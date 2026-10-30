//! aegis-daemon: S6 streaming-compiler daemon over a hand-rolled RFC 6455
//! WebSocket server.
//!
//! One WS connection = one isolated compile session. Each text frame is either:
//!   - a wire chunk `{"schema":2,"item":...}` -> stream it (live reports),
//!   - the EoS marker `{"schema":2,"item":null}` or `{"verb":"eos"}` -> run the
//!     full analysis; unresolved references fail loudly but the session stays
//!     open so the client can stream a fix and re-eos (live repair loop),
//!   - `{"verb":"sync"}` -> freeze the session to `<workspace>/.aegis/snapshot.json`,
//!   - `{"verb":"rollback"}` -> restore the session from that snapshot.
//!
//! Server frames are unmasked text; client frames must be masked (RFC 6455).
//!
//! Usage: aegis-daemon [--port N] [--workspace DIR] [--emit-obj PATH] [--main S::m]
//!   --port 0 binds an ephemeral port and prints the chosen address on stdout.
//!   --main mirrors the batch compiler's entry flag: without it the emitted
//!   object has no `aegis_main` and cannot be linked into an executable.

// The compiler modules vendored into this bin are partially consumed here
// (analyzers check a lot more than the daemon exercises), so silence that.
#![allow(dead_code)]

#[path = "../ast.rs"]
mod ast;

#[path = "../codegen.rs"]
mod codegen;

#[path = "../report.rs"]
mod report;

#[path = "../semantic.rs"]
mod semantic;

#[path = "../stream.rs"]
mod stream;

#[path = "../symbols.rs"]
mod symbols;

#[path = "../monomorphize.rs"]
mod monomorphize;

#[path = "../wire.rs"]
mod wire;

#[path = "../ws.rs"]
mod ws;

use report::{finish_analysis, JsonDiag, opt_col, opt_line, Report};
use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process;
use std::thread;

const DEFAULT_PORT: u16 = 8787;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Live,
    Done,
}

struct Session {
    sc: stream::StreamCompiler,
    phase: Phase,
    snapshot_path: PathBuf,
    emit_obj: Option<String>,
    main_spec: Option<String>,
}

impl Session {
    fn new(workspace: &Path, emit_obj: Option<String>, main_spec: Option<String>) -> Session {
        Session {
            sc: stream::StreamCompiler::new(),
            phase: Phase::Live,
            snapshot_path: workspace.join(".aegis").join("snapshot.json"),
            emit_obj,
            main_spec,
        }
    }

    /// Dispatches one inbound JSON frame. Returns `false` when the session has
    /// terminally closed (EoS succeeded) and further frames are rejected.
    fn dispatch(&mut self, text: &str, conn: &mut ws::WsConn) -> io::Result<bool> {
        if let Some(verb) = extract_verb(text) {
            return match verb.as_str() {
                "eos" => {
                    self.do_eos(conn)?;
                    Ok(self.phase != Phase::Done)
                }
                "hot_swap" => {
                    let obj = self.emit_obj.clone().unwrap_or_default();
                    conn.send_text(&packed_reply(true, "hot_swap", &[("object", &obj)]))?;
                    Ok(true)
                }
                "sync" => {
                    self.do_sync(conn)?;
                    Ok(true)
                }
                "rollback" => {
                    self.do_rollback(conn)?;
                    Ok(true)
                }
                other => {
                    conn.send_text(&simple_reply(false, other, "unknown verb"))?;
                    Ok(true)
                }
            };
        }

        match wire::decode(text) {
            Ok((_schema, None)) => {
                self.do_eos(conn)?;
                Ok(self.phase != Phase::Done)
            }
            Ok((_schema, Some(item))) => {
                if self.phase == Phase::Done {
                    conn.send_text(&simple_reply(false, "chunk", "session closed after EoS"))?;
                    return Ok(false);
                }
                self.sc.ingest(&item);
                self.send_stream_report(conn)
            }
            Err(e) => {
                conn.send_text(&simple_reply(false, "chunk", &format!("wire: {}", e)))?;
                Ok(true)
            }
        }
    }

    fn send_stream_report(&self, conn: &mut ws::WsConn) -> io::Result<bool> {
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
        let reps = report::report_to_string(&Report {
            ok: true,
            phase: "stream",
            input: "",
            diagnostics: diags,
            items: Some(self.sc.item_count()),
            checks: Some(self.sc.checks() as usize),
            artifact: None,
            ir: None,
        });
        conn.send_text(&reps)?;
        Ok(true)
    }

    fn do_eos(&mut self, conn: &mut ws::WsConn) -> io::Result<()> {
        if self.phase == Phase::Done {
            return conn.send_text(&simple_reply(false, "eos", "session closed after EoS"));
        }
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
                let reps = report::report_to_string(&Report {
                    ok: false,
                    phase: "eos",
                    input: "",
                    diagnostics: diags,
                    items: Some(self.sc.item_count()),
                    checks: Some(self.sc.checks() as usize),
                    artifact: None,
                    ir: None,
                });
                // stay Live: the client may stream a fix and re-eos
                conn.send_text(&reps)
            }
            Ok(program) => {
                self.phase = Phase::Done;
                // L4: monomorphize generic structs/methods before semantic
                // analysis (matches the batch pipeline). Without this the
                // streaming path leaves `Box[Int]` unresolved.
                let program = monomorphize::monomorphize(&program);
                let ok = finish_analysis(
                    &program,
                    self.main_spec.as_deref(),
                    &self.emit_obj,
                    &None, // exe is a batch-only artifact; the daemon has no source filename
                    &None,
                    &None,
                    &None,
                    false,
                    true,
                    "<daemon>",
                    &[],
                    &[],
                    &codegen::resolve_target(None),
                    &mut |s| {
                        let _ = conn.send_text(s);
                    },
                );
                let _ = ok;
                Ok(())
            }
        }
    }

    fn do_sync(&mut self, conn: &mut ws::WsConn) -> io::Result<()> {
        let snapshot = self.sc.freeze();
        let json = match serde_json::to_string(&snapshot) {
            Ok(j) => j,
            Err(e) => {
                return conn.send_text(&simple_reply(false, "sync", &format!("serialize: {}", e)))
            }
        };
        if let Err(e) = write_atomic(&self.snapshot_path, json.as_bytes()) {
            return conn.send_text(&simple_reply(false, "sync", &format!("write: {}", e)));
        }
        let path = self.snapshot_path.display().to_string();
        conn.send_text(&packed_reply(true, "sync", &[("path", &path)]))
    }

    fn do_rollback(&mut self, conn: &mut ws::WsConn) -> io::Result<()> {
        let data = match std::fs::read(&self.snapshot_path) {
            Ok(d) => d,
            Err(e) => {
                return conn.send_text(&simple_reply(false, "rollback", &format!("read: {}", e)))
            }
        };
        let snapshot: stream::StreamSnapshot = match serde_json::from_slice(&data) {
            Ok(s) => s,
            Err(e) => {
                return conn.send_text(&simple_reply(false, "rollback", &format!("parse: {}", e)))
            }
        };
        let sc = match stream::StreamCompiler::resume(snapshot) {
            Ok(s) => s,
            Err(e) => return conn.send_text(&simple_reply(false, "rollback", &e)),
        };
        self.sc = sc;
        self.phase = Phase::Live;
        let items = self.sc.item_count();
        let checks = self.sc.checks();
        conn.send_text(&packed_reply(
            true,
            "rollback",
            &[("items", &items.to_string()), ("checks", &checks.to_string())],
        ))
    }
}

fn extract_verb(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    v.get("verb").and_then(|x| x.as_str()).map(|s| s.to_string())
}

fn simple_reply(ok: bool, verb: &str, error: &str) -> String {
    serde_json::json!({ "ok": ok, "verb": verb, "error": error }).to_string()
}

fn packed_reply(ok: bool, verb: &str, pairs: &[(&str, &str)]) -> String {
    let mut map = serde_json::Map::new();
    map.insert("ok".into(), serde_json::Value::Bool(ok));
    map.insert("verb".into(), serde_json::Value::String(verb.into()));
    for (k, v) in pairs {
        map.insert((*k).into(), serde_json::Value::String((*v).into()));
    }
    serde_json::Value::Object(map).to_string()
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

fn handle_conn(mut conn: ws::WsConn, workspace: &Path, emit_obj: Option<String>, main_spec: Option<String>) {
    let mut sess = Session::new(workspace, emit_obj, main_spec);
    loop {
        match conn.read_text() {
            Ok(Some(text)) => match sess.dispatch(&text, &mut conn) {
                Ok(true) => {}
                // the session terminally closed (successful EoS): send a WS
                // close frame and wait for the peer's echo/EOF so the socket
                // closes gracefully instead of a TCP RST
                Ok(false) => {
                    let _ = conn.send_close(1000);
                    let _ = conn.read_text();
                    return;
                }
                Err(e) => {
                    let _ = conn.send_close(1011);
                    eprintln!("daemon: {}", e);
                    return;
                }
            },
            // read_frame already wrote the close echo back to the peer
            Ok(None) => return,
            Err(e) => {
                let _ = conn.send_close(1002);
                eprintln!("daemon: protocol error: {}", e);
                return;
            }
        }
    }
}

fn main() {
    let mut port = DEFAULT_PORT;
    let mut workspace = PathBuf::from(".");
    let mut emit_obj: Option<String> = None;
    let mut main_spec: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or_else(|| {
                        eprintln!("aegis-daemon: --port needs a number");
                        process::exit(2);
                    });
            }
            "--workspace" => {
                workspace = PathBuf::from(
                    args.next().unwrap_or_else(|| {
                        eprintln!("aegis-daemon: --workspace needs a directory");
                        process::exit(2);
                    }),
                );
            }
            "--emit-obj" => {
                emit_obj = Some(
                    args.next().unwrap_or_else(|| {
                        eprintln!("aegis-daemon: --emit-obj needs a path");
                        process::exit(2);
                    }),
                );
            }
            "--main" => {
                main_spec = Some(
                    args.next().unwrap_or_else(|| {
                        eprintln!("aegis-daemon: --main needs a 'Struct::method' value");
                        process::exit(2);
                    }),
                );
            }
            "-h" | "--help" => {
                println!("Usage: aegis-daemon [--port N] [--workspace DIR] [--emit-obj PATH] [--main S::m]");
                println!("S6: RFC 6455 WS streaming-compiler daemon (JSON text frames).");
                return;
            }
            other => {
                eprintln!("aegis-daemon: unknown option: {}", other);
                process::exit(2);
            }
        }
    }

    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|e| {
        eprintln!("aegis-daemon: bind: {}", e);
        process::exit(1);
    });
    let addr = listener.local_addr().expect("local addr");
    println!("aegis-daemon listening on {}", addr);
    io::stdout().flush().expect("flush");

    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let w = workspace.clone();
        let emit = emit_obj.clone();
        let main = main_spec.clone();
        thread::spawn(move || match ws::WsConn::server_handshake(stream) {
            Ok(conn) => handle_conn(conn, &w, emit, main),
            Err(e) => eprintln!("daemon: handshake: {}", e),
        });
    }
}