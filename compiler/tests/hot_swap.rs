use std::path::{Path, PathBuf};
use std::process::Command;

const ECDSA_VECTOR_CONTENT: &str = "Aegis H5 ECDSA P-256 test vector\n";
const ECDSA_VECTOR_SHA256: &str = "7d862a0820fd47215541d6396dfce4c77192174d98682f17bf74f5a0076778d0";
const ECDSA_VECTOR_PUB: &str = "0436a14d339d3bef4723afe21425c0b8ff37944194df0daff6a3b637455b8eb470232cd3a0fe67c451818eceae64fa7bde2f72356b9239474f90cb9fe3f66a7489";
const ECDSA_VECTOR_SIG: &str = "cdffcacbf1e498c1189cdca3bde0fbd52db55ed57abe86bcb91ac021433d13f4277bc1421491b87cb11cbafb0611355ebf9a38998b860d9bc1e083d802a7e212";
const HMAC_TEST_KEY_HEX: &str = "746573742d6b6579"; /* "test-key" */

fn temp_dir() -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("aegis-hotswap-{}-{}-{}", std::process::id(), nanos, n));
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
    assert!(stdout.contains("rollback=-5"), "stdout: {stdout}");
    assert!(stdout.contains("p3=0"), "stdout: {stdout}");
    let _ = std::fs::remove_dir_all(w);
}

fn build_module(compiler: &Path, cc: &str, src: &Path, out: &Path) {
    let r = run(
        &compiler.to_path_buf(),
        &[
            src.display().to_string(),
            "--emit-dylib".into(),
            out.display().to_string(),
        ],
        &[("AEGIS_CC", cc.to_string())],
    );
    assert!(r.status.success(), "module build failed: {}", String::from_utf8_lossy(&r.stderr));
}

fn build_host(compiler: &Path, root: &Path, cc: &str, src: &Path, out: &Path) {
    let r = run(
        &compiler.to_path_buf(),
        &[
            src.display().to_string(),
            root.join("stdlib/module.aegis").display().to_string(),
            "--emit-exe".into(),
            out.display().to_string(),
            "--main".into(),
            "Suite::run".into(),
        ],
        &[
            ("AEGIS_CC", cc.to_string()),
            ("AEGIS_RUNTIME", root.join("compiler/runtime/runtime.c").display().to_string()),
        ],
    );
    assert!(r.status.success(), "host build failed: {}", String::from_utf8_lossy(&r.stderr));
}

fn host_run(exe: &Path, args: &[&str], envs: &[(&str, String)]) -> String {
    let mut cmd = Command::new(exe);
    for a in args {
        cmd.arg(a);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "host run failed: {stdout}\n{stderr}");
    stdout
}

const HOST_SRC: &str = r#"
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
        let m = Module { }
        let cmd = arg(1)
        if cmd == "verify" {
            println("v=" + str(m.verify(arg(2))))
            return 0
        }
        if cmd == "sign" {
            let mut content = ""
            match read_file(arg(2)) {
                ok(s) => { content = s }
                err(e) => { return 1 }
            }
            let mac = hmac_sha256("test-key", content)
            let wr = write_file(arg(2) + ".sig", "aegis-sig-v1 alg=hmac-sha256 keyid=dev1 sig=" + mac)
            println("signed")
            return 0
        }
        if cmd == "audit" {
            m.audit(arg(2), "evil" + chr(10) + "injected", 7)
            println("audited")
            return 0
        }
        let id = spawn Counter { value: 0 }
        if cmd == "swap" {
            let r = m.actor_hot_swap(actor_id(id), arg(2))
            println("r=" + str(r))
        }
        if cmd == "downgrade" {
            let r1 = m.actor_hot_swap(actor_id(id), arg(2))
            let r2 = m.actor_hot_swap(actor_id(id), arg(3))
            println("r1=" + str(r1) + " r2=" + str(r2))
        }
        send(id, Bump(1))
        return 0
    }
}
"#;

fn write_module_src(w: &Path, name: &str, version: i64, init: i64) -> PathBuf {
    let p = w.join(format!("{name}.aegis"));
    std::fs::write(
        &p,
        format!(
            r#"
export fn aegis_swap_version() -> Int {{ return {version} }}
export fn aegis_swap_init(ctx: Int) -> Int {{ return {init} }}
export fn aegis_swap_migrate(old_state: Int) -> Int {{ return old_state }}
"#
        ),
    )
    .unwrap();
    p
}

#[test]
fn module_verify_checks_hmac_and_ecdsa() {
    let Some(cc) = clang() else {
        eprintln!("skipping module-verify test: clang not found");
        return;
    };
    let compiler = PathBuf::from(env!("CARGO_BIN_EXE_compiler"));
    let root = root();
    let w = temp_dir();
    let host = w.join("host.aegis");
    let exe = w.join(if cfg!(windows) { "host.exe" } else { "host" });
    std::fs::write(&host, HOST_SRC).unwrap();
    build_host(&compiler, &root, &cc, &host, &exe);

    let keyring = w.join("trusted.keys");
    std::fs::write(
        &keyring,
        format!(
            "hmac-sha256 dev1 {HMAC_TEST_KEY_HEX}\necdsa-p256-sha256 release {ECDSA_VECTOR_PUB}\n"
        ),
    )
    .unwrap();
    let kr = keyring.display().to_string();

    let vector = w.join("vector.dll");
    std::fs::write(&vector, ECDSA_VECTOR_CONTENT).unwrap();
    std::fs::write(
        vector.with_extension("dll.sig"),
        format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={ECDSA_VECTOR_SIG}\n"),
    )
    .unwrap();
    let v = vector.display().to_string();
    let out = host_run(&exe, &["verify", &v], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=0"), "ECDSA vector should verify: {out}");

    std::fs::write(&vector, format!("{ECDSA_VECTOR_CONTENT}x")).unwrap();
    let out = host_run(&exe, &["verify", &v], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "tampered vector must fail: {out}");
    std::fs::write(&vector, ECDSA_VECTOR_CONTENT).unwrap();

    let mut bad_sig = ECDSA_VECTOR_SIG.to_string();
    bad_sig.replace_range(0..1, if bad_sig.starts_with('c') { "d" } else { "c" });
    std::fs::write(
        vector.with_extension("dll.sig"),
        format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={bad_sig}\n"),
    )
    .unwrap();
    let out = host_run(&exe, &["verify", &v], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "wrong ECDSA signature must fail: {out}");

    std::fs::write(
        vector.with_extension("dll.sig"),
        format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={ECDSA_VECTOR_SIG}\n"),
    )
    .unwrap();
    let unsigned = w.join("unsigned.dll");
    std::fs::write(&unsigned, ECDSA_VECTOR_CONTENT).unwrap();
    let u = unsigned.display().to_string();
    let out = host_run(&exe, &["verify", &u], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "unsigned module is not verified: {out}");

    std::fs::write(
        unsigned.with_extension("dll.sig"),
        format!("{ECDSA_VECTOR_SHA256}\n"),
    )
    .unwrap();
    let out = host_run(&exe, &["verify", &u], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "legacy checksum is integrity only, not authenticity: {out}");
    std::fs::remove_file(unsigned.with_extension("dll.sig")).unwrap();

    let hmac = w.join("hmac.dll");
    std::fs::write(&hmac, b"hmac signed module bytes\x00\x01\x02").unwrap();
    let h = hmac.display().to_string();
    let out = host_run(&exe, &["sign", &h], &[]);
    assert!(out.contains("signed"), "signer failed: {out}");
    let out = host_run(&exe, &["verify", &h], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=0"), "HMAC signature should verify: {out}");
    std::fs::write(&hmac, b"hmac signed module bytes\x00\x01\x03").unwrap();
    let out = host_run(&exe, &["verify", &h], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "tampered HMAC module must fail: {out}");

    let out = host_run(&exe, &["verify", &v], &[("AEGIS_TRUSTED_KEYS", w.join("missing.keys").display().to_string())]);
    assert!(out.contains("v=-1"), "signature without a key ring cannot verify: {out}");

    let sig = vector.with_extension("dll.sig");
    let cases: Vec<(String, String)> = vec![
        ("wrong keyid".into(), format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=unknown sig={ECDSA_VECTOR_SIG}\n")),
        ("algorithm/key mismatch".into(), format!("aegis-sig-v1 alg=hmac-sha256 keyid=release sig={ECDSA_VECTOR_SIG}\n")),
        ("missing sig field".into(), "aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release\n".into()),
        ("unknown field".into(), format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={ECDSA_VECTOR_SIG} extra=1\n")),
        ("short sig".into(), "aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig=abcd\n".into()),
        ("non-hex sig".into(), format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={}\n", "z".repeat(128))),
        ("unknown algorithm".into(), format!("aegis-sig-v1 alg=rsa-sha1 keyid=release sig={ECDSA_VECTOR_SIG}\n")),
    ];
    for (label, content) in cases {
        std::fs::write(&sig, content).unwrap();
        let out = host_run(&exe, &["verify", &v], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
        assert!(out.contains("v=-1"), "{label} must fail: {out}");
    }
    std::fs::write(&sig, format!("aegis-sig-v1 alg=ecdsa-p256-sha256 keyid=release sig={ECDSA_VECTOR_SIG}\n")).unwrap();

    let txt = w.join("vector.txt");
    std::fs::write(&txt, ECDSA_VECTOR_CONTENT).unwrap();
    let out = host_run(&exe, &["verify", &txt.display().to_string()], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "non-module extension rejected: {out}");

    let traversal = format!("{}/../{}/vector.dll", w.display(), w.file_name().unwrap().to_string_lossy());
    let out = host_run(&exe, &["verify", &traversal], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "traversal path rejected: {out}");

    let out = host_run(&exe, &["verify", &w.display().to_string()], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "directory rejected: {out}");

    let missing = w.join("missing.dll").display().to_string();
    let out = host_run(&exe, &["verify", &missing], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("v=-1"), "missing module rejected: {out}");

    #[cfg(unix)]
    {
        let link = w.join("link.dll");
        std::os::unix::fs::symlink(&vector, &link).unwrap();
        let out = host_run(&exe, &["verify", &link.display().to_string()], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
        assert!(out.contains("v=-1"), "symlinked module rejected: {out}");
    }

    let _ = std::fs::remove_dir_all(w);
}

#[test]
fn actor_hot_swap_enforces_trust_policy_and_audits() {
    let Some(cc) = clang() else {
        eprintln!("skipping hot-swap policy test: clang not found");
        return;
    };
    let compiler = PathBuf::from(env!("CARGO_BIN_EXE_compiler"));
    let root = root();
    let w = temp_dir();
    let host = w.join("host.aegis");
    let exe = w.join(if cfg!(windows) { "host.exe" } else { "host" });
    std::fs::write(&host, HOST_SRC).unwrap();
    build_host(&compiler, &root, &cc, &host, &exe);

    let mod_ext = if cfg!(windows) { "dll" } else { "so" };
    let v1 = w.join(format!("v1.{mod_ext}"));
    let v2 = w.join(format!("v2.{mod_ext}"));
    let initfail = w.join(format!("initfail.{mod_ext}"));
    build_module(&compiler, &cc, &write_module_src(&w, "v1", 1, 0), &v1);
    build_module(&compiler, &cc, &write_module_src(&w, "v2", 2, 0), &v2);
    build_module(&compiler, &cc, &write_module_src(&w, "initfail", 3, 1), &initfail);

    let keyring = w.join("trusted.keys");
    std::fs::write(&keyring, format!("hmac-sha256 dev1 {HMAC_TEST_KEY_HEX}\n")).unwrap();
    let kr = keyring.display().to_string();
    let v1s = v1.display().to_string();
    let v2s = v2.display().to_string();

    let out = host_run(&exe, &["swap", &v1s], &[]);
    assert!(out.contains("r=0"), "unsigned allowed without a key ring: {out}");
    assert!(out.contains("counter 0"), "dispatch after swap: {out}");

    let out = host_run(&exe, &["swap", &v1s], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("r=-2"), "unsigned denied when a key ring exists: {out}");
    assert!(out.contains("counter 0"), "dispatch survives a denied swap: {out}");

    let out = host_run(
        &exe,
        &["swap", &v1s],
        &[("AEGIS_TRUSTED_KEYS", kr.clone()), ("AEGIS_ALLOW_UNSIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r=0"), "explicit unsigned opt-out: {out}");

    let out = host_run(
        &exe,
        &["swap", &v1s],
        &[("AEGIS_REQUIRE_SIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r=-2"), "explicit signed requirement without keys: {out}");

    let signed = w.join(format!("signed.{mod_ext}"));
    std::fs::copy(&v1, &signed).unwrap();
    let ss = signed.display().to_string();
    let out = host_run(&exe, &["sign", &ss], &[]);
    assert!(out.contains("signed"), "signer failed: {out}");
    let out = host_run(&exe, &["swap", &ss], &[("AEGIS_TRUSTED_KEYS", kr.clone())]);
    assert!(out.contains("r=0"), "HMAC-signed swap: {out}");
    assert!(out.contains("counter 0"), "dispatch after signed swap: {out}");

    std::fs::write(&signed, b"tampered").unwrap();
    let out = host_run(
        &exe,
        &["swap", &ss],
        &[("AEGIS_TRUSTED_KEYS", kr.clone()), ("AEGIS_ALLOW_UNSIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r=-2"), "tampered signature is never bypassed: {out}");

    let out = host_run(
        &exe,
        &["downgrade", &v2s, &v1s],
        &[("AEGIS_ALLOW_UNSIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r1=0"), "upgrade allowed: {out}");
    assert!(out.contains("r2=-6"), "downgrade rejected: {out}");

    let ifs = initfail.display().to_string();
    let out = host_run(
        &exe,
        &["swap", &ifs],
        &[("AEGIS_ALLOW_UNSIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r=-4"), "init failure rolls back: {out}");
    assert!(out.contains("counter 0"), "dispatch after init failure: {out}");

    let ws = w.join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let wss = ws.display().to_string();
    let out = host_run(
        &exe,
        &["swap", &v1s],
        &[("AEGIS_WORKSPACE", wss.clone()), ("AEGIS_ALLOW_UNSIGNED_MODULES", "1".into())],
    );
    assert!(out.contains("r=0"), "audited swap: {out}");
    let log = std::fs::read_to_string(ws.join(".aegis/swap_audit.log")).unwrap();
    assert!(log.contains("actor=0"), "audit actor: {log}");
    assert!(log.contains("reason=ok"), "audit success reason: {log}");

    let out = host_run(&exe, &["audit", &wss], &[]);
    assert!(out.contains("audited"), "audit call: {out}");
    let log = std::fs::read_to_string(ws.join(".aegis/swap_audit.log")).unwrap();
    assert!(log.contains("evil_injected"), "newline sanitized: {log}");
    assert!(!log.contains("evil\ninjected"), "raw newline must not reach the log: {log}");

    let _ = std::fs::remove_dir_all(w);
}
