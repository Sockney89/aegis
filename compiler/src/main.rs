mod ast;
mod codegen;
mod fmt;
mod lexer;
mod monomorphize;
mod derive;
mod parser;
mod report;
mod semantic;
mod stream;
mod symbols;
mod token;
mod verify;
mod wire;

use std::env;
use std::fs;
use std::io::{self, BufRead};
use std::process;

use lexer::Lexer;
use parser::Parser;
use semantic::Analyzer;

use report::{
    finish_analysis, opt_col, opt_line, print_report, JsonDiag, Report,
};

#[derive(serde::Deserialize, Default)]
struct Manifest {
    #[allow(dead_code)]
    name: Option<String>,
    #[allow(dead_code)]
    version: Option<String>,
    #[serde(default)]
    sources: Vec<String>,
    main: Option<String>,
    stdlib: Option<String>,
    target: Option<String>,
}

fn load_manifest(path: &str) -> Result<Manifest, String> {
    let content = fs::read_to_string(path).map_err(|e| format!("cannot read manifest '{}': {}", path, e))?;
    if path.ends_with(".json") {
        serde_json::from_str(&content).map_err(|e| format!("invalid JSON manifest: {}", e))
    } else {
        toml::from_str(&content).map_err(|e| format!("invalid TOML manifest: {}", e))
    }
}

fn expand_sources(patterns: &[String], base: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for pat in patterns {
        let full = if std::path::Path::new(pat).is_absolute() {
            pat.clone()
        } else {
            base.join(pat).to_string_lossy().to_string()
        };
        // If it's a plain existing file, add directly.
        if !pat.contains('*') && !pat.contains('?') {
            if std::path::Path::new(&full).is_file() {
                if seen.insert(full.clone()) {
                    out.push(full);
                }
                continue;
            }
            if std::path::Path::new(&full).is_dir() {
                // directory: collect *.aegis recursively? only top-level for safety
                if let Ok(entries) = fs::read_dir(&full) {
                    let mut files: Vec<String> = entries
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                Some(p.to_string_lossy().to_string())
                            } else {
                                None
                            }
                        })
                        .collect();
                    files.sort();
                    for f in files {
                        if seen.insert(f.clone()) {
                            out.push(f);
                        }
                    }
                }
                continue;
            }
        }
        // glob expansion
        match glob::glob(&full) {
            Ok(paths) => {
                let mut files: Vec<String> = paths
                    .flatten()
                    .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("aegis"))
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                files.sort();
                for f in files {
                    if seen.insert(f.clone()) {
                        out.push(f);
                    }
                }
            }
            Err(_) => {
                // treat as literal
                if seen.insert(full.clone()) {
                    out.push(full);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod frontend_tests;

#[cfg(test)]
mod fuzz_smoke_tests;

#[cfg(test)]
mod semantic_tests;

#[allow(unused_assignments)]
fn main() {
    let args: Vec<String> = env::args().collect();

    let mut input_files: Vec<String> = Vec::new();
    let mut emit_obj: Option<String> = None;
    let mut emit_exe: Option<String> = None;
    let mut emit_archive: Option<String> = None;
    let mut emit_lib: Option<String> = None;
    let mut emit_dylib: Option<String> = None;
    let mut dump_ir = false;
    let mut json_mode = false;
    let mut main_spec: Option<String> = None;
    let mut fmt_mode = false;
    let mut ast_json_mode = false;
    let mut stream_mode = false;
    let mut verify_mode = false;
    let mut link_flags: Vec<String> = Vec::new();
    let mut target_opt: Option<String> = None;
    let mut no_prelude = false;
    let mut stdlib_dir_opt: Option<String> = None;
    let mut manifest_opt: Option<String> = None;
    let mut check_mode = false;
    let mut threads_opt: Option<u32> = None;
    let mut hot_swap = false;
    let mut strip = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("aegis-compiler v0.1");
                println!("Usage: aegis [options] <file.aegis> [file2.aegis ...]");
                println!("  --help            Show this help");
                println!("  --backend-check   Exercise the LLVM backend and report status");
                println!("  --emit-obj [path] Emit a native object (COFF/ELF per host, default: <input>.o)");
                println!("  --emit-exe [path] Link a native executable via clang+lld (default: <input>, .exe on Windows)");
                println!("  --emit-archive [path]");
                println!("                    Wrap the emitted object in a static archive via llvm-ar (default: <input>.a)");
                println!("  --emit-lib [path]");
                println!("                    Emit a static library (.lib on Windows, .a on Linux; default: <input>.[lib|a])");
                println!("  --emit-dylib [path]");
                println!("                    Emit a shared library (.dll on Windows, .so on Linux; default: <input>.[dll|so])");
                println!("  --ir              Print the generated LLVM IR");
                println!("  --json            Emit one JSON report (diagnostics, node ids, fixes)");
                println!("  --fmt             Print the canonical (formatted) source after parsing");
                println!("  --ast-json        Print one JSON wire chunk (schema + item) per line");
                println!("  --stream [file]   Stream JSON wire chunks from stdin (or file); live unresolved warnings, EoS → full compile");
                println!(
                    "  --main S::m       Generate aegis_main: seed S::m, then drain the event queue"
                );
                println!("  --verify          Run static contract verification on requires/ensures clauses");
                println!("  --threads N       Enable N worker threads (opt-in; disables hot-swap by default)");
                println!("  --hot-swap        Validate single-threaded hot-swap build (rejects --threads N>1)");
                println!("  --strip           Strip symbols from the linked output");
                println!("  -l <name>         Pass `-l<name>` to the final link (searched in -L dirs and AEGIS_LIBRARY_PATH)");
                println!("  -L <dir>          Add a library search directory for the final link");
                println!("(Phase 1-2: lexing, parsing, semantic analysis; Phase 3: LLVM backend; S5: streaming)");
                println!("(L4: multi-file compilation, modules, generics, archive linking; object/archive/C inputs link directly)");
                println!("(I7: mixing .aegis sources with object/archive/C inputs links everything in one command)");
                return;
            }
            "--backend-check" => {
                run_backend_check();
                return;
            }
            "--emit-obj" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    emit_obj = Some(args[i].clone());
                } else {
                    emit_obj = Some(String::new());
                }
            }
            "--emit-exe" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    emit_exe = Some(args[i].clone());
                } else {
                    emit_exe = Some(String::new());
                }
            }
            "--emit-archive" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    emit_archive = Some(args[i].clone());
                } else {
                    emit_archive = Some(String::new());
                }
            }
            "--emit-lib" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    emit_lib = Some(args[i].clone());
                } else {
                    emit_lib = Some(String::new());
                }
            }
            "--emit-dylib" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    emit_dylib = Some(args[i].clone());
                } else {
                    emit_dylib = Some(String::new());
                }
            }
            "--ir" => {
                dump_ir = true;
            }
            "--json" => {
                json_mode = true;
            }
            "--fmt" => {
                fmt_mode = true;
            }
            "--ast-json" => {
                ast_json_mode = true;
            }
            "--stream" => {
                stream_mode = true;
            }
            "--verify" => {
                verify_mode = true;
            }
            "--target" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    target_opt = Some(args[i].clone());
                } else {
                    let msg = "--target requires a triple (e.g. x86_64-unknown-linux-gnu)".to_string();
                    if json_mode {
                        print_report(Report {
                            ok: false,
                            phase: "cli",
                            input: "",
                            diagnostics: vec![JsonDiag::error("cli-error".into(), msg, None, None, None)],
                            items: None,
                            checks: None,
                            artifact: None,
                            ir: None,
                        });
                    } else {
                        eprintln!("{}", msg);
                    }
                    process::exit(1);
                }
            }
            "--main" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    main_spec = Some(args[i].clone());
                } else {
                    let msg = "--main requires a 'Struct::method' value".to_string();
                    if json_mode {
                        print_report(Report {
                            ok: false,
                            phase: "cli",
                            input: "",
                            diagnostics: vec![JsonDiag::error(
                                "cli-error".into(),
                                msg,
                                None,
                                None,
                                None,
                            )],
                            items: None,
                            checks: None,
                            artifact: None,
                            ir: None,
                        });
                    } else {
                        eprintln!("{}", msg);
                    }
                    process::exit(1);
                }
            }
            "-l" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    link_flags.push(format!("-l{}", args[i]));
                } else {
                    let msg = "-l requires a library name".to_string();
                    if json_mode {
                        print_report(Report {
                            ok: false,
                            phase: "cli",
                            input: "",
                            diagnostics: vec![JsonDiag::error(
                                "cli-error".into(),
                                msg,
                                None,
                                None,
                                None,
                            )],
                            items: None,
                            checks: None,
                            artifact: None,
                            ir: None,
                        });
                    } else {
                        eprintln!("{}", msg);
                    }
                    process::exit(1);
                }
            }
            "--no-prelude" => {
                no_prelude = true;
            }
            "--threads" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    threads_opt = args[i].parse().ok();
                } else {
                    eprintln!("--threads requires a number");
                    process::exit(1);
                }
            }
            "--hot-swap" => {
                hot_swap = true;
            }
            "--strip" => {
                strip = true;
            }
            "--stdlib" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    stdlib_dir_opt = Some(args[i].clone());
                } else {
                    eprintln!("--stdlib requires a directory");
                    process::exit(1);
                }
            }
            "--manifest" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    manifest_opt = Some(args[i].clone());
                } else {
                    eprintln!("--manifest requires a path");
                    process::exit(1);
                }
            }
            "--check" => {
                check_mode = true;
            }
            "-L" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    link_flags.push(format!("-L{}", args[i]));
                } else {
                    let msg = "-L requires a directory".to_string();
                    if json_mode {
                        print_report(Report {
                            ok: false,
                            phase: "cli",
                            input: "",
                            diagnostics: vec![JsonDiag::error(
                                "cli-error".into(),
                                msg,
                                None,
                                None,
                                None,
                            )],
                            items: None,
                            checks: None,
                            artifact: None,
                            ir: None,
                        });
                    } else {
                        eprintln!("{}", msg);
                    }
                    process::exit(1);
                }
            }
            _ => {
                if args[i].starts_with("-l") && args[i].len() > 2 {
                    link_flags.push(args[i].clone());
                } else if args[i].starts_with("-L") && args[i].len() > 2 {
                    link_flags.push(args[i].clone());
                } else if args[i].starts_with('-') {
                    if json_mode {
                        print_report(Report {
                            ok: false,
                            phase: "cli",
                            input: "",
                            diagnostics: vec![JsonDiag::error(
                                "cli-error".into(),
                                format!("unknown option: {}", args[i]),
                                None,
                                None,
                                None,
                            )],
                            items: None,
                            checks: None,
                            artifact: None,
                            ir: None,
                        });
                    } else {
                        eprintln!("unknown option: {}", args[i]);
                    }
                    process::exit(1);
                } else {
                    let p = std::path::Path::new(&args[i]);
                    if p.is_dir() {
                        // Expand directory to its top-level .aegis files (sorted).
                        if let Ok(entries) = fs::read_dir(p) {
                            let mut files: Vec<String> = entries
                                .flatten()
                                .filter_map(|e| {
                                    let pp = e.path();
                                    if pp.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                        Some(pp.to_string_lossy().to_string())
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            files.sort();
                            if files.is_empty() {
                                eprintln!("no .aegis files in directory '{}'", args[i]);
                                process::exit(1);
                            }
                            input_files.extend(files);
                        } else {
                            eprintln!("cannot read directory '{}'", args[i]);
                            process::exit(1);
                        }
                    } else {
                        input_files.push(args[i].clone());
                    }
                }
            }
        }
        i += 1;
    }

    let requested_threads = threads_opt.unwrap_or(1);
    if hot_swap && requested_threads > 1 {
        eprintln!("--hot-swap supports single-threaded builds only; omit --threads or use --threads 1");
        process::exit(1);
    }
    report::set_threads(requested_threads);
    report::set_strip(strip);

    // Project manifest resolution (PE1): --manifest, or auto-detect aegis.toml/aegis.json.
    // Skip in stream mode (input arrives on stdin).
    if !stream_mode && manifest_opt.is_none() && input_files.is_empty() {
        for cand in ["aegis.toml", "aegis.json"] {
            if std::path::Path::new(cand).is_file() {
                manifest_opt = Some(cand.to_string());
                break;
            }
        }
    }
    if let Some(mpath) = &manifest_opt {
        match load_manifest(mpath) {
            Ok(m) => {
                let base = std::path::Path::new(mpath)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                if input_files.is_empty() && !m.sources.is_empty() {
                    input_files = expand_sources(&m.sources, &base);
                }
                if main_spec.is_none() {
                    main_spec = m.main.clone();
                }
                if stdlib_dir_opt.is_none() {
                    stdlib_dir_opt = m.stdlib.clone();
                }
                if target_opt.is_none() {
                    target_opt = m.target.clone();
                }
            }
            Err(e) => {
                eprintln!("{}", e);
                process::exit(1);
            }
        }
    }

    if !stream_mode && input_files.is_empty() && manifest_opt.is_none() {
        eprintln!("error: no input files (pass .aegis files or a manifest with sources)");
        process::exit(1);
    }

    // X-track: effective target (CLI --target > AEGIS_TARGET env > host).
    let target = codegen::resolve_target(target_opt.as_deref());

    // AR3: validate the C toolchain supports the requested target before linking.
    if emit_exe.is_some() || emit_dylib.is_some() {
        if let Err(e) = report::validate_toolchain(&target) {
            if json_mode {
                eprintln!("{}", e);
            } else {
                eprintln!("error: {}", e);
            }
            process::exit(1);
        }
    }

    if stream_mode {
        run_stream(
            json_mode,
            emit_obj.clone(),
            dump_ir,
            main_spec.clone(),
            input_files.first().cloned(),
            target,
        );
        return;
    }

    if input_files.is_empty() {
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "cli",
                input: "",
                diagnostics: vec![JsonDiag::error(
                    "cli-error".into(),
                    "no input file".into(),
                    None,
                    None,
                    None,
                )],
                items: None,
                checks: None,
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("error: no input file");
        }
        process::exit(1);
    }

    // L4: object/archive/C-source inputs link directly, never parsed.
    // I7: sources and link inputs mix only when linking an executable.
    let mut sources: Vec<String> = input_files
        .iter()
        .filter(|f| !is_binary_input(f))
        .cloned()
        .collect();
    let link_inputs: Vec<String> = input_files
        .iter()
        .filter(|f| is_binary_input(f))
        .cloned()
        .collect();

    // Prelude: auto-include the seed stdlib modules so users do not have to
    // list net.aegis/http.aegis/json.aegis/... by hand. Disabled with
    // --no-prelude. The stdlib directory is resolved from --stdlib, the
    // AEGIS_STDLIB env, ../stdlib next to the compiler binary (release),
    // or ./stdlib (dev tree); missing directories simply skip the prelude.
    if !no_prelude && !sources.is_empty() {
        // Only auto-preload when the user did not already pass stdlib modules
        // explicitly (otherwise we'd double-define their types).
        let user_passed_stdlib = sources.iter().any(|f| {
            let name = std::path::Path::new(f)
                .file_name()
                .and_then(|x| x.to_str())
                .unwrap_or("");
            matches!(
                name,
                "mathstr.aegis" | "stack.aegis" | "set.aegis" | "queue.aegis"
                    | "deque.aegis" | "csv.aegis" | "table.aegis" | "json.aegis"
                    | "net.aegis" | "http.aegis" | "os.aegis" | "module.aegis"
                    | "shared.aegis"
            )
        });
        if !user_passed_stdlib {
        let mut stdlib_dir: Option<std::path::PathBuf> = None;
        if let Some(d) = &stdlib_dir_opt {
            stdlib_dir = Some(std::path::PathBuf::from(d));
        } else if let Ok(d) = std::env::var("AEGIS_STDLIB") {
            stdlib_dir = Some(std::path::PathBuf::from(d));
        } else {
            // Try sibling of the executable.
            if let Ok(exe) = std::env::current_exe() {
                if let Some(parent) = exe.parent() {
                    let cand = parent.join("..").join("stdlib");
                    if cand.is_dir() {
                        stdlib_dir = Some(cand);
                    }
                }
            }
            if stdlib_dir.is_none() {
                let cand = std::path::PathBuf::from("stdlib");
                if cand.is_dir() {
                    stdlib_dir = Some(cand);
                }
            }
        }
        if let Some(dir) = stdlib_dir {
            // Collect existing source paths for dedup.
            let mut seen: std::collections::HashSet<String> = sources.iter().cloned().collect();
            let mut prelude_files: Vec<std::path::PathBuf> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                        prelude_files.push(p);
                    }
                }
            }
            prelude_files.sort();
            let mut prepended: Vec<String> = Vec::new();
            // Read input file contents once for conflict detection.
            let input_contents: Vec<String> = sources
                .iter()
                .filter_map(|f| std::fs::read_to_string(f).ok())
                .collect();
            for p in prelude_files {
                let s = p.to_string_lossy().to_string();
                if !seen.contains(&s) {
                    let name = p.file_name().and_then(|x| x.to_str()).unwrap_or("");
                    let already = sources.iter().any(|f| {
                        std::path::Path::new(f)
                            .file_name()
                            .and_then(|x| x.to_str())
                            .map(|n| n == name)
                            .unwrap_or(false)
                    });
                    if already {
                        continue;
                    }
                    // Skip if any input already defines a type with the same
                    // name as the module's primary type (avoids "defined twice"
                    // on combined/concatenated inputs).
                    let mod_src = std::fs::read_to_string(&p).unwrap_or_default();
                    let primary = mod_src
                        .lines()
                        .find_map(|l| {
                            let l = l.trim();
                            for kw in ["struct ", "enum ", "state "] {
                                if let Some(rest) = l.strip_prefix(kw) {
                                    let n: String = rest
                                        .chars()
                                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                                        .collect();
                                    if !n.is_empty() {
                                        return Some((kw.to_string(), n));
                                    }
                                }
                            }
                            None
                        });
                    let conflict = if let Some((kw, n)) = primary {
                        let needle_struct = format!("{} {}", kw.trim(), n);
                        // Word-boundary match: avoid false positives like
                        // "struct Timer" matching "struct Time".
                        input_contents.iter().any(|c| {
                            let mut search_from = 0;
                            while let Some(pos) = c[search_from..].find(&needle_struct) {
                                let abs = search_from + pos;
                                let after = abs + needle_struct.len();
                                let boundary_ok = after >= c.len()
                                    || !c.as_bytes()[after].is_ascii_alphanumeric()
                                        && c.as_bytes()[after] != b'_';
                                if boundary_ok {
                                    return true;
                                }
                                search_from = abs + 1;
                            }
                            false
                        })
                    } else {
                        false
                    };
                    if conflict {
                        continue;
                    }
                    prepended.push(s.clone());
                    seen.insert(s);
                }
            }
            // Prepend so stdlib types are defined before the app.
            prepended.reverse();
            for p in prepended {
                sources.insert(0, p);
            }
        }
    }
    }
    if !link_inputs.is_empty()
        && !sources.is_empty()
        && emit_exe.is_none()
        && emit_lib.is_none()
        && emit_dylib.is_none()
    {
        let msg = "cannot mix .aegis sources with object/archive/C inputs without --emit-exe, --emit-lib, or --emit-dylib"
            .to_string();
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "cli",
                input: "",
                diagnostics: vec![JsonDiag::error(
                    "cli-error".into(),
                    msg,
                    None,
                    None,
                    None,
                )],
                items: None,
                checks: None,
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("error: {}", msg);
        }
        process::exit(1);
    }
    if !link_flags.is_empty() && emit_exe.is_none() && emit_dylib.is_none() {
        let msg = "link flags (-l/-L) require --emit-exe or --emit-dylib".to_string();
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "cli",
                input: "",
                diagnostics: vec![JsonDiag::error(
                    "cli-error".into(),
                    msg,
                    None,
                    None,
                    None,
                )],
                items: None,
                checks: None,
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("error: {}", msg);
        }
        process::exit(1);
    }
    if !link_inputs.is_empty() && sources.is_empty() {
        run_link_mode(
            json_mode,
            &emit_exe,
            &link_inputs,
            &link_flags,
            main_spec.is_some()
                || emit_obj.is_some()
                || emit_archive.is_some()
                || emit_lib.is_some()
                || emit_dylib.is_some()
                || dump_ir
                || fmt_mode
                || ast_json_mode,
            &target,
        );
    }

    // L4: Parse all input files and combine into a single program
    let mut all_items = Vec::new();
    let primary_file = sources[0].clone();
    
    for file in &sources {
        let source = match fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                if json_mode {
                    print_report(Report {
                        ok: false,
                        phase: "io",
                        input: file,
                        diagnostics: vec![JsonDiag::error(
                            "io-error".into(),
                            format!("could not read '{}': {}", file, e),
                            None,
                            None,
                            None,
                        )],
                        items: None,
                        checks: None,
                        artifact: None,
                        ir: None,
                    });
                } else {
                    eprintln!("error: could not read '{}': {}", file, e);
                }
                process::exit(1);
            }
        };

        let mut lexer = Lexer::new(&source);
        let tokens = match lexer.tokenize() {
            Ok(t) => t,
            Err(e) => {
                if json_mode {
                    print_report(Report {
                        ok: false,
                        phase: "lex",
                        input: file,
                        diagnostics: vec![JsonDiag::error(
                            "lex-error".into(),
                            e.message,
                            Some(e.line),
                            Some(e.col),
                            None,
                        )],
                        items: None,
                        checks: None,
                        artifact: None,
                        ir: None,
                    });
                } else {
                    eprintln!("lex error at {}:{}: {}", e.line, e.col, e.message);
                }
                process::exit(1);
            }
        };

        let mut parser = Parser::new(tokens);
        let program = match parser.parse_program() {
            Ok(program) => program,
            Err(e) => {
                if json_mode {
                    print_report(Report {
                        ok: false,
                        phase: "parse",
                        input: file,
                        diagnostics: vec![JsonDiag::error(
                            "parse-error".into(),
                            e.message,
                            Some(e.line),
                            Some(e.col),
                            None,
                        )],
                        items: None,
                        checks: None,
                        artifact: None,
                        ir: None,
                    });
                } else {
                    eprintln!("parse error at {}:{}: {}", e.line, e.col, e.message);
                }
                process::exit(1);
            }
        };

        all_items.extend(program.items);
    }

    let program = ast::Program { items: all_items };

    if fmt_mode {
        print!("{}", fmt::format_program(&program));
        return;
    }

    if ast_json_mode {
        for line in wire::encode_program(&program).unwrap_or_else(|e| {
            eprintln!("{}", e);
            process::exit(1);
        }) {
            println!("{}", line);
        }
        return;
    }

    if !json_mode {
        eprintln!("Parsed {} top-level items", program.items.len());
    }

    // Derives: @derive(...) tags expand into trait impls before analysis.
    let mut program = program;
    if let Err(e) = derive::expand_derives(&mut program) {
        eprintln!("derive error: {}", e);
        process::exit(1);
    }

    // L4: Monomorphize generic structs before semantic analysis
    let program = monomorphize::monomorphize(&program);

    // L5: Optional static contract verification
    if verify_mode {
        let mut analyzer = Analyzer::new();
        analyzer.check_program(&program);
        
        let mut verifier = verify::Verifier::new(&analyzer);
        verifier.verify_program(&program);
        
        let verify_results = verifier.diagnostics();
        if !verify_results.is_empty() {
            if json_mode {
                let diags: Vec<JsonDiag> = verify_results
                    .iter()
                    .map(|d| {
                        JsonDiag::error(
                            d.category.into(),
                            d.message.clone(),
                            Some(d.line),
                            Some(d.col),
                            None,
                        )
                    })
                    .collect();
                print_report(Report {
                    ok: false,
                    phase: "verify",
                    input: &primary_file,
                    diagnostics: diags,
                    items: Some(program.items.len()),
                    checks: None,
                    artifact: None,
                    ir: None,
                });
            } else {
                for d in verify_results {
                    eprintln!("verification error [{}] at {}:{}: {}", d.category, d.line, d.col, d.message);
                }
            }
            process::exit(1);
        }
        
        if !json_mode {
            eprintln!("Verification passed");
        }
    }

    if check_mode {
        let program = monomorphize::monomorphize(&program);
        let mut analyzer = Analyzer::new();
        analyzer.check_program(&program);
        if !analyzer.diagnostics.is_empty() {
            if json_mode {
                let diags: Vec<JsonDiag> = analyzer
                    .diagnostics
                    .iter()
                    .map(|d| {
                        JsonDiag::error(
                            d.category.into(),
                            d.message.clone(),
                            Some(d.line),
                            Some(d.col),
                            None,
                        )
                    })
                    .collect();
                print_report(Report {
                    ok: false,
                    phase: "check",
                    input: &primary_file,
                    diagnostics: diags,
                    items: Some(program.items.len()),
                    checks: Some(analyzer.checks),
                    artifact: None,
                    ir: None,
                });
            } else {
                for d in &analyzer.diagnostics {
                    eprintln!("semantic error [{}] at {}:{}: {}", d.category, d.line, d.col, d.message);
                }
            }
            process::exit(1);
        }
        if json_mode {
            print_report(Report {
                ok: true,
                phase: "check",
                input: &primary_file,
                diagnostics: Vec::new(),
                items: Some(program.items.len()),
                checks: Some(analyzer.checks),
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("Semantic analysis passed ({} checks)", analyzer.checks);
        }
        process::exit(0);
    }

    let ok = finish_analysis(
        &program,
        main_spec.as_deref(),
        &emit_obj,
        &emit_exe,
        &emit_archive,
        &emit_lib,
        &emit_dylib,
        dump_ir,
        json_mode,
        &primary_file,
        &link_inputs,
        &link_flags,
        &target,
        &mut |s| print!("{}", s),
    );
    if !ok {
        process::exit(1);
    }
}

/// Streaming compiler harness: reads wire chunks (JSON-lines) from stdin or
/// a file, prints live unresolved warnings, then runs the full analysis at EoS.
fn run_stream(
    json_mode: bool,
    emit_obj: Option<String>,
    dump_ir: bool,
    main_spec: Option<String>,
    input_file: Option<String>,
    target: String,
) {
    let mut sc = stream::StreamCompiler::new();

    let mut reader: Box<dyn BufRead> = match &input_file {
        Some(p) => {
            let f = fs::File::open(p).unwrap_or_else(|e| {
                eprintln!("stream: cannot open '{}': {}", p, e);
                process::exit(1);
            });
            Box::new(io::BufReader::new(f))
        }
        None => Box::new(io::BufReader::new(io::stdin())),
    };

    let mut eos_seen = false;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("stream: read error: {}", e);
                process::exit(1);
            }
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match wire::decode(trimmed) {
            Ok((_schema, None)) => {
                eos_seen = true;
                break;
            }
            Ok((_schema, Some(item))) => {
                sc.ingest(&item);
                let missing = sc.missing_list();
                if json_mode {
                    let diags: Vec<JsonDiag> = missing
                        .iter()
                        .map(|m| {
                            JsonDiag::warning(
                                "unresolved".into(),
                                m.warning_message(),
                                opt_line(m.line),
                                opt_col(m.col),
                                m.node.map(|n| n.0),
                            )
                        })
                        .collect();
                    print_report(Report {
                        ok: true,
                        phase: "stream",
                        input: "",
                        diagnostics: diags,
                        items: Some(sc.item_count()),
                        checks: Some(sc.checks() as usize),
                        artifact: None,
                        ir: None,
                    });
                } else {
                    println!(
                        "[stream] item ingested ({} item(s), {} unresolved)",
                        sc.item_count(),
                        missing.len()
                    );
                    for m in &missing {
                        println!(
                            "  warning [unresolved] at {}:{}: {}",
                            m.line, m.col, m.warning_message()
                        );
                    }
                }
            }
            Err(e) => {
                if json_mode {
                    print_report(Report {
                        ok: false,
                        phase: "stream",
                        input: "",
                        diagnostics: vec![JsonDiag::error(
                            "cli-error".into(),
                            e,
                            None,
                            None,
                            None,
                        )],
                        items: None,
                        checks: None,
                        artifact: None,
                        ir: None,
                    });
                } else {
                    eprintln!("stream: {}", e);
                }
                process::exit(1);
            }
        }
    }

    // End-of-source: if the stream never sent an explicit EoS, treat EOF as one.
    if !eos_seen && !json_mode {
        eprintln!("stream: EOF treated as end-of-source (no explicit EoS marker)");
    }

    let program = match sc.eos() {
        Ok(p) => p,
        Err(missing) => {
            if json_mode {
                let diags: Vec<JsonDiag> = missing
                    .iter()
                    .map(|m| {
                        JsonDiag::error(
                            "unresolved".into(),
                            m.error_message(),
                            opt_line(m.line),
                            opt_col(m.col),
                            m.node.map(|n| n.0),
                        )
                    })
                    .collect();
                print_report(Report {
                    ok: false,
                    phase: "eos",
                    input: "",
                    diagnostics: diags,
                    items: Some(sc.item_count()),
                    checks: Some(sc.checks() as usize),
                    artifact: None,
                    ir: None,
                });
            } else {
                for m in &missing {
                    eprintln!(
                        "eos error [unresolved] at {}:{}: {}",
                        m.line, m.col, m.error_message()
                    );
                }
            }
            process::exit(1);
        }
    };

    // At EoS with no missing references: run the full batch pipeline.
    // (--emit-exe is a batch-only artifact; streaming has no source filename.)
    let ok = finish_analysis(
        &program,
        main_spec.as_deref(),
        &emit_obj,
        &None,
        &None,
        &None,
        &None,
        dump_ir,
        json_mode,
        "<stream>",
        &[],
        &[],
        &target,
        &mut |s| print!("{}", s),
    );
    if !ok {
        process::exit(1);
    }
}

/// A link-mode input: a prebuilt object/archive, or a C source that clang
/// compiles at the final link (FFI helpers). Aegis never parses these.
fn is_binary_input(f: &str) -> bool {
    std::path::Path::new(f)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e, "o" | "obj" | "a" | "lib" | "c"))
        .unwrap_or(false)
}

/// L4: link prebuilt object/archive/C-source inputs into an executable. No
/// Aegis sources are parsed; only `--emit-exe` is meaningful here. A `.c`
/// input (an FFI helper) is compiled by clang at the link step. `-l`/`-L`
/// flags pass through to that link.
fn run_link_mode(
    json_mode: bool,
    emit_exe: &Option<String>,
    inputs: &[String],
    link_flags: &[String],
    has_compile_flags: bool,
    target: &str,
) -> ! {
    if has_compile_flags {
        let msg = "link mode (object/archive inputs) cannot combine with source flags \
                   (--main, --emit-obj, --emit-archive, --emit-lib, --emit-dylib, --fmt, --ir, --ast-json)"
            .to_string();
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "cli",
                input: "",
                diagnostics: vec![JsonDiag::error(
                    "cli-error".into(),
                    msg,
                    None,
                    None,
                    None,
                )],
                items: None,
                checks: None,
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("error: {}", msg);
        }
        process::exit(1);
    }
    let exe_path: String = match emit_exe {
        Some(p) if !p.is_empty() => p.clone(),
        Some(_) => {
            let mut pb = std::path::PathBuf::from(&inputs[0]);
            if report::target_is_windows(target) {
                pb.set_extension("exe");
            }
            pb.display().to_string()
        }
        None => {
            let msg = "link mode (object/archive inputs) requires --emit-exe".to_string();
            if json_mode {
                print_report(Report {
                    ok: false,
                    phase: "cli",
                    input: "",
                    diagnostics: vec![JsonDiag::error(
                        "cli-error".into(),
                        msg,
                        None,
                        None,
                        None,
                    )],
                    items: None,
                    checks: None,
                    artifact: None,
                    ir: None,
                });
            } else {
                eprintln!("error: {}", msg);
            }
            process::exit(1);
        }
    };
    match report::link_objects(&exe_path, inputs, link_flags, target) {
        Ok(len) => {
            if json_mode {
                print_report(Report {
                    ok: true,
                    phase: "link",
                    input: &inputs[0],
                    diagnostics: vec![],
                    items: None,
                    checks: None,
                    artifact: Some((exe_path.clone(), len)),
                    ir: None,
                });
            } else {
                eprintln!("Exe OK: {} ({} bytes)", exe_path, len);
            }
            process::exit(0);
        }
        Err(e) => {
            if json_mode {
                print_report(Report {
                    ok: false,
                    phase: "link",
                    input: &inputs[0],
                    diagnostics: vec![JsonDiag::error("link-error".into(), e.clone(), None, None, None)],
                    items: None,
                    checks: None,
                    artifact: None,
                    ir: None,
                });
            } else {
                eprintln!("{}", e);
            }
            process::exit(1);
        }
    }
}

fn run_backend_check() {
    match codegen::check_backend() {
        Ok((ir, obj_bytes)) => {
            println!("LLVM backend OK (inkwell llvm22-1, LLVM 22.1.8)");
            println!("emitted object: {} bytes", obj_bytes);
            println!("sample IR:\n{}", ir);
        }
        Err(e) => {
            eprintln!("LLVM backend error: {}", e);
            process::exit(1);
        }
    }
}
