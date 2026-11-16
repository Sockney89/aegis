//! I7 (LANG_ROADMAP): single-command FFI linking.
//!
//! - mixing .aegis sources with object/archive/C inputs requires --emit-exe;
//! - `-l`/`-L` require --emit-exe;
//! - one invocation links aegis + C source + runtime into a runnable exe;
//! - `-L`/`-l` and `AEGIS_LIBRARY_PATH` resolve static archives (clang +
//!   llvm-ar gated, same skip style as `l1_observable.rs`).

use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("aegis-link-test-{}-{}", std::process::id(), nanos));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn host_triple() -> &'static str {
    if cfg!(windows) {
        "x86_64-pc-windows-msvc"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

fn clang() -> Option<String> {
    if let Ok(v) = std::env::var("AEGIS_CC") {
        if Path::new(&v).exists() {
            return Some(v);
        }
    }
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(v) = std::env::var(var) {
            let p = Path::new(&v)
                .join("bin")
                .join(if cfg!(windows) { "clang.exe" } else { "clang" });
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

fn llvm_ar() -> Option<String> {
    if let Ok(v) = std::env::var("AEGIS_AR") {
        if Path::new(&v).exists() {
            return Some(v);
        }
    }
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(v) = std::env::var(var) {
            let p = Path::new(&v)
                .join("bin")
                .join(if cfg!(windows) { "llvm-ar.exe" } else { "llvm-ar" });
            if p.exists() {
                return Some(p.display().to_string());
            }
        }
    }
    if Command::new("llvm-ar").arg("--version").output().is_ok() {
        return Some("llvm-ar".to_string());
    }
    None
}

const SUITE_SRC: &str = "extern \"C\" fn simple_add(a: Int, b: Int) -> Int\n\
struct Suite { }\n\
impl Suite {\n  fn run(self) -> Int {\n    let sum = simple_add(40, 2)\n\
    if sum != 42 {\n      println(\"fail: \" + str(sum))\n      return 1\n    }\n\
    println(\"link OK\")\n    return 0\n  }\n}\n";

const HELPER_C: &str = "#include <stdint.h>\nint64_t simple_add(int64_t a, int64_t b) {\n  return a + b;\n}\n";

/// clang-compile a C source to an object; returns the .o path.
fn cc_obj(dir: &PathBuf, cc: &str, name: &str, src: &str) -> PathBuf {
    let c = dir.join(format!("{}.c", name));
    std::fs::write(&c, src).unwrap();
    let o = dir.join(format!("{}.o", name));
    let out = Command::new(cc)
        .args([format!("--target={}", host_triple()), "-c".into()])
        .arg(&c)
        .arg("-o")
        .arg(&o)
        .output()
        .expect("run clang");
    assert!(out.status.success(), "clang failed: {}", String::from_utf8_lossy(&out.stderr));
    o
}

/// Archive a helper object under the `-l` name convention for this host:
/// `helper.lib` on COFF, `libhelper.a` on ELF.
fn archive_named(dir: &PathBuf, ar: &str, member: &Path) -> PathBuf {
    let name = if cfg!(windows) { "helper.lib" } else { "libhelper.a" };
    let archive = dir.join(name);
    let out = Command::new(ar)
        .args(["rcs"])
        .arg(&archive)
        .arg(member)
        .output()
        .expect("run llvm-ar");
    assert!(out.status.success(), "ar failed: {}", String::from_utf8_lossy(&out.stderr));
    archive
}

// ---------------------------------------------------------------------------
// usage errors (no C driver needed)
// ---------------------------------------------------------------------------

#[test]
fn mixing_sources_and_objects_requires_emit_exe() {
    let dir = temp_dir();
    let src = dir.join("mix.aegis");
    std::fs::write(&src, SUITE_SRC).unwrap();
    let c = dir.join("helper.c");
    std::fs::write(&c, HELPER_C).unwrap();
    let out = Command::new(compiler()).arg(&src).arg(&c).output().expect("run compiler");
    assert!(!out.status.success(), "mixing without --emit-exe must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("without --emit-exe"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn link_flags_require_emit_exe() {
    let dir = temp_dir();
    let src = dir.join("flags.aegis");
    std::fs::write(&src, SUITE_SRC).unwrap();
    let out = Command::new(compiler()).arg(&src).arg("-lfoo").output().expect("run compiler");
    assert!(!out.status.success(), "-l without --emit-exe must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("link flags (-l/-L) require --emit-exe"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------------------------------------------------------------------------
// single-command FFI link (clang-gated)
// ---------------------------------------------------------------------------

#[test]
fn single_invocation_links_aegis_and_c_source() {
    if clang().is_none() {
        eprintln!("SKIP single_invocation_links_aegis_and_c_source: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: single_invocation_links_aegis_and_c_source: no C driver"); } return;
    }
    let dir = temp_dir();
    let src = dir.join("mix.aegis");
    std::fs::write(&src, SUITE_SRC).unwrap();
    let c = dir.join("helper.c");
    std::fs::write(&c, HELPER_C).unwrap();
    let exe_out = dir.join(if cfg!(windows) { "mix.exe" } else { "mix" });
    let build = Command::new(compiler())
        .arg(&src)
        .arg(&c)
        .arg("--main")
        .arg("Suite::run")
        .arg("--emit-exe")
        .arg(&exe_out)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe_out).output().expect("run exe");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "link OK");
    assert_eq!(run.status.code(), Some(0));
}

#[test]
fn dash_l_searches_dash_l_dirs() {
    let Some(cc) = clang() else {
        eprintln!("SKIP dash_l_searches_dash_l_dirs: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: dash_l_searches_dash_l_dirs: no C driver"); } return;
    };
    let Some(ar) = llvm_ar() else {
        eprintln!("SKIP dash_l_searches_dash_l_dirs: no llvm-ar"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: dash_l_searches_dash_l_dirs: no llvm-ar"); } return;
    };
    let dir = temp_dir();
    let member = cc_obj(&dir, &cc, "helper", HELPER_C);
    archive_named(&dir, &ar, &member);
    let src = dir.join("arch.aegis");
    std::fs::write(&src, SUITE_SRC).unwrap();
    let exe_out = dir.join(if cfg!(windows) { "arch.exe" } else { "arch" });
    let build = Command::new(compiler())
        .arg(&src)
        .arg("--main")
        .arg("Suite::run")
        .arg("-L")
        .arg(&dir)
        .arg("-lhelper")
        .arg("--emit-exe")
        .arg(&exe_out)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe_out).output().expect("run exe");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "link OK");
}

#[test]
fn aegis_library_path_locates_lib_for_dash_l() {
    let Some(cc) = clang() else {
        eprintln!("SKIP aegis_library_path_locates_lib_for_dash_l: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: aegis_library_path_locates_lib_for_dash_l: no C driver"); } return;
    };
    let Some(ar) = llvm_ar() else {
        eprintln!("SKIP aegis_library_path_locates_lib_for_dash_l: no llvm-ar"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: aegis_library_path_locates_lib_for_dash_l: no llvm-ar"); } return;
    };
    let dir = temp_dir();
    let member = cc_obj(&dir, &cc, "helper", HELPER_C);
    archive_named(&dir, &ar, &member);
    let src = dir.join("env.aegis");
    std::fs::write(&src, SUITE_SRC).unwrap();
    let exe_out = dir.join(if cfg!(windows) { "env.exe" } else { "env" });
    let build = Command::new(compiler())
        .env("AEGIS_LIBRARY_PATH", &dir)
        .arg(&src)
        .arg("--main")
        .arg("Suite::run")
        .arg("-lhelper")
        .arg("--emit-exe")
        .arg(&exe_out)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe_out).output().expect("run exe");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "link OK");
}

#[test]
fn pure_link_mode_accepts_dash_l() {
    let Some(cc) = clang() else {
        eprintln!("SKIP pure_link_mode_accepts_dash_l: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: pure_link_mode_accepts_dash_l: no C driver"); } return;
    };
    let Some(ar) = llvm_ar() else {
        eprintln!("SKIP pure_link_mode_accepts_dash_l: no llvm-ar"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: pure_link_mode_accepts_dash_l: no llvm-ar"); } return;
    };
    let dir = temp_dir();
    let member = cc_obj(&dir, &cc, "helper", HELPER_C);
    archive_named(&dir, &ar, &member);
    let main_c = dir.join("ref.c");
    std::fs::write(
        &main_c,
        "extern long long simple_add(long long, long long);\n\
         int aegis_main(void) { return simple_add(40, 2) == 42 ? 0 : 1; }\n",
    )
    .unwrap();
    let exe_out = dir.join(if cfg!(windows) { "pure.exe" } else { "pure" });
    let build = Command::new(compiler())
        .arg(&main_c)
        .arg("-L")
        .arg(&dir)
        .arg("-lhelper")
        .arg("--emit-exe")
        .arg(&exe_out)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let run = Command::new(&exe_out).output().expect("run exe");
    assert_eq!(run.status.code(), Some(0));
}