//! I8 (LANG_ROADMAP): `export fn` + C library emission.
//!
//! - `--emit-lib` writes a static archive (`.lib` on COFF, `.a` on ELF);
//! - `--emit-dylib` links runtime.c in and writes a shared library
//!   (`.dll` + import `.lib` on Windows, `.so` on ELF);
//! - exported symbols keep their exact Aegis names and a scalar C ABI
//!   (`int64_t`/`double`/`_Bool` and the sized widths), so a C host can call
//!   them without name mangling.
//! - clang (and llvm-dlltool on Windows) gated, same skip style as
//!   `link_cli.rs`.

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
    let d = std::env::temp_dir().join(format!("aegis-emitlib-{}-{}", std::process::id(), nanos));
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

const LIB_SRC: &str = "extern \"C\" fn simple_multiply(a: Int, b: Int) -> Int\n\
struct Calc { factor: Int }\n\
impl Calc {\n  fn apply(self, x: Int) -> Int {\n    return x * self.factor\n  }\n}\n\
export fn aegis_add(a: Int, b: Int) -> Int {\n  return a + b\n}\n\
export fn aegis_scale(x: Int) -> Int {\n  let c = Calc { factor: simple_multiply(2, 3) }\n  return c.apply(x)\n}\n";

const HELPER_C: &str = "#include <stdint.h>\n\
int64_t simple_multiply(int64_t a, int64_t b) { return a * b; }\n";

const HOST_C: &str = "#include <stdint.h>\n\
#include <stdio.h>\n\
extern int64_t aegis_add(int64_t a, int64_t b);\n\
extern int64_t aegis_scale(int64_t x);\n\
int main(void) {\n\
  if (aegis_add(20, 22) != 42) { printf(\"aegis_add failed\\n\"); return 1; }\n\
  if (aegis_scale(7) != 42) { printf(\"aegis_scale failed\\n\"); return 2; }\n\
  printf(\"export lib OK\\n\");\n\
  return 0;\n}\n";

fn cc_obj(dir: &Path, cc: &str, name: &str, src: &str) -> PathBuf {
    let c = dir.join(format!("{}.c", name));
    std::fs::write(&c, src).unwrap();
    cc_obj_path(dir, cc, name, &c)
}

fn cc_obj_path(dir: &Path, cc: &str, name: &str, c: &Path) -> PathBuf {
    let o = dir.join(format!("{}.o", name));
    let out = Command::new(cc)
        .args([format!("--target={}", host_triple()), "-c".into()])
        .arg(c)
        .arg("-o")
        .arg(&o)
        .output()
        .expect("run clang");
    assert!(out.status.success(), "clang failed: {}", String::from_utf8_lossy(&out.stderr));
    o
}

// ---------------------------------------------------------------------------
// usage errors (no C driver needed)
// ---------------------------------------------------------------------------

#[test]
fn link_flags_require_emit_exe_or_dylib() {
    let dir = temp_dir();
    let src = dir.join("flags.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let out = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .arg("-lfoo")
        .output()
        .expect("run compiler");
    assert!(!out.status.success(), "-l with --emit-lib must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("link flags (-l/-L) require --emit-exe or --emit-dylib"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn link_mode_rejects_emit_lib() {
    let dir = temp_dir();
    let src = dir.join("mixed.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let c = dir.join("host.c");
    std::fs::write(&c, HOST_C).unwrap();
    let out = Command::new(compiler())
        .arg(&c)
        .arg("--emit-lib")
        .output()
        .expect("run compiler");
    assert!(!out.status.success(), "link mode with --emit-lib must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("link mode"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn non_scalar_export_is_rejected() {
    let dir = temp_dir();
    let src = dir.join("bad.aegis");
    std::fs::write(
        &src,
        "export fn aegis_greet(name: String) -> Int {\n  return 1\n}\n",
    )
    .unwrap();
    let out = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .arg(dir.join("bad.lib"))
        .output()
        .expect("run compiler");
    assert!(!out.status.success(), "String export param must fail");
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        err.contains("export fn 'aegis_greet' param 'name' must be a C-marshalable scalar"),
        "unexpected stderr: {}",
        err
    );
}

#[test]
fn duplicate_export_is_rejected() {
    let dir = temp_dir();
    let src = dir.join("dup.aegis");
    std::fs::write(
        &src,
        "export fn aegis_add(a: Int) -> Int {\n  return a\n}\n\
         export fn aegis_add(a: Int, b: Int) -> Int {\n  return a\n}\n",
    )
    .unwrap();
    let out = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .arg(dir.join("dup.lib"))
        .output()
        .expect("run compiler");
    assert!(!out.status.success(), "duplicate export must fail");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("redeclared with a different signature"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------------------------------------------------------------------------
// static library (llvm-ar gated)
// ---------------------------------------------------------------------------

#[test]
fn emit_lib_writes_archive_with_exact_symbol_names() {
    if llvm_ar().is_none() {
        eprintln!("SKIP emit_lib_writes_archive_with_exact_symbol_names: no llvm-ar"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_lib_writes_archive_with_exact_symbol_names: no llvm-ar"); } return;
    }
    let Some(ar) = llvm_ar() else { return };
    let dir = temp_dir();
    let src = dir.join("lib.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let archive = dir.join(if cfg!(windows) { "lib.lib" } else { "lib.a" });
    let build = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .arg(&archive)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    assert!(archive.exists(), "archive written");

    let members = Command::new(&ar)
        .arg("t")
        .arg(&archive)
        .output()
        .expect("run llvm-ar t");
    assert!(members.status.success(), "ar t failed");
    let listing = String::from_utf8_lossy(&members.stdout).to_string();
    assert!(
        listing.contains("aegis_member.o") || listing.contains("aegis_member.obj"),
        "archive holds the Aegis object: {}",
        listing
    );
}

#[test]
fn emit_lib_defaults_to_lib_name_next_to_input() {
    if llvm_ar().is_none() {
        eprintln!("SKIP emit_lib_defaults_to_lib_name_next_to_input: no llvm-ar"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_lib_defaults_to_lib_name_next_to_input: no llvm-ar"); } return;
    }
    let dir = temp_dir();
    let src = dir.join("deflt.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let build = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));
    let expected = dir.join(if cfg!(windows) { "deflt.lib" } else { "deflt.a" });
    assert!(expected.exists(), "default archive at {}", expected.display());
}

#[test]
fn host_links_against_emit_lib_and_calls_exports() {
    let Some(cc) = clang() else {
        eprintln!("SKIP host_links_against_emit_lib_and_calls_exports: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: host_links_against_emit_lib_and_calls_exports: no C driver"); } return;
    };
    let dir = temp_dir();
    let src = dir.join("hostlib.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let archive = dir.join(if cfg!(windows) { "hostlib.lib" } else { "libhostlib.a" });
    let build = Command::new(compiler())
        .arg(&src)
        .arg("--emit-lib")
        .arg(&archive)
        .output()
        .expect("run compiler");
    assert!(build.status.success(), "build failed: {}", String::from_utf8_lossy(&build.stderr));

    // The host supplies main and the runtime: the archive holds only the
    // Aegis object, so the C side links runtime.c explicitly.
    let helper = cc_obj(&dir, &cc, "helper", HELPER_C);
    let host = cc_obj(&dir, &cc, "host", HOST_C);
    let runtime = std::env::var("AEGIS_RUNTIME")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| {
            let p = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("runtime")
                .join("runtime.c");
            p.exists().then_some(p)
        });
    let Some(runtime) = runtime else {
        eprintln!("SKIP host_links_against_emit_lib_and_calls_exports: no runtime.c"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: host_links_against_emit_lib_and_calls_exports: no runtime.c"); } return;
    };
    let runtime_obj = cc_obj_path(&dir, &cc, "aegis_runtime", &runtime);

    let exe = dir.join(if cfg!(windows) { "host.exe" } else { "host" });
    let mut link = Command::new(&cc);
    link.args([format!("--target={}", host_triple()), "-fuse-ld=lld".into()])
        .arg(&host)
        .arg(&archive)
        .arg(&helper)
        .arg(&runtime_obj);
    if !cfg!(windows) {
        // the runtime's math helpers (floor/sqrt) live in libm on POSIX
        link.arg("-lm");
    }
    // On Windows, the bare clang driver on CI may not know where the UCRT/MSVC
    // import libs live; pull them from the LIB env var so lld-link can find them.
    if cfg!(windows) {
        if let Ok(lib) = std::env::var("LIB") {
            for dir in lib.split(';') {
                if !dir.is_empty() {
                    link.arg(format!("-L{}", dir));
                }
            }
        }
    }
    let link = link
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run clang");
    assert!(
        link.status.success(),
        "host link failed: {}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = Command::new(&exe).output().expect("run host exe");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "export lib OK");
    assert_eq!(run.status.code(), Some(0));
}

// ---------------------------------------------------------------------------
// shared library (clang-gated; llvm-dlltool-gated on Windows)
// ---------------------------------------------------------------------------

#[test]
fn emit_dylib_builds_shared_library_and_host_calls_through_it() {
    let Some(cc) = clang() else {
        eprintln!("SKIP emit_dylib_builds_shared_library_and_host_calls_through_it: no C driver"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_dylib_builds_shared_library_and_host_calls_through_it: no C driver"); } return;
    };
    if cfg!(windows) {
        let has = ["LLVM_SYS_221_PREFIX", "LLVM_DIR"].iter().any(|v| {
            std::env::var(v)
                .ok()
                .map(|p| Path::new(&p).join("bin").join("llvm-dlltool.exe").exists())
                .unwrap_or(false)
        }) || Command::new("llvm-dlltool").arg("--version").output().is_ok();
        if !has {
            eprintln!("SKIP emit_dylib_...: no llvm-dlltool for the import lib"); if std::env::var("AEGIS_STRICT_NATIVE").is_ok() { panic!("strict native mode: emit_dylib_...: no llvm-dlltool for the import lib"); } return;
        }
    }
    let dir = temp_dir();
    let src = dir.join("dyn.aegis");
    std::fs::write(&src, LIB_SRC).unwrap();
    let dylib = dir.join(if cfg!(windows) { "dyn.dll" } else { "libdyn.so" });
    std::fs::write(dir.join("helper.c"), HELPER_C).unwrap();
    let build = Command::new(compiler())
        .arg(&src)
        .arg(dir.join("helper.c"))
        .arg("--emit-dylib")
        .arg(&dylib)
        .output()
        .expect("run compiler");
    assert!(
        build.status.success(),
        "dylib build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(dylib.exists(), "shared library written");

    if cfg!(windows) {
        let import_lib = dylib.with_file_name("dyn.lib");
        assert!(
            import_lib.exists(),
            "import library written next to the DLL: {}",
            import_lib.display()
        );
    }

    let host = cc_obj(&dir, &cc, "dhost", HOST_C);
    let exe = dir.join(if cfg!(windows) { "dhost.exe" } else { "dhost" });
    let mut link = Command::new(&cc);
    link.args([format!("--target={}", host_triple()), "-fuse-ld=lld".into()])
        .arg(&host);
    if cfg!(windows) {
        link.arg(dylib.with_file_name("dyn.lib"));
    } else {
        link.arg(format!("-L{}", dir.display())).arg("-ldyn");
    }
    if cfg!(windows) {
        if let Ok(lib) = std::env::var("LIB") {
            for dir in lib.split(';') {
                if !dir.is_empty() {
                    link.arg(format!("-L{}", dir));
                }
            }
        }
    }
    let out = link
        .arg("-o")
        .arg(&exe)
        .env(if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" }, {
            let p = std::env::var(if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" })
                .unwrap_or_default();
            format!("{};{}", dir.display(), p)
        })
        .output()
        .expect("run clang");
    assert!(out.status.success(), "host link failed: {}", String::from_utf8_lossy(&out.stderr));

    let mut run = Command::new(&exe);
    if !cfg!(windows) {
        run.env("LD_LIBRARY_PATH", &dir);
    }
    let out = run.output().expect("run dylib host");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "export lib OK");
    assert_eq!(out.status.code(), Some(0));
}
