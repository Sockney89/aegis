//! L1 (LANG_ROADMAP): observable programs.
//!
//! - codegen: the bare `loop { ... break }` form lowers to well-formed IR
//!   (guards a latent pre-existing bug where `%entry` lost its terminator);
//! - IO builtins (`print`/`println`/`str`/`argc`/`arg`) and `String +` concat
//!   are emitted;
//! - `--emit-exe` links a runnable native binary and it produces the expected
//!   stdout (skipped when no C driver is present).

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
    let d = std::env::temp_dir().join(format!("aegis-l1-test-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// First two bytes of a host-native object: COFF x86-64 machine id on Windows,
/// the ELF magic `\x7fE` on Linux.
fn host_obj_magic() -> [u8; 2] {
    if cfg!(windows) {
        [0x64, 0x86]
    } else {
        [0x7f, 0x45]
    }
}

fn compile_to(dir: &PathBuf, name: &str, src: &str, flag: &str, extra: &[&str]) -> Result<PathBuf, String> {
    let file = dir.join(format!("{}.aegis", name));
    std::fs::write(&file, src).unwrap();
    let out = dir.join(format!("{}.o", name));
    let mut cmd = Command::new(compiler());
    cmd.arg(&file).arg(flag).arg(&out);
    for e in extra {
        cmd.arg(e);
    }
    let res = cmd.output().expect("run compiler");
    if !res.status.success() {
        return Err(String::from_utf8_lossy(&res.stderr).to_string());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// codegen (no C driver needed): the infinite-loop lowering is well-formed
// ---------------------------------------------------------------------------

#[test]
fn infinite_loop_lowers_to_verified_ir() {
    let dir = temp_dir();
    // Bare `loop { ... break }` + continue: previously orphaned %entry.
    let src = "struct C { }\nimpl C {\n  fn run(mut self) -> Int {\n    let mut i = 0\n    loop {\n      if i >= 3 { break }\n      i = i + 1\n      if i == 2 { continue }\n    }\n    return i\n  }\n}\n";
    let obj = compile_to(&dir, "infloop", src, "--emit-obj", &[])
        .expect("infinite loop must compile to a verified object");
    assert_eq!(&std::fs::read(&obj).unwrap()[0..2], &host_obj_magic());
}

#[test]
fn io_builtins_lower() {
    let dir = temp_dir();
    let src = "struct B { }\nimpl B {\n  fn run(mut self) {\n    println(\"x=\" + str(1))\n    print(arg(argc() - 1))\n  }\n}\n";
    let obj = compile_to(&dir, "io", src, "--emit-obj", &[])
        .expect("io builtins must compile");
    assert_eq!(&std::fs::read(&obj).unwrap()[0..2], &host_obj_magic());
}

// ---------------------------------------------------------------------------
// full pipeline: --emit-exe produces a runnable binary (clang-gated)
// ---------------------------------------------------------------------------

#[test]
fn emit_exe_runs_and_prints() {
    let dir = temp_dir();
    let file = dir.join("hello.aegis");
    std::fs::write(
        &file,
        "struct Greeter { }\nimpl Greeter {\n  fn main(self) -> Int {\n    println(\"hi \" + str(2 + 3))\n    return 7\n  }\n}\n",
    )
    .unwrap();
    let exe = dir.join("hello.exe");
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
        eprintln!("SKIP emit_exe_runs_and_prints: no C driver available ({})", stderr.trim());
        return;
    }
    assert!(
        build.status.success(),
        "emit-exe failed: {}{}",
        String::from_utf8_lossy(&build.stdout),
        stderr
    );

    let run = Command::new(&exe).output().expect("run produced exe");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "hi 5",
        "unexpected program output"
    );
    assert_eq!(run.status.code(), Some(7), "main's Int becomes the exit code");
}


#[test]
fn emit_exe_match_forms() {
    // Bool/String literal patterns, A | B alternatives, and _ catch-all.
    let src = "struct C { }\nimpl C {\n  fn tier(self, k: Int) -> Int {\n    match k {\n      1 | 2 | 3 => { return 10 }\n      _ => { return 20 }\n    }\n  }\n  fn main(self) -> Int {\n    println(str(self.tier(2)) + \",\" + str(self.tier(9)))\n    return 0\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("match.exe.aegis");
    std::fs::write(&file, src).unwrap();
    let exe = dir.join("match.exe");
    let build = Command::new(compiler()).arg(&file).arg("--emit-exe").arg(&exe).output().expect("build");
    let stderr = String::from_utf8_lossy(&build.stderr).to_string();
    if !build.status.success() && (stderr.contains("no C driver") || stderr.contains("runtime.c not found")) {
        eprintln!("SKIP emit_exe_match_forms: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_exe_match_forms: no C driver"); } return;
    }
    assert!(build.status.success(), "build failed: {}{}", String::from_utf8_lossy(&build.stdout), stderr);
    let run = Command::new(&exe).output().expect("run");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "10,20");
}


#[test]
fn emit_exe_const_globals() {
    let src = "const STEP = 3\nstruct T { }\nimpl T {\n  fn main(self) -> Int {\n    let mut n = 0\n    loop i in 0..4 { n += STEP }\n    println(\"n=\" + str(n))\n    return 0\n  }\n}\n";
    let dir = temp_dir();
    let file = dir.join("const.aegis");
    std::fs::write(&file, src).unwrap();
    let exe = dir.join("const.exe");
    let build = Command::new(compiler()).arg(&file).arg("--emit-exe").arg(&exe).output().expect("build");
    let stderr = String::from_utf8_lossy(&build.stderr).to_string();
    if !build.status.success() && (stderr.contains("no C driver") || stderr.contains("runtime.c not found")) {
        eprintln!("SKIP emit_exe_const_globals: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_exe_const_globals: no C driver"); } return;
    }
    assert!(build.status.success(), "build failed: {}{}", String::from_utf8_lossy(&build.stdout), stderr);
    let run = Command::new(&exe).output().expect("run");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "n=12");
}
