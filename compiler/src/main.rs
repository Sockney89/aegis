mod ast;
mod codegen;
mod fmt;
mod lexer;
mod parser;
mod semantic;
mod token;
mod wire;

use std::env;
use std::fs;
use std::process;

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
                println!(
                    "  --main S::m       Generate aegis_main: seed S::m, then drain the event queue"
                );
                println!("(Phase 1-2: lexing, parsing, semantic analysis; Phase 3: LLVM backend)");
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
                            diagnostics: vec![JsonDiag {
                                code: "cli-error".to_string(),
                                message: msg,
                                line: None,
                                col: None,
                                node: None,
                            }],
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
                            diagnostics: vec![JsonDiag {
                                code: "cli-error".to_string(),
                                message: format!("unknown option: {}", args[i]),
                                line: None,
                                col: None,
                                node: None,
                            }],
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

    let Some(file) = input_file else {
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "cli",
                input: "",
                diagnostics: vec![JsonDiag {
                    code: "cli-error".to_string(),
                    message: "no input file".to_string(),
                    line: None,
                    col: None,
                    node: None,
                }],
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
                    diagnostics: vec![JsonDiag {
                        code: "io-error".to_string(),
                        message: format!("could not read '{}': {}", file, e),
                        line: None,
                        col: None,
                        node: None,
                    }],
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
                    diagnostics: vec![JsonDiag {
                        code: "lex-error".to_string(),
                        message: e.message,
                        line: Some(e.line),
                        col: Some(e.col),
                        node: None,
                    }],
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
                    diagnostics: vec![JsonDiag {
                        code: "parse-error".to_string(),
                        message: e.message,
                        line: Some(e.line),
                        col: Some(e.col),
                        node: None,
                    }],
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

    let mut analyzer = Analyzer::new();
    analyzer.check_program(&program);
    if !analyzer.diagnostics.is_empty() {
        if json_mode {
            let diagnostics: Vec<JsonDiag> = analyzer
                .diagnostics
                .iter()
                .map(|d| JsonDiag {
                    code: d.category.to_string(),
                    message: d.message.clone(),
                    line: if d.line == 0 { None } else { Some(d.line) },
                    col: if d.col == 0 { None } else { Some(d.col) },
                    node: d.node.map(|n| n.0),
                })
                .collect();
            print_report(Report {
                ok: false,
                phase: "semantic",
                input: &file,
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
        process::exit(1);
    }
    if !json_mode {
        println!("Semantic analysis passed ({} checks)", analyzer.checks);
    }

    let (ir, obj) = match codegen::compile(&program, &analyzer, main_spec.as_deref()) {
        Ok(v) => v,
        Err(e) => {
            if json_mode {
                print_report(Report {
                    ok: false,
                    phase: "codegen",
                    input: &file,
                    diagnostics: vec![JsonDiag {
                        code: "codegen-error".to_string(),
                        message: e,
                        line: None,
                        col: None,
                        node: None,
                    }],
                    items: Some(program.items.len()),
                    checks: Some(analyzer.checks),
                    artifact: None,
                    ir: None,
                });
            } else {
                eprintln!("codegen error: {}", e);
            }
            process::exit(1);
        }
    };

    let out_path = match &emit_obj {
        Some(p) if !p.is_empty() => p.clone(),
        Some(_) => format!("{}.o", file),
        None => format!("{}.o", file),
    };
    if let Err(e) = fs::write(&out_path, &obj) {
        if json_mode {
            print_report(Report {
                ok: false,
                phase: "emit",
                input: &file,
                diagnostics: vec![JsonDiag {
                    code: "io-error".to_string(),
                    message: format!("could not write '{}': {}", out_path, e),
                    line: None,
                    col: None,
                    node: None,
                }],
                items: Some(program.items.len()),
                checks: Some(analyzer.checks),
                artifact: None,
                ir: None,
            });
        } else {
            eprintln!("error: could not write '{}': {}", out_path, e);
        }
        process::exit(1);
    }
    if json_mode {
        print_report(Report {
            ok: true,
            phase: "done",
            input: &file,
            diagnostics: vec![],
            items: Some(program.items.len()),
            checks: Some(analyzer.checks),
            artifact: Some((out_path, obj.len())),
            ir: if dump_ir { Some(&ir) } else { None },
        });
    } else {
        println!("Codegen OK: {} ({} bytes)", out_path, obj.len());
        if dump_ir {
            println!("--- LLVM IR ---\n{}\n--- end IR ---", ir);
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

struct JsonDiag {
    code: String,
    message: String,
    line: Option<usize>,
    col: Option<usize>,
    node: Option<u64>,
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
        out.push_str("      \"severity\": \"error\",\n");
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
