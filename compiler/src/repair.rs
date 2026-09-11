//! Phase 4: the agentic fix loop.
//!
//! A deterministic repair engine that consumes the compiler's `--json` report
//! and applies one line-oriented source edit per round, then recompiles.
//! Newline-terminated, one-statement-per-line syntax makes whole-line edits
//! safe: a rule never has to re-lex or re-derive subtree extents to patch a
//! statement. Rules that cannot find a trustworthy edit simply report the
//! diagnostic as unrepaired (the loop stops and the harness surfaces it).
//!
//! Coventy: each rule must produce strictly different output (no-op guards
//! below), the loop applies at most one edit per round, and iteration is capped.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A single diagnostic from the compiler's JSON report.
#[derive(Debug, Clone)]
pub struct Diag {
    pub code: String,
    pub message: String,
    pub line: usize,
    pub col: usize,
}

/// Parsed subset of the compiler's `--json` report.
#[derive(Debug, Clone)]
pub struct Report {
    pub ok: bool,
    pub phase: String,
    pub diagnostics: Vec<Diag>,
}

// Used by the `aegis-fix` binary; only path-included (unused) in some test crates.
#[allow(dead_code)]
pub const MAX_ROUNDS: usize = 30;

// ---------------------------------------------------------------------------
// Minimal strict JSON parser (no serde dependency).
// ---------------------------------------------------------------------------

enum J {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

struct Cur<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }
    fn expect(&mut self, want: u8) -> Result<(), String> {
        if self.bump() == Some(want) {
            Ok(())
        } else {
            Err(format!("expected '{}' at byte {}", want as char, self.i))
        }
    }
    fn value(&mut self) -> Result<J, String> {
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(J::Str(self.string()?)),
            Some(b't') => {
                for w in b"true" {
                    self.expect(*w)?;
                }
                Ok(J::Bool(true))
            }
            Some(b'f') => {
                for w in b"false" {
                    self.expect(*w)?;
                }
                Ok(J::Bool(false))
            }
            Some(b'n') => {
                for w in b"null" {
                    self.expect(*w)?;
                }
                Ok(J::Null)
            }
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            other => Err(format!("unexpected byte {:?} at {} parsing JSON", other, self.i)),
        }
    }
    fn object(&mut self) -> Result<J, String> {
        self.expect(b'{')?;
        let mut out = Vec::new();
        self.ws();
        while self.peek() != Some(b'}') {
            self.ws();
            let key = self.string()?;
            self.ws();
            self.expect(b':')?;
            let val = self.value()?;
            out.push((key, val));
            self.ws();
            if self.peek() == Some(b',') {
                self.bump();
            }
        }
        self.expect(b'}')?;
        Ok(J::Obj(out))
    }
    fn array(&mut self) -> Result<J, String> {
        self.expect(b'[')?;
        let mut out = Vec::new();
        self.ws();
        while self.peek() != Some(b']') {
            out.push(self.value()?);
            self.ws();
            if self.peek() == Some(b',') {
                self.bump();
            }
        }
        self.expect(b']')?;
        Ok(J::Arr(out))
    }
    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err("unterminated string".to_string()),
                Some(b'"') => {
                    self.bump();
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.bump();
                    let esc = match self.bump() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            let mut hex = 0u32;
                            for _ in 0..4 {
                                let d = match self.bump() {
                                    Some(c @ b'0'..=b'9') => (c - b'0') as u32,
                                    Some(c @ b'a'..=b'f') => (c - b'a' + 10) as u32,
                                    Some(c @ b'A'..=b'F') => (c - b'A' + 10) as u32,
                                    _ => return Err("bad \\u escape".to_string()),
                                };
                                hex = hex * 16 + d;
                            }
                            match char::from_u32(hex) {
                                Some(c) => c,
                                None => return Err("bad \\u code point".to_string()),
                            }
                        }
                        _ => return Err("bad escape".to_string()),
                    };
                    out.push(esc);
                }
                Some(_) => out.push(self.bump().unwrap() as char),
            }
        }
    }
    fn number(&mut self) -> Result<J, String> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == b'-' || c == b'.' || c == b'e' || c == b'E' || c == b'+' {
                self.bump();
            } else {
                break;
            }
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).unwrap();
        let n: i64 = text
            .parse()
            .map_err(|_| format!("bad number '{}'", text))?;
        Ok(J::Num(n))
    }
}

/// Parse the compiler's `--json` report into the subset the engine needs.
pub fn parse_report(input: &str) -> Result<Report, String> {
    let mut cur = Cur { s: input.as_bytes(), i: 0 };
    let v = cur.value()?;
    let J::Obj(fields) = v else {
        return Err("report is not a JSON object".to_string());
    };
    let mut ok = false;
    let mut phase = String::new();
    let mut diags = Vec::new();
    for (k, val) in fields {
        match k.as_str() {
            "ok" => {
                if let J::Bool(b) = val {
                    ok = b;
                }
            }
            "phase" => {
                if let J::Str(s) = val {
                    phase = s;
                }
            }
            "diagnostics" => {
                if let J::Arr(items) = val {
                    for item in items {
                        if let J::Obj(dfields) = item {
                            let mut d = Diag { code: String::new(), message: String::new(), line: 0, col: 0 };
                            for (dk, dv) in dfields {
                                match dk.as_str() {
                                    "code" => d.code = str_of(dv),
                                    "message" => d.message = str_of(dv),
                                    "line" => d.line = num_of(dv),
                                    "col" => d.col = num_of(dv),
                                    _ => {}
                                }
                            }
                            if !d.code.is_empty() {
                                diags.push(d);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Report { ok, phase, diagnostics: diags })
}

fn str_of(v: J) -> String {
    match v {
        J::Str(s) => s,
        _ => String::new(),
    }
}

fn num_of(v: J) -> usize {
    match v {
        J::Num(n) => n.max(0) as usize,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Repair rules.
// ---------------------------------------------------------------------------

/// Apply at most one repair to `src` based on `report`. Returns `(edited, new_src)`.
pub fn apply_repair(src: &str, report: &Report) -> (bool, String) {
    for d in &report.diagnostics {
        if d.line == 0 {
            continue;
        }
        if let Some(next) = rule_return_ok_wrap(src, d) {
            return (true, next);
        }
        if let Some(next) = rule_bind_unhandled_result(src, d) {
            return (true, next);
        }
        if let Some(next) = rule_add_mut(src, d) {
            return (true, next);
        }
    }
    (false, src.to_string())
}

fn split_lines(src: &str) -> (Vec<String>, bool) {
    let had_lf = src.ends_with('\n');
    (src.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect(), had_lf)
}

fn join_lines(lines: &[String], had_lf: bool) -> String {
    let mut out = lines.join("\n");
    if had_lf {
        out.push('\n');
    }
    out
}

fn leading_ws(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// R1: `return type mismatch: expected Result(..), got T` => wrap value in `ok(...)`.
fn rule_return_ok_wrap(src: &str, d: &Diag) -> Option<String> {
    if d.code != "type" {
        return None;
    }
    if !(d.message.contains("return type mismatch") && d.message.contains("Result(")) {
        return None;
    }
    if d.message.contains("got Result") {
        return None; // the value is already a Result; not our fix to invent
    }
    let (mut lines, had_lf) = split_lines(src);
    if d.line > lines.len() {
        return None;
    }
    let line = lines[d.line - 1].clone();
    let lead = line[..leading_ws(&line)].to_string();
    let rest = line[leading_ws(&line)..].to_string();
    let kw = "return";
    let Some(idx) = rest.find(kw) else {
        return None;
    };
    let (before, tail) = rest.split_at(idx + kw.len());
    if before[..idx].trim_end() != "" {
        return None; // `return` is not at the start of the statement
    }
    let tail = tail.trim_start();
    let (value, comment) = match tail.find("//") {
        Some(c) => (tail[..c].trim(), Some(tail[c..].to_string())),
        None => (tail.trim(), None),
    };
    if value.is_empty() || value.starts_with("ok(") || value.starts_with("err(") {
        return None;
    }
    let new = match comment {
        Some(c) => format!("{}return ok({}) {}", lead, value, c.trim_start()),
        None => format!("{}return ok({})", lead, value),
    };
    lines[d.line - 1] = new;
    Some(join_lines(&lines, had_lf))
}

/// R2: `unhandled Result value` in statement position => rewrite as a match.
fn rule_bind_unhandled_result(src: &str, d: &Diag) -> Option<String> {
    if d.code != "result" || !d.message.contains("unhandled Result") {
        return None;
    }
    let (mut lines, had_lf) = split_lines(src);
    if d.line > lines.len() {
        return None;
    }
    let line = lines[d.line - 1].clone();
    let lead = line[..leading_ws(&line)].to_string();
    let expr = line.trim();
    if expr.is_empty() || expr.starts_with("match ") || expr.starts_with("let ") {
        return None;
    }
    let trio = vec![
        format!("{}match {} {{", lead, expr),
        format!("{}  res => {{ }}", lead),
        format!("{}}}", lead),
    ];
    let had_lf2 = lines.last().map_or(false, |l| l.is_empty()) && !had_lf;
    lines.splice(d.line - 1..d.line, trio);
    Some(join_lines(&lines, if had_lf2 { false } else { had_lf }))
}

/// R3: `cannot assign to immutable 'x'` => add `mut` to the innermost `let x`.
fn rule_add_mut(src: &str, d: &Diag) -> Option<String> {
    if d.code != "mutability" && d.code != "mut" {
        return None;
    }
    let marker = "immutable '";
    let Some(mi) = d.message.find(marker) else {
        return None;
    };
    let rest = &d.message[mi + marker.len()..];
    let Some(endq) = rest.find('\'') else {
        return None;
    };
    let name = &rest[..endq];
    if name.is_empty() {
        return None;
    }
    let (mut lines, had_lf) = split_lines(src);
    if d.line > lines.len() {
        return None;
    }
    for i in (0..d.line - 1).rev() {
        let line = &lines[i];
        let t = line.trim_start();
        if t.starts_with("fn ") || t.starts_with("on ") || t.starts_with("}") {
            break; // left the enclosing method body: do not jump scopes
        }
        if let Some(rest2) = t.strip_prefix("let ") {
            let rest2 = rest2.trim_start();
            if let Some(after_mut) = rest2.strip_prefix("mut ") {
                if after_mut.starts_with(&format!("{} ", name))
                    || after_mut.starts_with(&format!("{}:", name))
                    || after_mut == name
                {
                    return None; // already mutable; the error is elsewhere
                }
            } else if rest2.starts_with(&format!("{} ", name))
                || rest2.starts_with(&format!("{}:", name))
                || rest2.starts_with(&format!("{}.", name))
            {
                let lead = line[..leading_ws(line)].to_string();
                lines[i] = format!("{}let mut {}", lead, rest2);
                return Some(join_lines(&lines, had_lf));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Loop orchestration.
// ---------------------------------------------------------------------------

/// Outcome of running the fix loop to completion.
#[derive(Debug)]
pub struct LoopResult {
    pub rounds: usize,
    pub fixed: bool,
    pub final_phase: String,
    pub remaining: Vec<Diag>,
    pub final_source: String,
}

/// Run the compiler-once, repair-one, recompile loop until the program is clean
/// or no rule applies anymore. `compiler_exe` is the aegis compiler binary.
/// The input file is never modified; the engine works on an in-memory scratch
/// copy and returns the final source in `LoopResult.final_source`.
pub fn run_fix_loop(compiler_exe: &Path, file: &Path, max_rounds: usize) -> Result<LoopResult, String> {
    let obj = scratch_object(file);
    let mut src = std::fs::read_to_string(file)
        .map_err(|e| format!("could not read '{}': {}", file.display(), e))?;
    let mut rounds = 0usize;
    loop {
        if rounds >= max_rounds {
            break;
        }
        let report = compile_report(compiler_exe, file, &obj, &src)?;
        if report.ok {
            return Ok(LoopResult {
                rounds,
                fixed: true,
                final_phase: report.phase.clone(),
                remaining: vec![],
                final_source: src,
            });
        }
        let (edited, next) = apply_repair(&src, &report);
        if !edited {
            return Ok(LoopResult {
                rounds,
                fixed: false,
                final_phase: report.phase.clone(),
                remaining: report.diagnostics.clone(),
                final_source: src,
            });
        }
        src = next;
        rounds += 1;
    }
    let last = compile_report(compiler_exe, file, &obj, &src)?;
    Ok(LoopResult {
        rounds,
        fixed: last.ok,
        final_phase: last.phase.clone(),
        remaining: last.diagnostics.clone(),
        final_source: src,
    })
}

fn compile_report(compiler_exe: &Path, file: &Path, obj: &Path, src: &str) -> Result<Report, String> {
    // Write to a scratch copy so the file is untouched for reporting parity.
    let scratch = scratch_input(file);
    std::fs::write(&scratch, src).map_err(|e| format!("scratch write failed: {}", e))?;
    let out = Command::new(compiler_exe)
        .arg(&scratch)
        .arg("--json")
        .arg("--emit-obj")
        .arg(obj)
        .output()
        .map_err(|e| format!("could not run compiler: {}", e))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(obj);
    parse_report(&text)
}

fn scratch_input(file: &Path) -> PathBuf {
    let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "fix".into());
    std::env::temp_dir().join(format!("aegis_fix_{}.aegis", stem))
}

fn scratch_object(file: &Path) -> PathBuf {
    let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "fix".into());
    std::env::temp_dir().join(format!("aegis_fix_{}.o", stem))
}

/// Locate the aegis compiler binary for the `aegis-fix` CLI.
#[allow(dead_code)]
pub fn find_compiler(explicit: Option<&str>) -> PathBuf {
    if let Some(p) = explicit {
        return PathBuf::from(p);
    }
    // sibling in target/debug (dev layout)
    for name in ["compiler.exe", "compiler"] {
        let sibling = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|p| p.join(name)))
            .filter(|p| p.exists());
        if let Some(p) = sibling {
            return p;
        }
    }
    // PATH fallback
    for dir in std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        for name in ["compiler.exe", "compiler"] {
            let cand = dir.join(name);
            if cand.exists() {
                return cand;
            }
        }
    }
    PathBuf::from(name_of_compiler())
}

#[allow(dead_code)]
fn name_of_compiler() -> &'static str {
    if cfg!(windows) { "compiler.exe" } else { "compiler" }
}