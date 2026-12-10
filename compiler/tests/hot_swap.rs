use std::path::PathBuf;
use std::process::Command;

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-hotswap-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap();
    d
}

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

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn run(exe: &PathBuf, args: &[String], envs: &[(&str, String)]) -> std::process::Output {
    let mut cmd = Command::new(exe);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to run")
}

#[test]
fn actor_hot_swap_rolls_back_failed_migration() {
    let Some(cc) = clang() else {
        eprintln!("skipping hot-swap test: clang not found");
        return;
    };
    let compiler = PathBuf::from(env!("CARGO_BIN_EXE_compiler"));
    let root = root();
    let w = temp_dir();

    let ok_mod = w.join("ok_mod.aegis");
    let fail_mod = w.join("fail_mod.aegis");
    let host = w.join("host.aegis");
    std::fs::write(
        &ok_mod,
        r#"
export fn aegis_swap_version() -> Int { return 1 }
export fn aegis_swap_init(ctx: Int) -> Int { return 0 }
export fn aegis_swap_migrate(old_state: Int) -> Int { return old_state }
"#,
    )
    .unwrap();
    std::fs::write(
        &fail_mod,
        r#"
export fn aegis_swap_version() -> Int { return 2 }
export fn aegis_swap_init(ctx: Int) -> Int { return 0 }
export fn aegis_swap_migrate(old_state: Int) -> Int { return 0 }
"#,
    )
    .unwrap();
    std::fs::write(
        &host,
        r#"
@module Stress

actor Counter {
    mut value: Int
}

impl Counter {
    fn create() -> Int {
        on Bump(amount: Int) {
            println("counter " + str(self.value))
            self.value = self.value + amount
        }
        return 0
    }
}

struct Suite {}

impl Suite {
    fn run(self) -> Int {
        let id = spawn Counter { value: 0 }
        let m = Module { }
        let ok_path = arg(1)
        let fail_path = arg(2)
        let p1 = m.actor_hot_swap(actor_id(id), ok_path)
        println("p1=" + str(p1))
        send(id, Bump(1))
        let p2 = m.actor_hot_swap(actor_id(id), fail_path)
        println("rollback=" + str(p2))
        send(id, Bump(1))
        let p3 = m.actor_hot_swap(actor_id(id), ok_path)
        println("p3=" + str(p3))
        return 0
    }
}
"#,
    )
    .unwrap();

    let mod_ext = if cfg!(windows) { "dll" } else { "so" };
    let ok_so = w.join(format!("ok.{mod_ext}"));
    let fail_so = w.join(format!("fail.{mod_ext}"));
    let exe = w.join(if cfg!(windows) { "host.exe" } else { "host" });

    let build_env = vec![("AEGIS_CC", cc.clone())];
    let ok = run(
        &compiler,
        &[
            ok_mod.display().to_string(),
            "--emit-dylib".into(),
            ok_so.display().to_string(),
        ],
        &build_env,
    );
    assert!(ok.status.success(), "ok module build failed: {}", String::from_utf8_lossy(&ok.stderr));
    let ok = run(
        &compiler,
        &[
            fail_mod.display().to_string(),
            "--emit-dylib".into(),
            fail_so.display().to_string(),
        ],
        &build_env,
    );
    assert!(ok.status.success(), "fail module build failed: {}", String::from_utf8_lossy(&ok.stderr));

    let host_build = run(
        &compiler,
        &[
            host.display().to_string(),
            root.join("stdlib/module.aegis").display().to_string(),
            "--emit-exe".into(),
            exe.display().to_string(),
            "--main".into(),
            "Suite::run".into(),
        ],
        &[
            ("AEGIS_CC", cc),
            ("AEGIS_RUNTIME", root.join("compiler/runtime/runtime.c").display().to_string()),
        ],
    );
    assert!(
        host_build.status.success(),
        "host build failed: {}",
        String::from_utf8_lossy(&host_build.stderr)
    );

    let out = Command::new(exe)
        .arg(ok_so.display().to_string())
        .arg(fail_so.display().to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "host run failed: {stdout}\n{stderr}");
    assert!(stdout.contains("p1=0"), "stdout: {stdout}");
    assert!(stdout.contains("rollback=-1"), "stdout: {stdout}");
    assert!(stdout.contains("p3=0"), "stdout: {stdout}");
    let _ = std::fs::remove_dir_all(w);
}
