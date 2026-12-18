//! Shared structured-diagnostic reporters used by both the `compiler` CLI and
//! the S6 `aegis-daemon` WS server: the batch tail (`finish_analysis`) plus the
//! JSON report writer (`{ok, phase, input, diagnostics[], stats, artifact, ir}`).
//!
//! Reports are rendered to a caller-provided sink so the batch CLI can print
//! them and the daemon can send them as WS frames; nothing here writes to a
//! global output channel.

use crate::ast::Program;
use crate::codegen;
use crate::semantic::Analyzer;
use std::fs;
use std::path::Path;

pub struct JsonDiag {
    pub code: String,
    pub severity: &'static str,
    pub message: String,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub node: Option<u64>,
}

impl JsonDiag {
    pub fn error(
        code: String,
        message: String,
        line: Option<usize>,
        col: Option<usize>,
        node: Option<u64>,
    ) -> Self {
        Self { code, severity: "error", message, line, col, node }
    }
    pub fn warning(
        code: String,
        message: String,
        line: Option<usize>,
        col: Option<usize>,
        node: Option<u64>,
    ) -> Self {
        Self { code, severity: "warning", message, line, col, node }
    }
}

/// X-track: does this target triple denote a Windows target? Used for default
/// artifact extensions and Windows-only link decisions (import libs, WinSock).
static THREAD_COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
static STRIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_threads(n: u32) {
    THREAD_COUNT.store(if n == 0 { 1 } else { n }, std::sync::atomic::Ordering::Relaxed);
}

pub fn get_threads() -> u32 {
    THREAD_COUNT.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_strip(v: bool) {
    STRIP.store(v, std::sync::atomic::Ordering::Relaxed);
}

pub fn get_strip() -> bool {
    STRIP.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn target_is_windows(target: &str) -> bool {
    target.contains("windows")
}

pub fn opt_line(n: usize) -> Option<usize> {
    if n == 0 { None } else { Some(n) }
}
pub fn opt_col(n: usize) -> Option<usize> {
    if n == 0 { None } else { Some(n) }
}

pub struct Report<'a> {
    pub ok: bool,
    pub phase: &'a str,
    pub input: &'a str,
    pub diagnostics: Vec<JsonDiag>,
    pub items: Option<usize>,
    pub checks: Option<usize>,
    pub artifact: Option<(String, usize)>,
    pub ir: Option<&'a str>,
}

pub fn print_report(r: Report) {
    print!("{}", report_to_string(&r));
}

/// Renders a report as one JSON document (hand-rolled writer, no serde).
pub fn report_to_string(r: &Report) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"ok\": {},\n", r.ok));
    out.push_str(&format!("  \"phase\": \"{}\",\n", r.phase));
    out.push_str(&format!("  \"input\": \"{}\",\n", json_escape(r.input)));
    out.push_str("  \"diagnostics\": [");
    for (idx, d) in r.diagnostics.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("\n    {\n");
        out.push_str(&format!("      \"code\": \"{}\",\n", json_escape(&d.code)));
        out.push_str(&format!("      \"severity\": \"{}\",\n", d.severity));
        out.push_str(&format!("      \"message\": \"{}\",\n", json_escape(&d.message)));
        out.push_str(&format!(
            "      \"line\": {},\n",
            d.line.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string())
        ));
        out.push_str(&format!(
            "      \"col\": {},\n",
            d.col.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string())
        ));
        out.push_str(&format!(
            "      \"node\": {},\n",
            d.node.map(|v| v.to_string()).unwrap_or_else(|| "null".to_string())
        ));
        match suggested_fix(&d.code) {
            Some(fix) => out.push_str(&format!(
                "      \"suggestedFix\": \"{}\"\n",
                json_escape(fix)
            )),
            None => out.push_str("      \"suggestedFix\": null\n"),
        }
        out.push_str("    }");
    }
    if r.diagnostics.is_empty() {
        out.push_str("],\n");
    } else {
        out.push_str("\n  ],\n");
    }
    out.push_str("  \"stats\": {");
    match (r.items, r.checks) {
        (Some(items), Some(checks)) => {
            out.push_str(&format!(" \"items\": {}, \"checks\": {} ", items, checks));
        }
        _ => {}
    }
    out.push_str("},\n");
    match &r.artifact {
        Some((path, bytes)) => out.push_str(&format!(
            "  \"artifact\": {{ \"path\": \"{}\", \"bytes\": {} }}\n",
            json_escape(path),
            bytes
        )),
        None => out.push_str("  \"artifact\": null\n"),
    }
    match r.ir {
        Some(ir) => {
            let trimmed = ir.trim_end();
            out.pop();
            out.push_str(",\n");
            out.push_str(&format!("  \"ir\": \"{}\"\n", json_escape(trimmed)));
        }
        None => {}
    }
    out.push_str("}\n");
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn suggested_fix(code: &str) -> Option<&'static str> {
    match code {
        "type" => Some(
            "Make the value's type match the declared/expected type, or widen the declared type.",
        ),
        "mutability" | "mut" => Some(
            "Declare the binding with `let mut` (or a mutable field/parameter) before assigning.",
        ),
        "name" => Some("Use a name that is in scope: a parameter, a `self` field, or a `let` binding."),
        "event" => Some(
            "Declare a matching `on <Event>(...)` handler and keep payload types identical across handlers.",
        ),
        "module" => Some(
            "Add the missing `@module <name>` tag, or correct the `import`/impl target spelling.",
        ),
        "visibility" => Some(
            "Declare the struct or field `pub` to use it from another module, or keep the use inside its own module.",
        ),
        "state" => Some("Use a variant declared in the corresponding `state { ... }` block."),
        "result" => Some(
            "Handle the Result with `match` on Ok(...)/Err(...), or propagate it with `return Err(...)`.",
        ),
        "unresolved" => Some(
            "Define the referenced symbol (type, state/variant, method, or module) before end-of-source, or remove the reference.",
        ),
        "lex-error" => Some("Fix the invalid character or token at the reported position."),
        "parse-error" => Some(
            "Check the syntax around the reported position (statement form or block delimiters).",
        ),
        "codegen-error" => Some(
            "Backend limitation: simplify the construct and file the case so codegen can cover it.",
        ),
        "io-error" => Some("Check that the path exists and is writable."),
        "link-error" => Some(
            "The one-shot link needs a C driver: set AEGIS_CC (clang), keep runtime/runtime.c reachable (AEGIS_RUNTIME), or link manually like tests/e2e.ps1 does.",
        ),
        "cli-error" => Some("Pass an input .aegis file and only known options (see --help)."),
        _ => None,
    }
}

/// L1: without an explicit `--main`, `--emit-exe` resolves the default entry
/// point: the first method named `main` taking only `self`.
pub fn default_entry(program: &Program) -> Option<(String, String)> {
    // Candidate entry points, in priority order.
    let candidates: &[(&str, &str)] = &[("App", "main"), ("Main", "run"), ("App", "run")];
    for (sname, mname) in candidates {
        for item in &program.items {
            if let crate::ast::Item::Impl(im) = item {
                if im.target == *sname {
                    for m in &im.methods {
                        if m.name == *mname
                            && m.params.len() == 1
                            && m.params[0].name == "self"
                        {
                            return Some((im.target.clone(), m.name.clone()));
                        }
                    }
                }
            }
        }
    }
    // Fall back to any struct exposing a `main(self)` method.
    for item in &program.items {
        if let crate::ast::Item::Impl(im) = item {
            for m in &im.methods {
                if m.name == "main"
                    && m.params.len() == 1
                    && m.params[0].name == "self"
                {
                    return Some((im.target.clone(), m.name.clone()));
                }
            }
        }
    }
    None
}

/// Validate that the selected C driver supports the requested target. Returns an
/// error with a human-readable reason on failure.
pub fn validate_toolchain(target: &str) -> Result<(), String> {
    let cc = find_clang().ok_or_else(|| {
        "toolchain: no clang-compatible driver found (set AEGIS_CC)".to_string()
    })?;
    let version = std::process::Command::new(&cc)
        .arg("--version")
        .output()
        .map_err(|e| format!("toolchain: cannot run '{}': {}", cc.display(), e))?;
    let version_text = String::from_utf8_lossy(&version.stdout);
    if !version_text.contains("clang") && !version_text.contains("LLVM") {
        return Err(format!(
            "toolchain: '{}' does not appear to be clang-compatible (AEGIS_CC must name clang)",
            cc.display()
        ));
    }
    let tmp = std::env::temp_dir().join(format!("aegis-probe-{}.o", std::process::id()));
    let probe = std::process::Command::new(&cc)
        .args([
            format!("--target={}", target).as_str(),
            "-x",
            "c",
            "-c",
            "-o",
        ])
        .arg(&tmp)
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .output();
    let _ = std::fs::remove_file(&tmp);
    match probe {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "toolchain: '{}' does not support target '{}' ({})",
            cc.display(),
            target,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!("toolchain: probe failed: {}", e)),
    }
}
/// Locate the C driver (clang) used for the one-shot `--emit-exe` link step.
pub fn find_clang() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("AEGIS_CC") {
        let p = std::path::PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    if std::process::Command::new("clang")
        .arg("--version")
        .output()
        .is_ok()
    {
        return Some(std::path::PathBuf::from("clang"));
    }
    let exe = if cfg!(windows) { "clang.exe" } else { "clang" };
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(prefix) = std::env::var(var) {
            let p = std::path::PathBuf::from(prefix).join("bin").join(exe);
            if p.exists() {
                return Some(p);
            }
        }
    }
    // Common Windows install locations so a release works without env vars.
    for cand in [
        "C:\\LLVM\\bin\\clang.exe",
        "C:\\Program Files\\LLVM\\bin\\clang.exe",
        "C:\\Program Files (x86)\\LLVM\\bin\\clang.exe",
    ] {
        let p = std::path::PathBuf::from(cand);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Resource roots searched for the runtime, nearest-first. A distributed
/// compiler ships its runtime next to the executable, so `<exe>/..` and
/// `<exe>` come before the crate source tree and the current directory.
fn runtime_roots() -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(parent) = dir.parent() {
                roots.push(parent.to_path_buf());
            }
            roots.push(dir.to_path_buf());
        }
    }
    roots.push(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    roots.push(std::path::PathBuf::from("."));
    roots
}

/// Locate a runtime artifact for the given target. Prefer a prebuilt object
/// under runtime/prebuilt/runtime-<target>.(obj|o). If none exists, fall back
/// to compiling runtime.c (env AEGIS_RUNTIME or beside the crate).
fn runtime_artifact(target: &str) -> Result<std::path::PathBuf, String> {
    // An explicit AEGIS_RUNTIME wins: it is the escape hatch for testing a
    // modified runtime.c against a shipped prebuilt object.
    if let Ok(p) = std::env::var("AEGIS_RUNTIME") {
        let p = std::path::PathBuf::from(p);
        if !p.exists() {
            return Err(format!("runtime: AEGIS_RUNTIME path does not exist: {}", p.display()));
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "obj" && ext != "o" && ext != "c" {
            eprintln!("runtime: warning: AEGIS_RUNTIME has unexpected extension '{}'", ext);
        }
        return Ok(p);
    }
    let roots = runtime_roots();
    // Prefer a prebuilt object for this target (X-track): no C source needed at
    // link time, so a distributed compiler can ship as a binary.
    for base in &roots {
        for ext in ["obj", "o"] {
            let c = base.join("runtime").join("prebuilt").join(format!("runtime-{}.{}", target, ext));
            if c.exists() {
                // Validate object format magic bytes match the target.
                if let Ok(bytes) = std::fs::read(&c) {
                    if target.contains("windows") && (bytes.len() < 2 || bytes[0] != 0x64 || bytes[1] != 0x86) {
                        return Err(format!("runtime: prebuilt {} is not a valid COFF object", c.display()));
                    }
                    if target.contains("linux") && (bytes.len() < 4 || bytes[0] != 0x7F || bytes[1] != b'E' || bytes[2] != b'L' || bytes[3] != b'F') {
                        return Err(format!("runtime: prebuilt {} is not a valid ELF object", c.display()));
                    }
                }
                // Validate companion metadata if present.
                let meta = c.with_extension(format!("{}.json", ext));
                if meta.exists() {
                    if let Ok(text) = std::fs::read_to_string(&meta) {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                            if let Some(t) = val.get("target").and_then(|v| v.as_str()) {
                                if t != target {
                                    return Err(format!(
                                        "runtime: prebuilt metadata target '{}' does not match requested '{}'",
                                        t, target
                                    ));
                                }
                            }
                            if let Some(v) = val.get("abi_version").and_then(|v| v.as_i64()) {
                                // The runtime ABI is versioned in runtime.c
                                // (AEGIS_RUNTIME_ABI_VERSION): v2 moved Str to
                                // aegis_str*, v3 added the box copy/size header
                                // fields. A mismatch would crash emitted programs.
                                if v != 3 {
                                    return Err(format!("runtime: prebuilt ABI version {} is not supported", v));
                                }
                            }
                        }
                    }
                } else {
                    eprintln!("runtime: warning: no metadata for prebuilt {} (stale?)", c.display());
                }
                return Ok(c);
            }
        }
    }
    // Fallback to compiling runtime.c source.
    for base in &roots {
        let c = base.join("runtime").join("runtime.c");
        if c.exists() {
            return Ok(c);
        }
    }
    Err("runtime: neither prebuilt object nor runtime.c found (set AEGIS_RUNTIME to runtime.c path)".to_string())
}

const EXE_SHIM: &str = "\
extern int aegis_main(void);
void aegis_set_args(int argc, char **argv);
int main(int argc, char **argv) {
    aegis_set_args(argc, argv);
    return aegis_main();
}
";

/// AEGIS_LIBRARY_PATH: extra `-L` search dirs (PATH-style, like LD_LIBRARY_PATH).
fn library_path_dirs() -> Vec<std::path::PathBuf> {
    match std::env::var_os("AEGIS_LIBRARY_PATH") {
        Some(v) => std::env::split_paths(&v).collect(),
        None => Vec::new(),
    }
}

/// Common link tail: generate the main shim, then link `inputs` plus the
/// shim + runtime.c with clang/lld. `link_flags` carry `-L`/`-l` entries;
/// AEGIS_LIBRARY_PATH dirs are appended as `-L` after them. Returns the
/// executable size.
fn run_link(
    exe_path: &str,
    inputs: &[std::path::PathBuf],
    link_flags: &[String],
    target: &str,
) -> Result<usize, String> {
    use std::io::Write;
    let cc = find_clang().ok_or_else(|| {
        "link: no C driver found (set AEGIS_CC, install clang, or add it to PATH)".to_string()
    })?;
    let runtime = runtime_artifact(target).map_err(|e| format!("link: {}", e))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("aegis-link-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).map_err(|e| format!("link: temp dir: {}", e))?;
    let shim_path = dir.join("aegis_shim.c");
    {
        let mut s =
            fs::File::create(&shim_path).map_err(|e| format!("link: shim write: {}", e))?;
        s.write_all(EXE_SHIM.as_bytes())
            .map_err(|e| format!("link: shim write: {}", e))?;
    }
    let mut cmd = std::process::Command::new(&cc);
    cmd.arg(format!("--target={}", target))
        .arg("-fuse-ld=lld");
    if !target_is_windows(target) {
        // floor/sqrt live in libm on POSIX; the Windows CRT provides them.
        cmd.arg("-lm");
    } else {
        // M5: the TCP helpers in runtime.c resolve against WinSock.
        cmd.arg("-lws2_32").arg("-fms-runtime-lib=static");
    }
    cmd.arg(&shim_path).arg(&runtime);
    if get_strip() {
        cmd.arg("-s");
    }
    for i in inputs {
        cmd.arg(i);
    }
    for f in link_flags {
        cmd.arg(f);
    }
    for dir in library_path_dirs() {
        cmd.arg("-L").arg(dir);
    }
    cmd.arg("-o").arg(exe_path);
    let out = cmd.output().map_err(|e| format!("link: spawn {}: {}", cc.display(), e))?;
    if !out.status.success() {
        return Err(format!(
            "link failed ({} {} kept for debugging):\n{}",
            cc.display(),
            "-fuse-ld=lld",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let _ = fs::remove_dir_all(&dir);
    let len = fs::metadata(exe_path)
        .map_err(|e| format!("link: stat {}: {}", exe_path, e))?
        .len();
    Ok(len as usize)
}

/// Links object bytes + the generated main-shim + runtime.c via clang/lld.
/// Returns the executable size. The exact recipe proven by `tests/e2e.ps1`.
pub fn link_exe(
    exe_path: &str,
    obj: &[u8],
    link_inputs: &[String],
    link_flags: &[String],
    target: &str,
) -> Result<usize, String> {
    use std::io::Write;
    // Remove any stale executable before linking so a failed link cannot leave
    // an older binary that tooling might mistake for a successful build.
    let _ = fs::remove_file(exe_path);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("aegis-obj-{}-{}", std::process::id(), nanos));
    let obj_path = dir.join("aegis_obj.obj");
    let write = fs::create_dir_all(&dir)
        .and_then(|_| fs::File::create(&obj_path))
        .and_then(|mut f| f.write_all(obj));
    if let Err(e) = write {
        return Err(format!("link: obj write: {}", e));
    }
    let mut inputs: Vec<std::path::PathBuf> = vec![obj_path];
    inputs.extend(link_inputs.iter().map(std::path::PathBuf::from));
    let r = run_link(exe_path, &inputs, link_flags, target);
    let _ = fs::remove_dir_all(&dir);
    r
}

/// L4: links prebuilt object/archive files (no sources) into an executable,
/// passing them to clang/lld alongside the generated shim and runtime.c.
pub fn link_objects(
    exe_path: &str,
    inputs: &[String],
    link_flags: &[String],
    target: &str,
) -> Result<usize, String> {
    let paths: Vec<std::path::PathBuf> = inputs.iter().map(std::path::PathBuf::from).collect();
    run_link(exe_path, &paths, link_flags, target)
}

/// Locate llvm-ar, the static archive tool used by `--emit-archive`.
pub fn find_ar() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("AEGIS_AR") {
        let p = std::path::PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    let exe = if cfg!(windows) { "llvm-ar.exe" } else { "llvm-ar" };
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(prefix) = std::env::var(var) {
            let p = std::path::PathBuf::from(prefix).join("bin").join(exe);
            if p.exists() {
                return Some(p);
            }
        }
    }
    if std::process::Command::new("llvm-ar")
        .arg("--version")
        .output()
        .is_ok()
    {
        return Some(std::path::PathBuf::from("llvm-ar"));
    }
    None
}

/// L4: wraps compiled object bytes in a static archive via `llvm-ar rcs`.
/// The GNU-format archive links with lld on both ELF and COFF targets.
/// Returns the archive size.
pub fn write_archive(archive_path: &str, obj: &[u8]) -> Result<usize, String> {
    use std::io::Write;
    let ar = find_ar().ok_or_else(|| {
        "archive: no llvm-ar found (set AEGIS_AR, or point LLVM_SYS_221_PREFIX/LLVM_DIR at an LLVM install)".to_string()
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("aegis-ar-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).map_err(|e| format!("archive: temp dir: {}", e))?;
    let obj_path = dir.join("aegis_member.o");
    let write = fs::File::create(&obj_path).and_then(|mut f| f.write_all(obj));
    if let Err(e) = write {
        return Err(format!("archive: member write: {}", e));
    }
    let out = std::process::Command::new(&ar)
        .args(["rcs", archive_path])
        .arg(&obj_path)
        .output()
        .map_err(|e| format!("archive: spawn {}: {}", ar.display(), e))?;
    let _ = fs::remove_dir_all(&dir);
    if !out.status.success() {
        return Err(format!(
            "archive failed ({}):\n{}",
            ar.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let len = fs::metadata(archive_path)
        .map_err(|e| format!("archive: stat {}: {}", archive_path, e))?
        .len();
    Ok(len as usize)
}

/// Locate llvm-dlltool, the Windows import-library generator used by
/// `--emit-dylib` (lld-link cannot link a raw .dll; hosts link the import
/// lib instead).
pub fn find_dlltool() -> Option<std::path::PathBuf> {
    let exe = if cfg!(windows) { "llvm-dlltool.exe" } else { "llvm-dlltool" };
    for var in ["LLVM_SYS_221_PREFIX", "LLVM_DIR"] {
        if let Ok(prefix) = std::env::var(var) {
            let p = std::path::PathBuf::from(prefix).join("bin").join(exe);
            if p.exists() {
                return Some(p);
            }
        }
    }
    if std::process::Command::new("llvm-dlltool")
        .arg("--version")
        .output()
        .is_ok()
    {
        return Some(std::path::PathBuf::from("llvm-dlltool"));
    }
    None
}

/// I8: generate a Windows import library for a DLL from its exported symbol
/// names (`llvm-dlltool -d exports.def -l out.lib`). The machine flag follows
/// the target triple so x64/arm64/32-bit hosts each get the right archive.
fn write_import_lib(
    import_lib_path: &str,
    dll_name: &str,
    exports: &[String],
    triple: &str,
) -> Result<(), String> {
    use std::io::Write;
    let dlltool = find_dlltool().ok_or_else(|| {
        "dylib: no llvm-dlltool found (set LLVM_SYS_221_PREFIX/LLVM_DIR, or add llvm-dlltool to PATH)".to_string()
    })?;
    let machine = if triple.contains("aarch64") || triple.contains("arm64") {
        "arm64"
    } else if triple.contains("x86_64") {
        "i386:x86-64"
    } else {
        "i386"
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("aegis-dlltool-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).map_err(|e| format!("dylib: temp dir: {}", e))?;
    let def_path = dir.join("exports.def");
    let write = fs::File::create(&def_path).and_then(|mut f| {
        writeln!(f, "LIBRARY {}", dll_name)?;
        writeln!(f, "EXPORTS")?;
        for name in exports {
            writeln!(f, "    {}", name)?;
        }
        Ok(())
    });
    if let Err(e) = write {
        return Err(format!("dylib: def write: {}", e));
    }
    let out = std::process::Command::new(&dlltool)
        .arg("-m")
        .arg(machine)
        .arg("-d")
        .arg(&def_path)
        .arg("-l")
        .arg(import_lib_path)
        .arg("-D")
        .arg(dll_name)
        .output()
        .map_err(|e| format!("dylib: spawn {}: {}", dlltool.display(), e))?;
    let _ = fs::remove_dir_all(&dir);
    if !out.status.success() {
        return Err(format!(
            "dylib: import lib failed ({}):\n{}",
            dlltool.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

/// I8: links object bytes + runtime.c into a shared library via clang/lld
/// (`-shared`). On Windows a matching import library (`<dll base>.lib`) is
/// written next to the DLL so host programs can link against it. Returns the
/// shared library size.
pub fn link_dylib(
    dylib_path: &str,
    obj: &[u8],
    link_inputs: &[String],
    link_flags: &[String],
    exports: &[String],
    import_lib_path: &str,
    target: &str,
) -> Result<usize, String> {
    use std::io::Write;
    let cc = find_clang().ok_or_else(|| {
        "link: no C driver found (set AEGIS_CC, install clang, or add it to PATH)".to_string()
    })?;
    let runtime = runtime_artifact(target).map_err(|e| format!("link: {}", e))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("aegis-dylib-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).map_err(|e| format!("dylib: temp dir: {}", e))?;
    let obj_path = dir.join("aegis_obj.obj");
    let write = fs::File::create(&obj_path).and_then(|mut f| f.write_all(obj));
    if let Err(e) = write {
        return Err(format!("dylib: obj write: {}", e));
    }
    let mut cmd = std::process::Command::new(&cc);
    cmd.arg(format!("--target={}", target))
        .arg("-fuse-ld=lld")
        .arg("-shared");
    if !target_is_windows(target) {
        // floor/sqrt live in libm on POSIX; the Windows CRT provides them.
        cmd.arg("-lm");
    } else {
        // M5: the TCP helpers in runtime.c resolve against WinSock.
        cmd.arg("-lws2_32").arg("-fms-runtime-lib=static");
    }
    cmd.arg(&runtime).arg(&obj_path);
    if get_strip() {
        cmd.arg("-s");
    }
    for i in link_inputs {
        cmd.arg(i);
    }
    for f in link_flags {
        cmd.arg(f);
    }
    for d in library_path_dirs() {
        cmd.arg("-L").arg(d);
    }
    cmd.arg("-o").arg(dylib_path);
    let out = cmd.output().map_err(|e| format!("dylib: spawn {}: {}", cc.display(), e))?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&dir);
        return Err(format!(
            "dylib link failed ({} -shared):\n{}",
            cc.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let _ = fs::remove_dir_all(&dir);
    if target_is_windows(target) {
        let dll_name = Path::new(dylib_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("aegis.dll")
            .to_string();
        write_import_lib(import_lib_path, &dll_name, exports, target)?;
    }
    let len = fs::metadata(dylib_path)
        .map_err(|e| format!("dylib: stat {}: {}", dylib_path, e))?
        .len();
    Ok(len as usize)
}

/// Runs semantic analysis + codegen on a completed program, emitting JSON
/// reports through `on_report` at each phase (semantic / codegen / emit / done)
/// in JSON mode. Returns `true` on success. Shared by the batch path, the
/// streaming path, and the S6 daemon's EoS handling.
pub fn finish_analysis(
    program: &Program,
    main_spec: Option<&str>,
    emit_obj: &Option<String>,
    emit_exe: &Option<String>,
    emit_archive: &Option<String>,
    emit_lib: &Option<String>,
    emit_dylib: &Option<String>,
    dump_ir: bool,
    json_mode: bool,
    input_label: &str,
    link_inputs: &[String],
    link_flags: &[String],
    target: &str,
    on_report: &mut dyn FnMut(&str),
) -> bool {
    // L4: expand generics before semantic analysis. The batch path also does
    // this in main.rs; doing it here covers the streaming/daemon/MCP path,
    // where generic impl templates would otherwise reach semantic un-expanded.
    let program = crate::monomorphize::monomorphize(program);
    let program = &program;
    let mut analyzer = Analyzer::new();
    analyzer.set_threads(get_threads());
    analyzer.check_program(program);

    if !analyzer.diagnostics.is_empty() {
        let diagnostics: Vec<JsonDiag> = analyzer
            .diagnostics
            .iter()
            .map(|d| {
                JsonDiag::error(
                    d.category.to_string(),
                    d.message.clone(),
                    opt_line(d.line),
                    opt_col(d.col),
                    d.node.map(|n| n.0),
                )
            })
            .collect();
        if json_mode {
            on_report(&report_to_string(&Report {
                ok: false,
                phase: "semantic",
                input: input_label,
                diagnostics,
                items: Some(program.items.len()),
                checks: Some(analyzer.checks),
                artifact: None,
                ir: None,
            }));
        } else {
            for d in &analyzer.diagnostics {
                eprintln!(
                    "semantic error [{}] at {}:{}: {}",
                    d.category, d.line, d.col, d.message
                );
            }
        }
        return false;
    }
    if !json_mode && !input_label.starts_with('<') {
        eprintln!("Semantic analysis passed ({} checks)", analyzer.checks);
    }

    // resolve --emit-exe (empty string = default name, like --emit-obj)
    let exe_path: Option<String> = match emit_exe {
        Some(p) if p.is_empty() && !input_label.starts_with('<') => {
            let mut pb = std::path::PathBuf::from(input_label);
            if target_is_windows(target) {
                pb.set_extension("exe");
            }
            Some(pb.display().to_string())
        }
        Some(p) if !p.is_empty() => Some(p.clone()),
        _ => None,
    };

    // L4: resolve --emit-archive (default <input>.a)
    let archive_path: Option<String> = match emit_archive {
        Some(p) if p.is_empty() && !input_label.starts_with('<') => {
            Some(format!("{}.a", input_label))
        }
        Some(p) if !p.is_empty() => Some(p.clone()),
        _ => None,
    };

    // I8: resolve --emit-lib (default <input>.a / <input>.lib) — the emitted
    // object wrapped in a static archive for the host's final link.
    let lib_path: Option<String> = match emit_lib {
        Some(p) if p.is_empty() && !input_label.starts_with('<') => {
            let mut pb = std::path::PathBuf::from(input_label);
            pb.set_extension(if target_is_windows(target) { "lib" } else { "a" });
            Some(pb.display().to_string())
        }
        Some(p) if !p.is_empty() => Some(p.clone()),
        _ => None,
    };

    // I8: resolve --emit-dylib (default <input>.dll / <input>.so) — a shared
    // library bundling runtime.c and the exact-symbol export fns.
    let dylib_path: Option<String> = match emit_dylib {
        Some(p) if p.is_empty() && !input_label.starts_with('<') => {
            let mut pb = std::path::PathBuf::from(input_label);
            pb.set_extension(if target_is_windows(target) { "dll" } else { "so" });
            Some(pb.display().to_string())
        }
        Some(p) if !p.is_empty() => Some(p.clone()),
        _ => None,
    };

    // `--emit-exe`/`--emit-archive` without an explicit --main falls back to
    // the default entry.
    let main_owned: Option<String> = match main_spec {
        Some(s) => Some(s.to_string()),
        None => {
            if exe_path.is_some() || archive_path.is_some() {
                default_entry(program).map(|(s, m)| format!("{}::{}", s, m))
            } else {
                None
            }
        }
    };

    let (ir, obj) = match codegen::compile(
        program,
        &analyzer,
        main_owned.as_deref(),
        dylib_path.is_some(),
        target,
    ) {
        Ok(v) => v,
        Err(e) => {
            if json_mode {
                on_report(&report_to_string(&Report {
                    ok: false,
                    phase: "codegen",
                    input: input_label,
                    diagnostics: vec![JsonDiag::error(
                        "codegen-error".into(),
                        e,
                        None,
                        None,
                        None,
                    )],
                    items: Some(program.items.len()),
                    checks: Some(analyzer.checks),
                    artifact: None,
                    ir: None,
                }));
            } else {
                eprintln!("codegen error: {}", e);
            }
            return false;
        }
    };

    let out_path = match emit_obj {
        Some(p) if !p.is_empty() => Some(p.clone()),
        Some(_) if input_label.starts_with('<') => None, // stream/daemon with no explicit path
        Some(_) => Some(format!("{}.o", input_label)),
        None => None,
    };

    if let Some(ref p) = out_path {
        if let Err(e) = fs::write(p, &obj) {
            if json_mode {
                on_report(&report_to_string(&Report {
                    ok: false,
                    phase: "emit",
                    input: input_label,
                    diagnostics: vec![JsonDiag::error(
                        "io-error".into(),
                        format!("could not write '{}': {}", p, e),
                        None,
                        None,
                        None,
                    )],
                    items: Some(program.items.len()),
                    checks: Some(analyzer.checks),
                    artifact: None,
                    ir: None,
                }));
            } else {
                eprintln!("error: could not write '{}': {}", p, e);
            }
            return false;
        }
    }

    // L4: --emit-archive wraps the emitted object into a static archive.
    let archive_artifact: Option<(String, usize)> = match &archive_path {
        Some(ap) => match write_archive(ap, &obj) {
            Ok(len) => Some((ap.clone(), len)),
            Err(e) => {
                if json_mode {
                    on_report(&report_to_string(&Report {
                        ok: false,
                        phase: "archive",
                        input: input_label,
                        diagnostics: vec![JsonDiag::error(
                            "io-error".into(),
                            e,
                            None,
                            None,
                            None,
                        )],
                        items: Some(program.items.len()),
                        checks: Some(analyzer.checks),
                        artifact: None,
                        ir: None,
                    }));
                } else {
                    eprintln!("{}", e);
                }
                return false;
            }
        },
        None => None,
    };

    // I8: --emit-lib wraps the emitted object into a static archive (the host
    // links it together with its own main + runtime.c, as in tests/e2e).
    // --emit-archive wraps it for the entry-point default; --emit-lib reuses
    // the same archive writer — the file itself is identical, only the CLI
    // contract differs (a library is host-linked, not entry-point linked).
    let lib_artifact: Option<(String, usize)> = match &lib_path {
        Some(lp) => match write_archive(lp, &obj) {
            Ok(len) => Some((lp.clone(), len)),
            Err(e) => {
                if json_mode {
                    on_report(&report_to_string(&Report {
                        ok: false,
                        phase: "lib",
                        input: input_label,
                        diagnostics: vec![JsonDiag::error(
                            "io-error".into(),
                            e,
                            None,
                            None,
                            None,
                        )],
                        items: Some(program.items.len()),
                        checks: Some(analyzer.checks),
                        artifact: None,
                        ir: None,
                    }));
                } else {
                    eprintln!("{}", e);
                }
                return false;
            }
        },
        None => None,
    };

    // I8: --emit-dylib links runtime.c + the object into a shared library.
    // On Windows a matching import library (`<dll base>.lib`) is written next
    // to the DLL so host programs can link against it.
    let dylib_artifact: Option<(String, usize)> = match &dylib_path {
        Some(dp) => {
            let import_lib = if target_is_windows(target) {
                Path::new(dp).with_extension("lib").display().to_string()
            } else {
                String::new()
            };
            let exports: Vec<String> = analyzer.export_fns().keys().cloned().collect();
            match link_dylib(dp, &obj, link_inputs, link_flags, &exports, &import_lib, target) {
                Ok(len) => Some((dp.clone(), len)),
                Err(e) => {
                    if json_mode {
                        on_report(&report_to_string(&Report {
                            ok: false,
                            phase: "dylib",
                            input: input_label,
                            diagnostics: vec![JsonDiag::error(
                                "link-error".into(),
                                e,
                                None,
                                None,
                                None,
                            )],
                            items: Some(program.items.len()),
                            checks: Some(analyzer.checks),
                            artifact: None,
                            ir: None,
                        }));
                    } else {
                        eprintln!("{}", e);
                    }
                    return false;
                }
            }
        }
        None => None,
    };

    // L1: --emit-exe links the object with runtime.c + a generated main shim.
    let exe_artifact: Option<(String, usize)> = match &exe_path {
        Some(ep) => match link_exe(ep, &obj, link_inputs, link_flags, target) {
            Ok(len) => Some((ep.clone(), len)),
            Err(e) => {
                if json_mode {
                    on_report(&report_to_string(&Report {
                        ok: false,
                        phase: "link",
                        input: input_label,
                        diagnostics: vec![JsonDiag::error("link-error".into(), e, None, None, None)],
                        items: Some(program.items.len()),
                        checks: Some(analyzer.checks),
                        artifact: None,
                        ir: None,
                    }));
                } else {
                    eprintln!("{}", e);
                }
                return false;
            }
        },
        None => None,
    };

    if json_mode {
        on_report(&report_to_string(&Report {
            ok: true,
            phase: "done",
            input: input_label,
            diagnostics: vec![],
            items: Some(program.items.len()),
            checks: Some(analyzer.checks),
            artifact: exe_artifact
                .or(dylib_artifact)
                .or(archive_artifact)
                .or(lib_artifact)
                .or_else(|| out_path.map(|p| (p, obj.len()))),
            ir: if dump_ir { Some(&ir) } else { None },
        }));
    } else {
        if let Some((p, len)) = &lib_artifact {
            eprintln!("Lib OK: {} ({} bytes)", p, len);
        }
        if let Some((p, len)) = &archive_artifact {
            eprintln!("Archive OK: {} ({} bytes)", p, len);
        }
        if let Some((p, len)) = &dylib_artifact {
            eprintln!("Dylib OK: {} ({} bytes)", p, len);
        }
        if target_is_windows(target) && dylib_artifact.is_some() {
            if let Some(dp) = &dylib_path {
                let imp = Path::new(dp).with_extension("lib");
                if imp.exists() {
                    eprintln!("Import lib OK: {} ({} bytes)", imp.display(), imp.metadata().map(|m| m.len()).unwrap_or(0));
                }
            }
        }
        match &exe_artifact {
            Some((p, len)) => {
                eprintln!("Exe OK: {} ({} bytes)", p, len);
                if let Ok(rt) = runtime_artifact(target) {
                    eprintln!("Runtime: {} (target {})", rt.display(), target);
                }
            }
            None => match &emit_obj {
                Some(p) if !p.is_empty() => eprintln!("Codegen OK: {} ({} bytes)", p, obj.len()),
                None if !input_label.starts_with('<') => {
                    eprintln!("Codegen OK: {} ({} bytes)", input_label, obj.len());
                }
                _ => {}
            },
        }
        if dump_ir {
            println!("--- LLVM IR ---\n{}\n--- end IR ---", ir);
        }
    }
    true
}
