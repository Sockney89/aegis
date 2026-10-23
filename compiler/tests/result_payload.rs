//! Aggregate payloads in `Result`/`Option` must survive the round-trip.
//!
//! A struct payload was boxed into a stack `entry_alloca` in the builder's
//! frame, so the slot read back a dangling pointer: every field but the first
//! came back as garbage. The box is now heap allocated.
//!
//! The second test pins the matching semantic rule: a call to a user-defined
//! struct method is type-checked against the method's own parameter list, so
//! a wrong argument type is a semantic error instead of invalid IR.

use std::path::PathBuf;
use std::process::Command;

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-result-payload-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PAYLOAD_SRC: &str = r#"
struct Rec {
    a: Int
    b: Int
}

struct Mixed {
    n: Int
    s: Str
}

struct Maker {}

impl Maker {
    fn two(self) -> Result[Rec, Str] {
        return ok(Rec { a: 11, b: 22 })
    }
    fn mixed(self) -> Result[Mixed, Str] {
        return ok(Mixed { n: 33, s: "bee" })
    }
    fn bad(self) -> Result[Rec, Str] {
        return err("nope")
    }
}

struct Main {}

impl Main {
    fn main(self) -> Int {
        let m = Maker {}
        match m.two() {
            ok(r) => { println(str(r.a) + "," + str(r.b)) }
            err(e) => { println("err") }
        }
        match m.mixed() {
            ok(r) => { println(str(r.n) + "," + r.s) }
            err(e) => { println("err") }
        }
        match m.bad() {
            ok(r) => { println("unexpected") }
            err(e) => { println(e) }
        }
        return 0
    }
}
"#;

#[test]
fn result_struct_payload_keeps_every_field() {
    let dir = temp_dir();
    let file = dir.join("payload.aegis");
    std::fs::write(&file, PAYLOAD_SRC).unwrap();
    let exe = dir.join("payload.exe");
    let build = Command::new(compiler())
        .arg(&file)
        .arg("--emit-exe")
        .arg(&exe)
        .output()
        .expect("run compiler --emit-exe");
    let stderr = String::from_utf8_lossy(&build.stderr).to_string();
    if !build.status.success()
        && (stderr.contains("no C driver") || stderr.contains("runtime.c not found"))
    {
        eprintln!("SKIP result_struct_payload_keeps_every_field: no C driver ({})", stderr.trim());
        return;
    }
    assert!(
        build.status.success(),
        "emit-exe failed: {}{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );

    let run = Command::new(&exe).output().expect("run produced exe");
    let out = String::from_utf8_lossy(&run.stdout);
    let lines: Vec<&str> = out.trim().lines().collect();
    assert_eq!(lines.len(), 3, "unexpected output: {:?}", out);
    assert_eq!(lines[0], "11,22", "int struct payload lost a field");
    assert_eq!(lines[1], "33,bee", "mixed struct payload lost a field");
    assert_eq!(lines[2], "nope", "err payload lost its string");
}

#[test]
fn struct_method_arg_type_is_checked() {
    let dir = temp_dir();
    let file = dir.join("argtype.aegis");
    std::fs::write(
        &file,
        "struct S {}\nimpl S {\n  fn f(self, x: Str) -> Empty {\n  }\n}\nstruct T {}\nimpl T {\n  fn main(self) -> Int {\n    let s = S {}\n    s.f(42)\n    return 0\n  }\n}\n",
    )
    .unwrap();
    let obj = dir.join("argtype.o");
    let build = Command::new(compiler())
        .arg(&file)
        .arg("--emit-obj")
        .arg(&obj)
        .output()
        .expect("run compiler --emit-obj");
    assert!(
        !build.status.success(),
        "a struct method call with a wrong argument type must not compile"
    );
    let stderr = String::from_utf8_lossy(&build.stderr).to_string();
    assert!(
        stderr.contains("expected Str, got Int"),
        "diagnostic should name the expected and actual type: {}",
        stderr.trim()
    );
}
