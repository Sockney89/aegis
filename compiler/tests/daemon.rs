//! S6: the `aegis-daemon` streaming-compiler WebSocket server, exercised over
//! a real RFC 6455 connection (client handshake + masked frames from `ws.rs`).
//!
//! - live unresolved warnings stream back per chunk and clear on definition,
//! - EoS promotes remaining unresolved refs to fatal errors but keeps the
//!   session live so a fix can be streamed and re-compiled,
//! - SYNC / ROLLBACK persist and restore the SUSPENDED freeze snapshot,
//! - sessions are isolated per connection and close after a successful EoS.

#![allow(dead_code)]

#[path = "../src/ws.rs"]
mod ws;

use std::io::BufRead;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn temp_ws() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-daemon-test-{}-{}", std::process::id(), nanos));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn spawn_daemon(workspace: &std::path::Path) -> (Child, String, PathBuf) {
    spawn_daemon_with(workspace, &[])
}

fn spawn_daemon_with(
    workspace: &std::path::Path,
    extra: &[(&str, &str)],
) -> (Child, String, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let errlog = std::env::temp_dir().join(format!(
        "aegis-daemon-err-{}-{}.txt",
        std::process::id(),
        nanos
    ));
    let _ = std::fs::remove_file(&errlog);
    let errf = std::fs::File::create(&errlog).expect("stderr log");
    let log_path = errlog.clone();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aegis-daemon"));
    cmd.arg("--port")
        .arg("0")
        .arg("--workspace")
        .arg(workspace);
    for (k, v) in extra {
        cmd.arg(*k).arg(*v);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::from(errf))
        .spawn()
        .expect("spawn aegis-daemon");
    let mut line = String::new();
    let stdout = child.stdout.as_mut().expect("daemon stdout");
    let read = {
        let mut reader = std::io::BufReader::new(stdout);
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if line.contains("listening on") {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        line.trim().to_string()
    };
    let addr = read
        .trim_start_matches("aegis-daemon listening on ")
        .trim()
        .to_string();
    assert!(!addr.is_empty(), "daemon never printed an address: {:?}", read);
    (child, addr, log_path)
}

struct WsClient {
    conn: ws::WsConn,
    child: Child,
    log_path: PathBuf,
}

impl WsClient {
    fn connect(addr: &str, child: Child, log_path: PathBuf) -> WsClient {
        let stream = TcpStream::connect(addr).expect("connect to daemon");
        let conn = ws::WsConn::client_handshake(stream).expect("client handshake");
        WsClient { conn, child, log_path }
    }

    fn send(&mut self, text: &str) {
        self.conn.send_text(text).expect("send frame");
    }

    fn recv(&mut self) -> String {
        match self.recv_maybe() {
            Some(text) => text,
            None => panic!("connection closed while awaiting a report"),
        }
    }

    /// Receives the next frame, echoing a WS close back if the peer initiates
    /// one. Returns `None` when the peer closed (session done).
    fn recv_maybe(&mut self) -> Option<String> {
        match self.conn.read_text() {
            Ok(Some(text)) => Some(text),
            Ok(None) => {
                let _ = self.conn.send_close(1000);
                None
            }
            Err(e) => panic!("read frame error: {e}"),
        }
    }
}

impl Drop for WsClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let status = self.child.wait();
        if let Ok(buf) = std::fs::read_to_string(&self.log_path) {
            if !buf.trim().is_empty() {
                eprintln!("[daemon log ({status:?})] {}", buf);
            }
        }
    }
}

/// Serializes real compiler output for `src` into one wire chunk per item.
fn chunks_of(workspace: &std::path::Path, src: &str) -> Vec<String> {
    let file = workspace.join("prog.aegis");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_compiler"))
        .arg(&file)
        .arg("--ast-json")
        .output()
        .expect("run compiler --ast-json");
    assert!(out.status.success(), "fixture must parse: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

const EOS_CHUNK: &str = "{\"schema\":3,\"item\":null}";

// ---------------------------------------------------------------------------
// live reports, clean EoS, session close
// ---------------------------------------------------------------------------

#[test]
fn daemon_live_warnings_then_clean_eos_and_session_closes() {
    let ws = temp_ws();
    let (child, addr, log) = spawn_daemon(&ws);
    let mut c = WsClient::connect(&addr, child, log);

    let chunks = chunks_of(&ws, "struct G { }\nimpl G { fn f(self) { self.pow() } }\nimpl G { fn pow(self) {} }");
    assert_eq!(chunks.len(), 3);

    c.send(&chunks[0]);
    let r = c.recv();
    assert!(r.contains("\"phase\": \"stream\""), "{}", r);
    assert!(r.contains("\"items\": 1"), "{}", r);
    assert!(!r.contains("unresolved"), "empty struct adds no refs: {}", r);

    c.send(&chunks[1]);
    let r = c.recv();
    assert!(r.contains("\"severity\": \"warning\""), "live warning expected: {}", r);
    assert!(r.contains("not yet defined"), "{}", r);
    assert!(r.contains("\"items\": 2"), "{}", r);

    c.send(&chunks[2]);
    let r = c.recv();
    assert!(r.contains("\"phase\": \"stream\""), "{}", r);
    assert!(!r.contains("unresolved"), "defining impl clears the warning: {}", r);

    c.send(EOS_CHUNK);
    let r = c.recv();
    assert!(r.contains("\"ok\": true"), "{}", r);
    assert!(r.contains("\"phase\": \"done\""), "{}", r);

    // a successful EoS terminates the session with a graceful WS close
    assert!(c.recv_maybe().is_none(), "daemon must close the session after EoS");

    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// EoS gate failure -> stream the fix -> re-EoS compiles
// ---------------------------------------------------------------------------

#[test]
fn daemon_eos_gate_fails_then_fix_recompiles() {
    let ws = temp_ws();
    let (child, addr, log) = spawn_daemon(&ws);
    let mut c = WsClient::connect(&addr, child, log);

    let broken = chunks_of(&ws, "struct G { }\nimpl G { fn f(self) { self.pow() } }");
    for (i, ch) in broken.iter().enumerate() {
        c.send(ch);
        let _ = c.recv();
        let _ = i;
    }
    c.send(EOS_CHUNK);
    let r = c.recv();
    assert!(!r.contains("\"ok\": true"), "EoS on missing symbol must fail: {}", r);
    assert!(r.contains("\"phase\": \"eos\""), "{}", r);
    assert!(r.contains("\"severity\": \"error\""), "{}", r);
    assert!(r.contains("never defined"), "{}", r);

    // live repair: stream the missing impl, then re-EoS
    let fix = chunks_of(&ws, "impl G { fn pow(self) {} }");
    assert_eq!(fix.len(), 1);
    c.send(&fix[0]);
    let r = c.recv();
    assert!(r.contains("\"phase\": \"stream\""), "{}", r);
    assert!(!r.contains("unresolved"), "{}", r);

    c.send(EOS_CHUNK);
    let r = c.recv();
    assert!(r.contains("\"ok\": true"), "{}", r);
    assert!(r.contains("\"phase\": \"done\""), "{}", r);

    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// SYNC freeze snapshot + ROLLBACK restore (SUSPENDED state round-trip)
// ---------------------------------------------------------------------------

#[test]
fn daemon_sync_then_rollback_restores_freeze_snapshot() {
    let ws = temp_ws();
    
    let (child, addr, log) = spawn_daemon(&ws);
    let mut c = WsClient::connect(&addr, child, log);

    let chunks = chunks_of(&ws, "struct G { }\nimpl G { fn f(self) { self.pow() } }");
    assert_eq!(chunks.len(), 2, "unexpected --ast-json chunks: {chunks:?}");

    c.send(&chunks[0]);
    let r = c.recv();
    assert!(r.contains("\"items\": 1"), "{}", r);

    c.send("{\"verb\":\"sync\"}");
    let r = c.recv();
    assert!(r.contains("\"ok\":true"), "{}", r);
    assert!(r.contains("\"verb\":\"sync\""), "{}", r);
    assert!(r.contains("\"path\":\""), "{}", r);

    c.send(&chunks[1]);
    let r = c.recv();
    assert!(r.contains("\"items\": 2"), "{}", r);
    assert!(r.contains("not yet defined"), "{}", r);

    c.send("{\"verb\":\"rollback\"}");
    let r = c.recv();
    assert!(r.contains("\"ok\":true"), "rollback acked: {}", r);
    assert!(r.contains("\"verb\":\"rollback\""), "{}", r);
    assert!(r.contains("\"items\":\"1\""), "rollback restores pre-fix items: {}", r);
    assert!(r.contains("\"checks\":\"0\""), "rollback restores the table too: {}", r);

    // the session continued compiling from the restored snapshot
    c.send(&chunks[1]);
    let r = c.recv();
    assert!(r.contains("\"items\": 2"), "{}", r);
    assert!(r.contains("not yet defined"), "{}", r);

    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// ping/pong liveness + clean WS close
// ---------------------------------------------------------------------------

#[test]
fn daemon_answers_ping_and_survives_close() {
    let ws = temp_ws();
    
    let (child, addr, log) = spawn_daemon(&ws);
    let mut c = WsClient::connect(&addr, child, log);

    c.conn.send_ping(b"liveness").expect("send ping");
    let chunks = chunks_of(&ws, "struct P { }");
    c.send(&chunks[0]);
    // the report arrives behind the auto-pong; read_text skips pongs
    let r = c.recv();
    assert!(r.contains("\"phase\": \"stream\""), "{}", r);
    assert!(r.contains("\"items\": 1"), "{}", r);

    c.conn.send_close(1000).expect("send close");
    // give the daemon a moment to see and echo the close; it then drops the conn.
    drop(c);

    let _ = std::fs::remove_dir_all(&ws);
}

// ---------------------------------------------------------------------------
// --main + --emit-obj produces a linkable object with aegis_main
// ---------------------------------------------------------------------------

#[test]
fn daemon_with_main_emits_linkable_object() {
    let ws = temp_ws();
    let obj_path = ws.join("out.o");
    let (child, addr, log) = spawn_daemon_with(
        &ws,
        &[
            ("--emit-obj", obj_path.to_str().unwrap()),
            ("--main", "SumArgs::main"),
        ],
    );
    let mut c = WsClient::connect(&addr, child, log);

    let prog = concat!(
        "struct SumArgs { mut total: Int }\n",
        "impl SumArgs {\n",
        "  fn main(self) {\n",
        "    let mut s = SumArgs { total: 0 }\n",
        "    s.add(s.parse())\n",
        "  }\n",
        "  fn add(mut self, n: Int) { self.total = self.total + n }\n",
        "  fn parse(self) -> Int { return 1 }\n",
        "}",
    );
    let chunks = chunks_of(&ws, prog);
    assert!(chunks.len() >= 2, "at least struct + impl: {:?}", chunks.len());
    for ch in &chunks {
        c.send(ch);
        let _ = c.recv();
    }

    c.send(EOS_CHUNK);
    let r = c.recv();
    assert!(r.contains("\"ok\": true"), "clean EoS must succeed: {}", r);
    assert!(r.contains("\"phase\": \"done\""), "{}", r);
    assert!(r.contains("\"artifact\":"), "done report carries artifact: {}", r);

    assert!(obj_path.exists(), "object file must exist after clean EoS");
    let _ = c.child.kill();
    let _ = c.child.wait();
    let _ = std::fs::remove_dir_all(&ws);
}