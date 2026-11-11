use compiler::ast;
use compiler::lexer::Lexer;
use compiler::monomorphize;
use compiler::parser::Parser;
use compiler::semantic::{Analyzer, Diag};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::cell::RefCell;
use std::rc::Rc;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Serialize)]
struct RpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
}

fn read_message() -> Option<String> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse().ok();
        }
    }
    let n = content_length?;
    let mut buf = vec![0u8; n];
    use std::io::Read;
    reader.read_exact(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn write_message(msg: &str) {
    let out = format!("Content-Length: {}\r\n\r\n{}", msg.len(), msg);
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
}

fn percent_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = bytes[i+1];
            let lo = bytes[i+2];
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(h), Some(l)) = (hex(hi), hex(lo)) {
                out.push((h << 4 | l) as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn resolve_stdlib_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("AEGIS_STDLIB") {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for cand in [parent.join("..").join("stdlib"), parent.join("stdlib")] {
                if cand.is_dir() {
                    return Some(cand);
                }
            }
        }
    }
    let cand = PathBuf::from("stdlib");
    if cand.is_dir() {
        return Some(cand);
    }
    None
}

fn load_stdlib_items() -> Vec<ast::Item> {
    let mut items = Vec::new();
    let dir = match resolve_stdlib_dir() {
        Some(d) => d,
        None => return items,
    };
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut files: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("aegis"))
            .collect();
        files.sort();
        for p in files {
            if let Ok(src) = fs::read_to_string(&p) {
                let mut lexer = Lexer::new(&src);
                if let Ok(tokens) = lexer.tokenize() {
                    let mut parser = Parser::new(tokens);
                    if let Ok(prog) = parser.parse_program() {
                        items.extend(prog.items);
                    }
                }
            }
        }
    }
    items
}


fn load_stdlib_text() -> String {
    let mut out = String::new();
    if let Some(dir) = resolve_stdlib_dir() {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|x| x.to_str()) == Some("aegis")).collect();
            files.sort();
            for p in files {
                if let Ok(src) = fs::read_to_string(&p) {
                    out.push_str(&src);
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn preprocess(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("@module") || t.starts_with("import @") || t.starts_with("import@") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn load_workspace_files(dir: &std::path::Path) -> Vec<(String, String)> {
    // Prefer manifest-declared sources when aegis.toml/aegis.json exists.
    for cand in ["aegis.toml", "aegis.json"] {
        let mpath = dir.join(cand);
        if mpath.is_file() {
            if let Ok(content) = fs::read_to_string(&mpath) {
                // crude parse of sources array
                let mut sources: Vec<String> = Vec::new();
                for line in content.lines() {
                    let l = line.trim();
                    if l.starts_with("sources") {
                        // extract quoted strings
                        let mut rest = l;
                        while let Some(q1) = rest.find('"') {
                            rest = &rest[q1 + 1..];
                            if let Some(q2) = rest.find('"') {
                                sources.push(rest[..q2].to_string());
                                rest = &rest[q2 + 1..];
                            } else {
                                break;
                            }
                        }
                    }
                }
                if !sources.is_empty() {
                    let mut out = Vec::new();
                    for pat in &sources {
                        let full = if std::path::Path::new(pat).is_absolute() {
                            pat.clone()
                        } else {
                            dir.join(pat).to_string_lossy().to_string()
                        };
                        // expand globs simply: if contains *, glob
                        if full.contains('*') {
                            if let Ok(paths) = glob::glob(&full) {
                                for p in paths.flatten() {
                                    if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                        if let Ok(src) = fs::read_to_string(&p) {
                                            let uri = format!("file:///{}", p.to_string_lossy().replace('\\', "/"));
                                            out.push((uri, src));
                                        }
                                    }
                                }
                            }
                        } else {
                            let p = std::path::PathBuf::from(&full);
                            if p.is_file() {
                                if let Ok(src) = fs::read_to_string(&p) {
                                    let uri = format!("file:///{}", p.to_string_lossy().replace('\\', "/"));
                                    out.push((uri, src));
                                }
                            } else if p.is_dir() {
                                if let Ok(entries) = fs::read_dir(&p) {
                                    for e in entries.flatten() {
                                        let pp = e.path();
                                        if pp.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                            if let Ok(src) = fs::read_to_string(&pp) {
                                                let uri = format!("file:///{}", pp.to_string_lossy().replace('\\', "/"));
                                                out.push((uri, src));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !out.is_empty() {
                        return out;
                    }
                }
            }
        }
    }
    // fallback: siblings
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                if let Ok(src) = fs::read_to_string(&p) {
                    let uri = format!("file:///{}", p.to_string_lossy().replace('\\', "/"));
                    out.push((uri, src));
                }
            }
        }
    }
    out
}

fn analyze_workspace(open_docs: &HashMap<String, String>) -> (Vec<Diag>, HashMap<String, Vec<Diag>>, Analyzer) {
    // Build combined text per file
    let mut files: Vec<(String, String)> = Vec::new();
    // open docs first
    for (uri, text) in open_docs {
        files.push((uri.clone(), text.clone()));
    }
    // add sibling .aegis files not already open. Dedup by decoded path (not by
    // URI string) because drive-letter case / percent-encoding can differ
    // between the open-doc URI and the URIs we build, which previously caused
    // the same file to be analyzed twice (e.g. "extern fn defined twice").
    if let Some(first) = open_docs.keys().next() {
        let stripped = first.trim_start_matches("file:///");
        let decoded = percent_decode(stripped);
        let path = std::path::PathBuf::from(decoded.replace('/', "\\"));
        // normalized set of open doc paths
        let mut open_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
        for uri in open_docs.keys() {
            let s = uri.trim_start_matches("file:///");
            let d = percent_decode(s);
            open_paths.insert(d.replace('\\', "/").to_lowercase());
        }
        if let Some(dir) = path.parent() {
            for (uri, text) in load_workspace_files(dir) {
                let sup = uri.trim_start_matches("file:///");
                let sdec = percent_decode(sup);
                let snorm = sdec.replace('\\', "/").to_lowercase();
                if open_paths.contains(&snorm) {
                    continue;
                }
                // also guard against raw URI string match
                if open_docs.contains_key(&uri) {
                    continue;
                }
                files.push((uri, text));
            }
        }
    }

    // Combine all into one program with line offsets? We keep original lines.
    // Parse each file, tag items with file index via a sidecar.
    let mut combined_items: Vec<ast::Item> = load_stdlib_items();
    let mut item_file: Vec<Option<String>> = vec![None; combined_items.len()];
    let mut file_line_counts: Vec<(String, usize)> = Vec::new();

    for (uri, text) in &files {
        let processed = preprocess(text);
        let mut lexer = Lexer::new(&processed);
        if let Ok(tokens) = lexer.tokenize() {
            let mut parser = Parser::new(tokens);
            if let Ok(prog) = parser.parse_program() {
                let lc = text.lines().count();
                file_line_counts.push((uri.clone(), lc));
                for item in prog.items {
                    combined_items.push(item);
                    item_file.push(Some(uri.clone()));
                }
            }
        }
    }

    let program = ast::Program { items: combined_items };
    let user_items: Vec<_> = program.items.iter().rev().take(4).collect();
    let program = monomorphize::monomorphize(&program);
    let user_structs: Vec<_> = program.items.iter().filter_map(|i| if let ast::Item::Struct(s) = i { Some(s.name.clone()) } else { None }).collect();
    let program = &program;

    let mut analyzer = Analyzer::new();
    let last_items: Vec<_> = program.items.iter().rev().take(2).map(|i| format!("{:?}", i).chars().take(60).collect::<String>()).collect();
    let user_structs: Vec<_> = program.items.iter().filter_map(|i| if let ast::Item::Struct(s) = i { Some(s.name.clone()) } else { None }).collect();
    analyzer.check_program(program);

    // Distribute diagnostics to files by line range.
    let mut per_file: HashMap<String, Vec<Diag>> = HashMap::new();
    for uri in open_docs.keys() {
        per_file.insert(uri.clone(), Vec::new());
    }

    for d in &analyzer.diagnostics {
        // find which file's line range contains d.line
        // heuristic: assign to the file where d.line <= line_count and line_count closest
        let mut best: Option<String> = None;
        for (uri, lc) in &file_line_counts {
            if d.line >= 1 && d.line <= *lc {
                // prefer the file with smallest line_count that still >= d.line
                match &best {
                    None => best = Some(uri.clone()),
                    Some(_) => {}
                }
            }
        }
        // if no file matched, skip (stdlib diagnostic)
        if let Some(uri) = best {
            if per_file.contains_key(&uri) {
                per_file.get_mut(&uri).unwrap().push(d.clone());
            }
        }
    }

    (analyzer.diagnostics.clone(), per_file, analyzer)
}

fn analyze(text: &str) -> Vec<Value> {
    // single-file fallback (used when no workspace context)
    let mut docs = HashMap::new();
    docs.insert("file:///tmp.aegis".to_string(), text.to_string());
    let (_, per_file, _) = analyze_workspace(&docs);
    let diags = per_file.get("file:///tmp.aegis").cloned().unwrap_or_default();
    diags
        .iter()
        .map(|d| {
            json!({
                "range": {"start":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)},
                          "end":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)}},
                "severity": 1,
                "source": "aegis",
                "message": format!("[{}] {}", d.category, d.message),
            })
        })
        .collect()
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn word_at(text: &str, line: usize, ch: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() {
        return String::new();
    }
    let l = lines[line];
    let bytes = l.as_bytes();
    let mut start = ch;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = ch;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    l[start..end].to_string()
}

fn collect_type_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        for prefix in ["struct ", "enum ", "trait ", "actor "] {
            if t.starts_with(prefix) {
                let rest = t.split_whitespace().nth(1).unwrap_or("");
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.push(name);
                }
            }
        }
    }
    out
}

fn hover_info(text: &str, word: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    // definitions
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let is_def = t.starts_with("struct ") || t.starts_with("enum ") || t.starts_with("trait ")
            || t.starts_with("fn ") || t.starts_with("const ") || t.starts_with("let ");
        if is_def {
            let parts: Vec<&str> = t.split_whitespace().collect();
            if parts.len() >= 2 && parts[1].trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_') == word {
                let mut doc_lines: Vec<String> = Vec::new();
                let mut j = i;
                while j > 0 {
                    j -= 1;
                    let prev = lines[j].trim();
                    if prev.starts_with("///") {
                        doc_lines.insert(0, prev.trim_start_matches("///").trim().to_string());
                    } else {
                        break;
                    }
                }
                let kind = if t.starts_with("struct ") { "struct" }
                    else if t.starts_with("enum ") { "enum" }
                    else if t.starts_with("trait ") { "trait" }
                    else if t.starts_with("fn ") { "fn" }
                    else if t.starts_with("const ") { "const" }
                    else if t.starts_with("let ") { "variable" }
                    else { "item" };
                let mut out = format!("**{}** `{}`", kind, word);
                // type hint for variables
                if t.starts_with("let ") {
                    // let (mut)? name: Type = ...
                    let after_let = t.strip_prefix("let ").unwrap_or("");
                    let after_let = after_let.strip_prefix("mut ").unwrap_or(after_let);
                    if let Some(colon) = after_let.find(':') {
                        let name_part = after_let[..colon].trim();
                        if name_part == word {
                            let rest = &after_let[colon+1..];
                            let ty: String = rest.trim().chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '[' || *c == ']').collect();
                            let ty = ty.trim().trim_end_matches(|c: char| c == '=' || c.is_whitespace());
                            if !ty.is_empty() {
                                out = format!("**variable** `{}`: `{}`", word, ty);
                            }
                        }
                    } else {
                        // let name = StructName { ... }
                        if let Some(eq) = after_let.find('=') {
                            let name_part = after_let[..eq].trim();
                            if name_part == word || name_part == format!("mut {}", word) {
                                let rest = after_let[eq+1..].trim();
                                let ty: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                                if !ty.is_empty() && ty.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                                    out = format!("**variable** `{}`: `{}`", word, ty);
                                }
                            }
                        }
                    }
                }
                // type hint for functions: show signature
                if t.starts_with("fn ") {
                    out = format!("**fn** `{}`", t);
                }
                if !doc_lines.is_empty() {
                    out = format!("{}\n\n{}", out, doc_lines.join("\n"));
                }
                out = format!("{}\n\n```\n{}\n```", out, t);
                return out;
            }
            // method definition inside impl: "fn name(...)" on its own line
            if t.starts_with("fn ") && parts.len() >= 2 {
                let mname = parts[1].split('(').next().unwrap_or("").trim();
                if mname == word {
                    let mut doc_lines: Vec<String> = Vec::new();
                    let mut j = i;
                    while j > 0 {
                        j -= 1;
                        let prev = lines[j].trim();
                        if prev.starts_with("///") {
                            doc_lines.insert(0, prev.trim_start_matches("///").trim().to_string());
                        } else {
                            break;
                        }
                    }
                    let mut out = format!("**method** `{}`", word);
                    if !doc_lines.is_empty() {
                        out = format!("{}\n\n{}", out, doc_lines.join("\n"));
                    }
                    out = format!("{}\n\n```\n{}\n```", out, t);
                    return out;
                }
            }
        }
    }
    // builtins
    match word {
        "print" | "println" | "str" | "argc" | "arg" => {
            return format!("builtin `{}`", word);
        }
        _ => {}
    }
    String::new()
}



fn find_signature(all_text: &str, name: &str) -> Option<String> {
    for line in all_text.lines() {
        let t = line.trim();
        // match "fn name(...)" or "fn name(...)" in impl
        if t.contains("fn ") {
            let parts: Vec<&str> = t.split("fn ").collect();
            if parts.len() >= 2 {
                let rest = parts[1];
                let fname: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if fname == name {
                    // extract from "fn" to the closing paren
                    if let Some(paren_start) = t.find('(') {
                        // find matching close paren
                        let mut depth = 0;
                        let mut end = paren_start;
                        for (i, c) in t[paren_start..].char_indices() {
                            if c == '(' { depth += 1; }
                            else if c == ')' { depth -= 1; if depth == 0 { end = paren_start + i + 1; break; } }
                        }
                        let sig = &t[..end];
                        // strip leading modifiers
                        return Some(sig.to_string());
                    }
                }
            }
        }
    }
    None
}

fn current_call_name(text: &str, line: usize, ch: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() { return String::new(); }
    let prefix = &lines[line][..ch.min(lines[line].len())];
    // find last '('
    let mut depth = 0;
    let mut pos = None;
    for (i, c) in prefix.char_indices().rev() {
        if c == ')' { depth += 1; }
        else if c == '(' {
            if depth == 0 { pos = Some(i); break; }
            depth -= 1;
        }
    }
    let pos = match pos { Some(p) => p, None => return String::new() };
    // extract identifier before '('
    let before = &prefix[..pos];
    let name: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
    name
}

fn receiver_type(text: &str, line: usize, ch: usize) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() { return None; }
    let l = lines[line];
    let prefix = &l[..ch.min(l.len())];
    // find the last '.' before cursor
    let mut dot_pos = None;
    for (i, c) in prefix.char_indices().rev() {
        if c == '.' { dot_pos = Some(i); break; }
        if !c.is_alphanumeric() && c != '_' && c != '.' { break; }
    }
    let dot_pos = dot_pos?;
    let before = &prefix[..dot_pos];
    // extract receiver identifier
    let recv: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
    if recv.is_empty() { return None; }
    // if self, find enclosing struct
    if recv == "self" {
        // search backwards for impl
        for i in (0..=line).rev() {
            let t = lines[i].trim();
            if t.starts_with("impl ") {
                let name = t.split_whitespace().nth(1).unwrap_or("");
                let name = name.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
                if !name.is_empty() { return Some(name.to_string()); }
            }
        }
        return None;
    }
    // if uppercase, it's a type name
    if recv.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
        return Some(recv);
    }
    // search for let declaration
    let re_decl = format!("let mut {} :", recv);
    let re_decl2 = format!("let {} :", recv);
    let re_decl3 = format!("let mut {} =", recv);
    let re_decl4 = format!("let {} =", recv);
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with(&re_decl) || t.starts_with(&re_decl2) {
            // extract type after colon
            if let Some(colon) = t.find(':') {
                let rest = &t[colon+1..];
                let ty: String = rest.chars().skip_while(|c| c.is_whitespace()).take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !ty.is_empty() { return Some(ty); }
            }
        }
        if t.starts_with(&re_decl3) || t.starts_with(&re_decl4) {
            // extract type from RHS struct init
            if let Some(eq) = t.find('=') {
                let rest = &t[eq+1..].trim();
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                    return Some(name);
                }
            }
        }
    }
    None
}

static mut GLOBAL_ANA: *mut Analyzer = std::ptr::null_mut();

static mut STORED_METHODS: Option<std::collections::HashMap<String, Vec<compiler::semantic::MethodInfo>>> = None;
static mut STORED_STRUCTS: Option<std::collections::HashMap<String, compiler::semantic::StructInfo>> = None;

fn semantic_tokens(text: &str) -> Vec<i32> {
    // Returns delta-encoded semantic tokens.
    // Token type indices: 15=keyword, 1=type, 5=struct, 12=function, 13=method,
    // 8=variable, 9=property, 19=number, 18=string, 21=operator, 17=comment
    let mut tokens: Vec<(usize, usize, usize, i32)> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (li, line) in lines.iter().enumerate() {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() { i += 1; continue; }
            // comments
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i+1] == b'/' {
                tokens.push((li, i, bytes.len() - i, 17));
                break;
            }
            // string
            if bytes[i] == b'"' {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != b'"' { j += 1; }
                let end = if j < bytes.len() { j + 1 } else { bytes.len() };
                tokens.push((li, i, end - i, 18));
                i = end;
                continue;
            }
            // backtick raw string
            if bytes[i] == b'`' {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != b'`' { j += 1; }
                let end = if j < bytes.len() { j + 1 } else { bytes.len() };
                tokens.push((li, i, end - i, 18));
                i = end;
                continue;
            }
            // number
            if bytes[i].is_ascii_digit() {
                let mut j = i;
                while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') { j += 1; }
                tokens.push((li, i, j - i, 19));
                i = j;
                continue;
            }
            // identifier/keyword
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let mut j = i;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') { j += 1; }
                let word = &line[i..j];
                // check if followed by '('
                let mut k = j;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() { k += 1; }
                let is_call = k < bytes.len() && bytes[k] == b'(';
                // check if preceded by '.'
                let preceded_by_dot = i > 0 && {
                    let mut p = i;
                    while p > 0 && line.as_bytes()[p-1].is_ascii_whitespace() { p -= 1; }
                    p > 0 && line.as_bytes()[p-1] == b'.'
                };
                let ty = match word {
                    "struct" | "impl" | "fn" | "let" | "mut" | "const" | "trait" | "enum" | "actor" | "if" | "else" | "loop" | "break" | "continue" | "match" | "return" | "requires" | "ensures" | "emit" | "on" | "state" | "transition" | "true" | "false" | "ok" | "err" | "some" | "none" | "import" | "pub" | "extern" | "export" | "spawn" | "send" | "in" | "after" | "for" | "while" => 15,
                    "Int" | "Float" | "Bool" | "Str" | "String" | "Empty" => 1,
                    _ => {
                        if word.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) {
                            5 // struct/type
                        } else if is_call && preceded_by_dot {
                            13 // method
                        } else if is_call {
                            12 // function
                        } else if preceded_by_dot {
                            9 // property
                        } else {
                            8 // variable
                        }
                    }
                };
                tokens.push((li, i, j - i, ty));
                i = j;
                continue;
            }
            // operators
            if bytes[i] == b'+' || bytes[i] == b'-' || bytes[i] == b'*' || bytes[i] == b'/' || bytes[i] == b'=' || bytes[i] == b'<' || bytes[i] == b'>' || bytes[i] == b'!' || bytes[i] == b'&' || bytes[i] == b'|' || bytes[i] == b'^' || bytes[i] == b'~' || bytes[i] == b'%' {
                tokens.push((li, i, 1, 21));
                i += 1;
                continue;
            }
            i += 1;
        }
    }
    // delta-encode
    let mut result: Vec<i32> = Vec::new();
    let mut prev_line = 0usize;
    let mut prev_col = 0usize;
    for (line, col, len, ty) in tokens {
        let dl = line - prev_line;
        let dc = if dl == 0 { col - prev_col } else { col };
        result.push(dl as i32);
        result.push(dc as i32);
        result.push(len as i32);
        result.push(ty);
        result.push(0); // modifiers
        prev_line = line;
        prev_col = col;
    }
    result
}


fn main() {
    let mut documents: HashMap<String, String> = HashMap::new();
    loop {
        let msg = match read_message() {
            Some(m) => m,
            None => break,
        };
        let req: RpcRequest = match serde_json::from_str(&msg) {
            Ok(r) => r,
            Err(_) => continue,
        };
        match req.method.as_str() {
            "initialize" => {
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(json!({
                        "capabilities": {
                            "textDocumentSync": 1,
                            "hoverProvider": true,
                            "completionProvider": {"triggerCharacters": [".", ":"]},
                            "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                            "definitionProvider": true,
                            "semanticTokensProvider": {"legend": {"tokenTypes": ["namespace","type","class","enum","interface","struct","typeParameter","parameter","variable","property","enumMember","event","function","method","macro","keyword","modifier","comment","string","number","regexp","operator","decorator"], "tokenModifiers": []}, "full": true},
                        },
                        "serverInfo": {"name": "aegis-lsp", "version": "0.2.0"}
                    })),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "initialized" => {}
            "textDocument/didOpen" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let text = p["textDocument"]["text"].as_str().unwrap_or("").to_string();
                    documents.insert(uri.clone(), text.clone());
                    // re-analyze whole workspace and publish per-file diagnostics
                    let (_, per_file, an) = analyze_workspace(&documents);
                    unsafe { STORED_METHODS = Some(an.methods().clone()); STORED_STRUCTS = Some(an.structs().clone()); }
                    for (u, diags) in &per_file {
                        let json_diags: Vec<Value> = diags
                            .iter()
                            .map(|d| {
                                json!({
                                    "range": {"start":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)},
                                              "end":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)}},
                                    "severity": 1,
                                    "source": "aegis",
                                    "message": format!("[{}] {}", d.category, d.message),
                                })
                            })
                            .collect();
                        let notif = json!({
                            "jsonrpc": "2.0",
                            "method": "textDocument/publishDiagnostics",
                            "params": {"uri": u, "diagnostics": json_diags}
                        });
                        write_message(&notif.to_string());
                    }
                }
            }
            "textDocument/didChange" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    if let Some(changes) = p["contentChanges"].as_array() {
                        if let Some(c) = changes.last() {
                            let text = c["text"].as_str().unwrap_or("").to_string();
                            documents.insert(uri.clone(), text.clone());
                            let (_, per_file, an) = analyze_workspace(&documents);
                    let boxed = Box::new(an);
                    unsafe { GLOBAL_ANA = Box::into_raw(boxed); }
                            for (u, diags) in &per_file {
                                let json_diags: Vec<Value> = diags
                                    .iter()
                                    .map(|d| {
                                        json!({
                                            "range": {"start":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)},
                                                      "end":{"line": d.line.saturating_sub(1), "character": d.col.saturating_sub(1)}},
                                            "severity": 1,
                                            "source": "aegis",
                                            "message": format!("[{}] {}", d.category, d.message),
                                        })
                                    })
                                    .collect();
                                let notif = json!({
                                    "jsonrpc": "2.0",
                                    "method": "textDocument/publishDiagnostics",
                                    "params": {"uri": u, "diagnostics": json_diags}
                                });
                                write_message(&notif.to_string());
                            }
                        }
                    }
                }
            }
            "textDocument/didClose" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    documents.remove(&uri);
                }
            }
            "textDocument/hover" => {
                let mut result = Value::Null;
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    if let Some(text) = documents.get(&uri) {
                        let word = word_at(text, line, ch);
                        if !word.is_empty() {
                            let mut all_text = text.clone();
                            all_text.push('\n');
                            all_text.push_str(&load_stdlib_text());
                            if let Some(first) = documents.keys().next() {
                                let stripped = first.trim_start_matches("file:///");
                                let decoded = percent_decode(stripped);
                                let path = std::path::PathBuf::from(decoded.replace('/', "\\"));
                                if let Some(dir) = path.parent() {
                                    if let Ok(entries) = fs::read_dir(dir) {
                                        for e in entries.flatten() {
                                            let p = e.path();
                                            if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                                if let Ok(src) = fs::read_to_string(&p) {
                                                    all_text.push('\n');
                                                    all_text.push_str(&src);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let info = hover_info(&all_text, &word);
                            if !info.is_empty() {
                                result = json!({
                                    "contents": {"kind": "markdown", "value": info}
                                });
                            }
                        }
                    }
                }
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(result),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "textDocument/completion" => {
                let mut items = Vec::new();
                // member completion if cursor follows '.'
                let is_member = if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    if let Some(text) = documents.get(&uri) {
                        let lines: Vec<&str> = text.lines().collect();
                        let prefix_ok = if line < lines.len() {
                            let l = lines[line];
                            let ci = ch.min(l.len());
                            ci > 0 && l.as_bytes()[ci-1] == b'.'
                        } else { false };
                        if prefix_ok {
                            if let Some(ty) = receiver_type(text, line, ch) {

                                // text-based member extraction
                                let mut all_text = text.clone();
                                if let Some(first) = documents.keys().next() {
                                    let stripped = first.trim_start_matches("file:///");
                                    let decoded = percent_decode(stripped);
                                    let path = std::path::PathBuf::from(decoded.replace('/', "\\"));
                                    if let Some(dir) = path.parent() {
                                        if let Ok(entries) = fs::read_dir(dir) {
                                            for e in entries.flatten() {
                                                let p = e.path();
                                                if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                                    if let Ok(src) = fs::read_to_string(&p) {
                                                        all_text.push('\n');
                                                        all_text.push_str(&src);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // fields from struct definition
                                for line in all_text.lines() {
                                    let t = line.trim();
                                    if t.starts_with(&format!("struct {}", ty)) {
                                        if let Some(start) = t.find('{') {
                                            let rest = &t[start+1..];
                                            for part in rest.split(',') {
                                                let part = part.trim().trim_end_matches('}');
                                                if let Some(colon) = part.find(':') {
                                                    let fname = part[..colon].trim();
                                                    if !fname.is_empty() && fname.chars().all(|c| c.is_alphanumeric() || c == '_') {
                                                        items.push(json!({"label": fname, "kind": 5}));
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // methods from impl block (handle inline braces)
                                let mut in_impl = false;
                                for line in all_text.lines() {
                                    let t = line.trim();
                                    if t.starts_with(&format!("impl {}", ty)) {
                                        in_impl = true;
                                        // extract fn names from this line too
                                        let mut search = t;
                                        while let Some(idx) = search.find("fn ") {
                                            let rest = &search[idx+3..];
                                            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                                            if !name.is_empty() {
                                                items.push(json!({"label": name, "kind": 2}));
                                            }
                                            search = rest;
                                        }
                                        if t.contains('}') {
                                            in_impl = false;
                                        }
                                        continue;
                                    }
                                    if in_impl {
                                        if t == "}" || t.ends_with('}') {
                                            in_impl = false;
                                        }
                                        if t.starts_with("fn ") {
                                            let name: String = t[3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                                            if !name.is_empty() {
                                                items.push(json!({"label": name, "kind": 2}));
                                            }
                                        }
                                    }
                                }
                                // builtin methods for sealed types
                                match ty.as_str() {
                                    "Str" | "String" => {
                                        for m in ["length","append","contains","index_of","substring","replace","trim","to_upper","to_lower","repeat","split","join","pad_left","pad_right","starts_with","ends_with"] {
                                            items.push(json!({"label": m, "kind": 2}));
                                        }
                                    }
                                    "List" => {
                                        for m in ["length","append","pop","contains","index_of","reverse","slice","dedupe","map","filter","fold"] {
                                            items.push(json!({"label": m, "kind": 2}));
                                        }
                                    }
                                    "Map" => {
                                        for m in ["length","contains","insert","remove","get_or","keys","values"] {
                                            items.push(json!({"label": m, "kind": 2}));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            true
                        } else { false }
                    } else { false }
                } else { false };
                if !is_member {
                    for kw in ["struct", "impl", "fn", "let", "mut", "const", "trait", "enum", "actor", "if", "else", "loop", "break", "continue", "match", "return", "requires", "ensures", "emit", "on", "state", "transition", "true", "false", "ok", "err", "some", "none", "import", "pub", "extern", "export", "spawn", "send"] {
                        items.push(json!({"label": kw, "kind": 14}));
                    }
                    for b in ["print", "println", "str", "argc", "arg", "read_file", "write_file", "file_exists", "read_line", "list_dir", "now_ms", "rand_seed", "rand_int", "rand_float", "hash", "ord", "chr", "sleep", "str_to_int", "secure_rand"] {
                        items.push(json!({"label": b, "kind": 3}));
                    }
                    if let Some(p) = req.params {
                        let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                        if let Some(text) = documents.get(&uri) {
                            for name in collect_type_names(text) {
                                items.push(json!({"label": name, "kind": 7}));
                            }
                        }
                    }
                }
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(json!(items)),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "textDocument/signatureHelp" => {
                let mut result = Value::Null;
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    if let Some(text) = documents.get(&uri) {
                        let name = current_call_name(text, line, ch);
                        if !name.is_empty() {
                            // search all workspace files
                            let mut all_text = text.clone();
                            all_text.push('\n');
                            all_text.push_str(&load_stdlib_text());
                            if let Some(first) = documents.keys().next() {
                                let stripped = first.trim_start_matches("file:///");
                                let path = std::path::PathBuf::from(stripped.replace('/', "\\"));
                                if let Some(dir) = path.parent() {
                                    if let Ok(entries) = fs::read_dir(dir) {
                                        for e in entries.flatten() {
                                            let p = e.path();
                                            if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                                if let Ok(src) = fs::read_to_string(&p) {
                                                    all_text.push('\n');
                                                    all_text.push_str(&src);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(sig) = find_signature(&all_text, &name) {
                                result = json!({
                                    "signatures": [{"label": sig}],
                                    "activeSignature": 0,
                                    "activeParameter": 0
                                });
                            }
                        }
                    }
                }
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(result),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "textDocument/semanticTokens/full" => {
                if let Some(p) = req.params {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    if let Some(text) = documents.get(&uri) {
                        let data = semantic_tokens(text);
                        let resp = RpcResponse {
                            jsonrpc: "2.0",
                            id: req.id.clone().unwrap_or(Value::Null),
                            result: Some(json!({"data": data})),
                            error: None,
                        };
                        write_message(&serde_json::to_string(&resp).unwrap());
                    } else {
                        let resp = RpcResponse {
                            jsonrpc: "2.0",
                            id: req.id.clone().unwrap_or(Value::Null),
                            result: Some(json!({"data": []})),
                            error: None,
                        };
                        write_message(&serde_json::to_string(&resp).unwrap());
                    }
                }
            }
            "textDocument/definition" => {
                let mut result = Value::Null;
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    if let Some(text) = documents.get(&uri) {
                        let word = word_at(text, line, ch);
                        if !word.is_empty() {
                            let mut all_files: Vec<(String, String)> = Vec::new();
                            all_files.push((uri.clone(), text.clone()));
                            if let Some(first) = documents.keys().next() {
                                let stripped = first.trim_start_matches("file:///");
                                let decoded = percent_decode(stripped);
                                let path = std::path::PathBuf::from(decoded.replace('/', "\\"));
                                if let Some(dir) = path.parent() {
                                    if let Ok(entries) = fs::read_dir(dir) {
                                        for e in entries.flatten() {
                                            let p = e.path();
                                            if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
                                                if let Ok(src) = fs::read_to_string(&p) {
                                                    let u = format!("file:///{}", p.to_string_lossy().replace('\\', "/"));
                                                    if u != uri { all_files.push((u, src)); }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            for (furi, ftext) in &all_files {
                                for (i, line) in ftext.lines().enumerate() {
                                    let t = line.trim();
                                    let is_def = (t.starts_with("struct ") || t.starts_with("enum ") || t.starts_with("trait ")
                                        || t.starts_with("fn ") || t.starts_with("const ") || t.starts_with("let "))
                                        && t.split_whitespace().nth(1).map(|w| w.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_')) == Some(word.as_str());
                                    if is_def {
                                        let uri_str = furi.clone();
                                        let mut loc = serde_json::Map::new();
                                        loc.insert("uri".to_string(), serde_json::Value::String(uri_str));
                                        let range = serde_json::json!({"start": {"line": i, "character": 0}, "end": {"line": i, "character": 0}});
                                        loc.insert("range".to_string(), range);
                                        result = serde_json::Value::Object(loc);
                                        break;
                                    }
                                }
                                if !result.is_null() { break; }
                            }
                        }
                    }
                }
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(result),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "shutdown" => {
                let resp = RpcResponse {
                    jsonrpc: "2.0",
                    id: req.id.clone().unwrap_or(Value::Null),
                    result: Some(Value::Null),
                    error: None,
                };
                write_message(&serde_json::to_string(&resp).unwrap());
            }
            "exit" => break,
            _ => {
                if let Some(id) = req.id {
                    let resp = RpcResponse {
                        jsonrpc: "2.0",
                        id,
                        result: Some(Value::Null),
                        error: None,
                    };
                    write_message(&serde_json::to_string(&resp).unwrap());
                }
            }
        }
    }
}
