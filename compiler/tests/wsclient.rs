//! S6: the `aegis-ws` client binary driven end-to-end against the real
//! `aegis-daemon` WS server.
//!
//! - a chunk file is forwarded one frame per line; live `stream` reports come
//!   back and the session compiles to an object on a clean EoS,
//! - an EoS that leaves unresolved references fails loudly but stays live on
//!   the SAME connection, so the fix streamed after the failure re-compiles.

use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn temp_ws() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-ws-test-{}-{}", std::process::id(), nanos));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn spawn_daemon(workspace: &std::path::Path, emit_obj: &str) -> (Child, String, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let errlog = PathBuf::from(format!(
        r"{}\aegis-ws-daemon-err-{}-{}.txt",
        std::env::temp_dir().display(),
        std::process::id(),
        nanos
    ));
    let _ = std::fs::remove_file(&errlog);
    let errf = std::fs::File::create(&errlog).expect("stderr log");
    let log_path = errlog.clone();
    let mut child = Command::new(env!("CARGO_BIN_EXE_aegis-daemon"))
        .arg("--port")
        .arg("0")
        .arg("--workspace")
        .arg(workspace)
        .arg("--emit-obj")
        .arg(emit_obj)
        .stdout(Stdio::piped())
        .stderr(Stdio::from(errf))
        .spawn()
        .expect("spawn aegis-daemon");
    let mut reader = std::io::BufReader::new(child.stdout.as_mut().expect("daemon stdout"));
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line.contains("listening on") {
            break;
        }
    }
    let addr = line
        .trim()
        .trim_start_matches("aegis-daemon listening on ")
        .trim()
        .to_string();
    assert!(!addr.is_empty(), "daemon never printed an address: {:?}", line);
    (child, addr, log_path)
}

fn chunks_of(workspace: &std::path::Path, src: &str) -> String {
    let file = workspace.join("prog.aegis");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_compiler"))
        .arg(&file)
        .arg("--ast-json")
        .output()
        .expect("run compiler --ast-json");
    assert!(
        out.status.success(),
        "fixture must parse: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

const EOS_CHUNK: &str = "{\"schema\":1,\"item\":null}";

fn run_client(addr: &str, chunks_file: &std::path::Path) -> (bool, String) {
    let child = Command::new(env!("CARGO_BIN_EXE_aegis-ws"))
        .arg(addr)
        .arg(chunks_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn aegis-ws");
    let out = child.wait_with_output().expect("wait aegis-ws");
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.stderr.is_empty() {
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    (out.status.success(), text)
}

struct DaemonGuard(Child, PathBuf);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        if let Ok(buf) = std::fs::read_to_string(&self.1) {
            if !buf.trim().is_empty() {
                eprintln!("[daemon log] {}", buf);
            }
        }
    }
}

#[test]
fn client_live_warnings_then_clean_eos_emits_object() {
    let ws = temp_ws();
    let obj = ws.join("out.o");
    let (child, addr, log) = spawn_daemon(&ws, obj.to_str().unwrap());
    let _guard = DaemonGuard(child, log);

    let mut chunks = chunks_of(
        &ws,
        "struct G { }\nimpl G { fn f(self) { self.pow() } }\nimpl G { fn pow(self) {} }",
    );
    chunks.push_str(EOS_CHUNK);
    chunks.push('\n');
    let stream = ws.join("stream.jsonl");
    std::fs::write(&stream, chunks).unwrap();

    let (ok, text) = run_client(&addr, &stream);
    assert!(ok, "client must exit cleanly: {}", text);

    assert_eq!(text.matches("\"phase\": \"stream\"").count(), 3, "one report per item: {}", text);
    assert_eq!(text.matches("\"items\": 1").count(), 1, "{}", text);
    assert!(text.contains("\"severity\": \"warning\""), "live warning expected: {}", text);
    assert!(text.contains("not yet defined"), "{}", text);
    assert!(text.contains("\"phase\": \"done\""), "clean EoS compiles: {}", text);
    assert!(text.contains("\"ok\": true"), "{}", text);

    let bytes = std::fs::read(&obj).expect("read object");
    assert!(bytes.len() > 100, "object unexpectedly small");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn client_eos_fail_then_fix_recompiles_on_same_session() {
    let ws = temp_ws();
    let obj = ws.join("out.o");
    let (child, addr, log) = spawn_daemon(&ws, obj.to_str().unwrap());
    let _guard = DaemonGuard(child, log);

    // one streamed session: broken program -> EoS fails -> fix -> EoS compiles
    let mut chunks = chunks_of(&ws, "struct G { }\nimpl G { fn f(self) { self.pow() } }");
    chunks.push_str(EOS_CHUNK);
    chunks.push('\n');
    chunks.push_str(&chunks_of(&ws, "impl G { fn pow(self) {} }"));
    chunks.push_str(EOS_CHUNK);
    chunks.push('\n');
    let stream = ws.join("stream.jsonl");
    std::fs::write(&stream, chunks).unwrap();

    let (ok, text) = run_client(&addr, &stream);
    assert!(ok, "client must exit cleanly: {}", text);

    assert!(text.contains("\"phase\": \"eos\""), "gate on missing symbol: {}", text);
    assert!(text.contains("\"ok\": false"), "EoS failure must be non-ok: {}", text);
    assert!(text.contains("never defined"), "{}", text);
    assert_eq!(text.matches("\"severity\": \"error\"").count(), 1, "promoted to error: {}", text);
    assert!(
        text.contains("\"phase\": \"done\""),
        "the live repair loop must recompile after the fix: {}",
        text
    );
    assert!(text.contains("\"ok\": true"), "{}", text);

    let bytes = std::fs::read(&obj).expect("read object");
    assert!(bytes.len() > 100, "object unexpectedly small");
    let _ = std::fs::remove_dir_all(&ws);
}