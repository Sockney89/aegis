mod ast;
mod codegen;
mod fmt;
mod lexer;
mod parser;
mod semantic;
mod stream;
mod symbols;
mod token;
mod wire;

use std::env;
use std::fs;
use std::io::{self, BufRead};
use std::process;

use ast::Program;
use lexer::Lexer;
use parser::Parser;
use semantic::Analyzer;

#[cfg(test)]
mod frontend_tests;

#[cfg(test)]
mod semantic_tests;

fn main() {
    let args: Vec<String> = env::args().collect();

    let mut input_file: Option<String> = None;
    let mut emit_obj: Option<String> = None;
    let mut dump_ir = false;
    let mut json_mode = false;
    let mut main_spec: Option<String> = None;
    let mut fmt_mode = false;
    let mut ast_json_mode = false;
    let mut stream_mode = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("aegis-compiler v0.1");
                println!("Usage: aegis [options] <file.aegis>");
                println!("  --help            Show this help");
                println!("  --backend-check   Exercise the LLVM backend and report status");
                println!("  --emit-obj [path] Emit a native COFF object (default: <input>.o)");
                println!("  --ir              Print the generated LLVM IR");
                println!("  --json            Emit one JSON report (diagnostics, node ids, fixes)");
                println!("  --fmt             Print the canonical (formatted) source after parsing");
                println!("  --ast-json        Print one JSON wire chunk (schema + item) per line");
                println!("  --stream [file]   Stream JSON wire chunks from stdin (or file); live unresolved warnings, EoS → full compile");
                println!(
                    "  --main S::m       Generate aegis_main: seed S::m, then drain the event queue"
                );
                println!("(Phase 1-2: lexing, parsing, semantic analysis; Phase 3: LLVM backend; S5: streaming)");
                return;
            }
            "--backend-check" => {
                run_backend_check();
                return;
            }
            "--emit-obj" => {
                i += 1;
                if i < args.len() && !args[i].starts_with('-') {
                    emit_obj = Some(args[i].clone());
                } else {
                    emit_obj = Some(String::new());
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
            _ => {
                if args[i].starts_with('-') {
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
                    input_file = Some(args[i].clone());
                }
            }
        }
        i += 1;
    }

    if stream_mode {
        run_stream(
            json_mode,
            emit_obj.clone(),
            dump_ir,
            main_spec.clone(),
            input_file.clone(),
        );
        return;
    }

    let Some(file) = input_file else {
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
    };

    let source = match fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) => {
            if json_mode {
                print_report(Report {
                    ok: false,
                    phase: "io",
                    input: &file,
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
                    input: &file,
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
                    input: &file,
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
        println!("Parsed {} top-level items", program.items.len());
    }

    let ok = finish_analysis(
        &program,
        main_spec.as_deref(),
        &emit_obj,
        dump_ir,
        json_mode,
        &file,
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
    let out_path: Option<String> = emit_obj.as_ref().filter(|s| !s.is_empty()).cloned();
    let ok = finish_analysis(&program, main_spec.as_deref(), &emit_obj, dump_ir, json_mode, "<stream>");
    if !ok {
        process::exit(1);
    }
    let _ = out_path;
}

/// Runs semantic analysis + codegen on a completed program. Returns `true` on
/// success. Both the batch path (file input) and the streaming path (EoS)
/// share this tail.
fn finish_analysis(
    program: &Program,
    main_spec: Option<&str>,
    emit_obj: &Option<String>,
    dump_ir: bool,
    json_mode: bool,
    input_label: &str,
) -> bool {
    let mut analyzer = Analyzer::new();
    analyzer.check_program(program);
    if !analyzer.diagnostics.is_empty() {
        if json_mode {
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
            print_report(Report {
                ok: false,
                phase: "semantic",
                input: input_label,
                diagnostics,
                items: Some(program.items.len()),
                checks: Some(analyzer.checks),
                artifact: None,
                ir: None,
            });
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
        println!("Semantic analysis passed ({} checks)", analyzer.checks);
    }

    let (ir, obj) = match codegen::compile(program, &analyzer, main_spec) {
        Ok(v) => v,
        Err(e) => {
            if json_mode {
                print_report(Report {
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
                });
            } else {
                eprintln!("codegen error: {}", e);
            }
            return false;
        }
    };

    let out_path = match emit_obj {
        Some(p) if !p.is_empty() => Some(p.clone()),
        Some(_) if input_label.starts_with('<') => None, // stream with no explicit path
        Some(_) => Some(format!("{}.o", input_label)),
        None => None,
    };

    if let Some(ref p) = out_path {
        if let Err(e) = fs::write(p, &obj) {
            if json_mode {
                print_report(Report {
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
                });
            } else {
                eprintln!("error: could not write '{}': {}", p, e);
            }
            return false;
        }
    }

    if json_mode {
        print_report(Report {
            ok: true,
            phase: "done",
            input: input_label,
            diagnostics: vec![],
            items: Some(program.items.len()),
            checks: Some(analyzer.checks),
            artifact: out_path.map(|p| (p, obj.len())),
            ir: if dump_ir { Some(&ir) } else { None },
        });
    } else {
        match &emit_obj {
            Some(p) if !p.is_empty() => println!("Codegen OK: {} ({} bytes)", p, obj.len()),
            None if !input_label.starts_with('<') => {
                println!("Codegen OK: {} ({} bytes)", input_label, obj.len());
            }
            _ => {}
        }
        if dump_ir {
            println!("--- LLVM IR ---\n{}\n--- end IR ---", ir);
        }
    }
    true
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

struct JsonDiag {
    code: String,
    severity: &'static str,
    message: String,
    line: Option<usize>,
    col: Option<usize>,
    node: Option<u64>,
}

impl JsonDiag {
    fn error(
        code: String,
        message: String,
        line: Option<usize>,
        col: Option<usize>,
        node: Option<u64>,
    ) -> Self {
        Self { code, severity: "error", message, line, col, node }
    }
    fn warning(
        code: String,
        message: String,
        line: Option<usize>,
        col: Option<usize>,
        node: Option<u64>,
    ) -> Self {
        Self { code, severity: "warning", message, line, col, node }
    }
}

fn opt_line(n: usize) -> Option<usize> {
    if n == 0 { None } else { Some(n) }
}
fn opt_col(n: usize) -> Option<usize> {
    if n == 0 { None } else { Some(n) }
}

struct Report<'a> {
    ok: bool,
    phase: &'a str,
    input: &'a str,
    diagnostics: Vec<JsonDiag>,
    items: Option<usize>,
    checks: Option<usize>,
    artifact: Option<(String, usize)>,
    ir: Option<&'a str>,
}

fn print_report(r: Report) {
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
    print!("{}", out);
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
        "cli-error" => Some("Pass an input .aegis file and only known options (see --help)."),
        _ => None,
    }
}