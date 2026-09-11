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

/// Runs semantic analysis + codegen on a completed program, emitting JSON
/// reports through `on_report` at each phase (semantic / codegen / emit / done)
/// in JSON mode. Returns `true` on success. Shared by the batch path, the
/// streaming path, and the S6 daemon's EoS handling.
pub fn finish_analysis(
    program: &Program,
    main_spec: Option<&str>,
    emit_obj: &Option<String>,
    dump_ir: bool,
    json_mode: bool,
    input_label: &str,
    on_report: &mut dyn FnMut(&str),
) -> bool {
    let mut analyzer = Analyzer::new();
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
        println!("Semantic analysis passed ({} checks)", analyzer.checks);
    }

    let (ir, obj) = match codegen::compile(program, &analyzer, main_spec) {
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

    if json_mode {
        on_report(&report_to_string(&Report {
            ok: true,
            phase: "done",
            input: input_label,
            diagnostics: vec![],
            items: Some(program.items.len()),
            checks: Some(analyzer.checks),
            artifact: out_path.map(|p| (p, obj.len())),
            ir: if dump_ir { Some(&ir) } else { None },
        }));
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