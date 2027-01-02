//! S2 supervisor: `Http.serve` runs workers in separate processes and a
//! worker fault is contained (server keeps serving, supervisor restarts).
//!
//! POSIX workers are forked; on Windows workers re-exec this executable with
//! an inherited listener handle, so the server is started as a real process
//! and driven over TCP. Skipped when no C driver is available (like the other
//! native tests).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn clang() -> Option<String> {
    if let Ok(v) = std::env::var("AEGIS_CC") {
        if PathBuf::from(&v).exists() {
            return Some(v);
        }
    }
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(v) = std::env::var(var) {
            let p = PathBuf::from(v).join("bin").join(if cfg!(windows) { "clang.exe" } else { "clang" });
            if p.exists() {
                return Some(p.display().to_string());
            }
        }
    }
    if Command::new("clang").arg("--version").output().is_ok() {
        return Some("clang".to_string());
    }
    None
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-supervisor-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

fn http_get(port: u16, path: &str) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).to_string())
}

struct ServerGuard {
    child: Child,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let pid = self.child.id();
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).output();
        }
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-s", "TERM", "--", &format!("-{pid}")])
                .output();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn supervised_server_survives_worker_fault() {
    let Some(cc) = clang() else {
        eprintln!("skipping supervisor test: clang not found");
        return;
    };
    let compiler = PathBuf::from(env!("CARGO_BIN_EXE_compiler"));
    let root = repo_root();
    let w = temp_dir();
    let port = free_port();
    let src = w.join("server.aegis");
    let exe = w.join(if cfg!(windows) { "server.exe" } else { "server" });
    let log = w.join("server.log");
    std::fs::write(
        &src,
        format!(
            r#"
@module Stress

struct Router {{ }}

impl Router {{
    fn route(self, req: Request) -> Response {{
        if req.path == "/boom" {{
            let xs: List[Int] = []
            return Response {{ status: 200, headers: {{}}, body: str(xs[5]) }}
        }}
        return Response {{ status: 200, headers: {{}}, body: "ok" }}
    }}

    fn handler(self) -> fn(Request) -> Response {{
        return |req: Request| -> Response {{
            let r = Router {{ }}
            return r.route(req)
        }}
    }}
}}

struct Suite {{ }}

impl Suite {{
    fn run(self) -> Int {{
        let http = Http {{ }}
        let router = Router {{ }}
        return http.serve({port}, router.handler())
    }}
}}
"#
        ),
    )
    .unwrap();

    let build = Command::new(&compiler)
        .arg(&src)
        .arg(root.join("stdlib/strbuf.aegis"))
        .arg(root.join("stdlib/net.aegis"))
        .arg(root.join("stdlib/http.aegis"))
        .arg("--emit-exe")
        .arg(&exe)
        .arg("--main")
        .arg("Suite::run")
        .env("AEGIS_CC", &cc)
        .env("AEGIS_RUNTIME", root.join("compiler/runtime/runtime.c"))
        .output()
        .unwrap();
    assert!(build.status.success(), "server build failed: {}", String::from_utf8_lossy(&build.stderr));

    let logf = std::fs::File::create(&log).unwrap();
    let mut cmd = Command::new(&exe);
    cmd.stdout(Stdio::null()).stderr(Stdio::from(logf));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd.spawn().unwrap();
    let _guard = ServerGuard { child };

    let mut up = false;
    for _ in 0..100 {
        if let Some(r) = http_get(port, "/ok") {
            if r.contains("200") && r.contains("ok") {
                up = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(up, "server did not come up on port {port}");

    let boom = http_get(port, "/boom");
    assert!(
        boom.as_deref().map(|r| !r.contains("list index")).unwrap_or(true),
        "boom must not be a normal response: {boom:?}"
    );

    let mut recovered = false;
    for _ in 0..100 {
        if let Some(r) = http_get(port, "/ok") {
            if r.contains("200") && r.contains("ok") {
                recovered = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(recovered, "server did not recover after worker fault");

    std::thread::sleep(Duration::from_millis(300));
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(text.contains("AEGIS FAULT [bounds]"), "worker fault not reported: {text}");
    assert!(text.contains("context: GET /boom"), "request context missing: {text}");
    assert!(text.contains("AEGIS SUPERVISOR:"), "supervisor did not log the restart: {text}");
    let _ = std::fs::remove_dir_all(w);
}
