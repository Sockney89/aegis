use compiler::ast;
use compiler::lexer::Lexer;
use compiler::monomorphize;
use compiler::parser::Parser;
use compiler::semantic::{Analyzer, Diag};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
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


fn collect_aegis_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_aegis_files(&p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("aegis") {
            out.push(p);
        }
    }
}

fn load_stdlib_text() -> String {
    let mut out = String::new();
    if let Some(dir) = resolve_stdlib_dir() {
        let mut files: Vec<PathBuf> = Vec::new();
        collect_aegis_files(&dir, &mut files);
        files.sort();
        for p in files {
            if let Ok(src) = fs::read_to_string(&p) {
                out.push_str(&src);
                out.push('\n');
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
    let program = monomorphize::monomorphize(&program);
    let program = &program;

    let mut analyzer = Analyzer::new();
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

fn word_span_at(text: &str, line: usize, ch: usize) -> Option<(String, usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() {
        return None;
    }
    let l = lines[line];
    let bytes = l.as_bytes();
    let mut start = ch.min(bytes.len());
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = ch.min(bytes.len());
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    if start == end {
        return None;
    }
    Some((l[start..end].to_string(), start, end))
}

fn parameter_at(text: &str, line: usize, ch: usize, word: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() {
        return None;
    }
    let mut fn_line = None;
    for i in (0..=line).rev() {
        let t = lines[i].trim_start();
        if t.starts_with("fn ") || t.starts_with("pub fn ") {
            fn_line = Some(i);
            break;
        }
        if ["struct ", "impl ", "enum ", "trait ", "actor "].iter().any(|p| t.starts_with(p)) {
            break;
        }
    }
    let start_line = fn_line?;
    let open_col = lines[start_line].find('(')?;

    let mut depth = 0i32;
    let mut current = String::new();
    let mut params: Vec<String> = Vec::new();
    let mut close: Option<(usize, usize)> = None;
    'outer: for i in start_line..lines.len() {
        for (ci, c) in lines[i].char_indices() {
            if i == start_line && ci <= open_col {
                continue;
            }
            match c {
                '(' => { depth += 1; current.push(c); }
                ')' => {
                    if depth == 0 {
                        if !current.trim().is_empty() {
                            params.push(current.trim().to_string());
                        }
                        close = Some((i, ci));
                        break 'outer;
                    }
                    depth -= 1;
                    current.push(c);
                }
                ',' if depth == 0 => {
                    if !current.trim().is_empty() {
                        params.push(current.trim().to_string());
                    }
                    current.clear();
                }
                _ => current.push(c),
            }
        }
        current.push(' ');
    }

    let (close_line, close_col) = close?;
    let after_open = line > start_line || (line == start_line && ch >= open_col);
    let before_close = line < close_line || (line == close_line && ch <= close_col);
    if !after_open || !before_close {
        return None;
    }
    for param in params {
        let name = param.split(':').next().unwrap_or("").trim();
        let name = name.strip_prefix("mut ").unwrap_or(name).trim();
        if name == word {
            return Some(format!("**parameter** `{}`", param));
        }
    }
    None
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let stripped = uri.strip_prefix("file:///")?;
    let decoded = percent_decode(stripped);
    #[cfg(windows)]
    {
        Some(PathBuf::from(decoded.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded))
    }
}

fn normalized_uri_path(uri: &str) -> Option<String> {
    uri_to_path(uri).map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase())
}

fn workspace_files(documents: &HashMap<String, String>, primary_uri: &str) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(text) = documents.get(primary_uri) {
        files.push((primary_uri.to_string(), text.clone()));
    }
    if let Some(n) = normalized_uri_path(primary_uri) {
        seen.insert(n);
    }
    if let Some(dir) = uri_to_path(primary_uri).and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        for (uri, text) in load_workspace_files(&dir) {
            if let Some(n) = normalized_uri_path(&uri) {
                if !seen.insert(n) {
                    continue;
                }
            }
            files.push((uri, text));
        }
    }
    for (uri, text) in documents {
        if uri == primary_uri {
            continue;
        }
        if let Some(n) = normalized_uri_path(uri) {
            if !seen.insert(n) {
                continue;
            }
        }
        files.push((uri.clone(), text.clone()));
    }
    files
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn find_word_occurrences(text: &str, word: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if word.is_empty() {
        return out;
    }
    for (start, _) in text.match_indices(word) {
        let end = start + word.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.map_or(false, is_word_char) && !after.map_or(false, is_word_char) {
            out.push((start, end));
        }
    }
    out
}

fn offset_to_position(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let mut line = 0;
    let mut line_start = 0;
    for (i, b) in text.bytes().enumerate() {
        if i >= offset {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = i + 1;
        }
    }
    let col = text[line_start..offset].encode_utf16().count();
    (line, col)
}

fn document_symbols(text: &str) -> Vec<Value> {
    let mut symbols = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let entries = [
            ("struct ", 23),
            ("enum ", 10),
            ("trait ", 11),
            ("actor ", 5),
            ("impl ", 5),
            ("fn ", 12),
            ("const ", 14),
        ];
        let hit = entries.iter().find(|(prefix, _)| trimmed.starts_with(prefix));
        if let Some((prefix, kind)) = hit {
            let name: String = trimmed[prefix.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                continue;
            }
            let start = indent + prefix.len();
            symbols.push(json!({
                "name": name,
                "kind": kind,
                "range": {"start": {"line": line_no, "character": 0}, "end": {"line": line_no, "character": line.encode_utf16().count()}},
                "selectionRange": {"start": {"line": line_no, "character": start}, "end": {"line": line_no, "character": start + name.encode_utf16().count()}}
            }));
        }
    }
    symbols
}

fn folding_ranges(text: &str) -> Vec<Value> {
    let mut ranges = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut in_block_comment = false;
    for (line_no, line) in text.lines().enumerate() {
        let bytes = line.as_bytes();
        let mut in_string = false;
        let mut i = 0;
        while i < bytes.len() {
            if in_block_comment {
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    in_block_comment = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if !in_string && bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                break;
            }
            if !in_string && bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
            match bytes[i] {
                b'"' => in_string = !in_string,
                b'{' if !in_string => stack.push(line_no),
                b'}' if !in_string => {
                    if let Some(start) = stack.pop() {
                        if line_no > start {
                            ranges.push(json!({"startLine": start, "endLine": line_no}));
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    ranges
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

fn take_ident(s: &str) -> String {
    s.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()
}

fn doc_block_above(lines: &[&str], def_idx: usize) -> Vec<String> {
    let mut docs: Vec<String> = Vec::new();
    let mut j = def_idx;
    while j > 0 {
        j -= 1;
        let t = lines[j].trim();
        if let Some(rest) = t.strip_prefix("///") {
            docs.insert(0, rest.strip_prefix(' ').unwrap_or(rest).to_string());
            continue;
        }
        if let Some(rest) = t.strip_prefix("//") {
            docs.insert(0, rest.strip_prefix(' ').unwrap_or(rest).to_string());
            continue;
        }
        if t.starts_with("requires ") || t.starts_with("ensures ") || t.starts_with('@') {
            continue;
        }
        break;
    }
    docs
}

fn format_hover(kind: &str, label: &str, signature: &str, docs: &[String]) -> String {
    let mut out = format!("**{}** `{}`", kind, label);
    if !docs.is_empty() {
        out.push_str("\n\n");
        out.push_str(&docs.join("\n"));
    }
    out.push_str("\n\n```aegis\n");
    out.push_str(signature.trim());
    out.push_str("\n```");
    out
}

fn def_on_line(line: &str) -> Option<(&'static str, String)> {
    let t = line.trim();
    let t = t.strip_prefix("pub ").unwrap_or(t);
    let t = t.strip_prefix("extern ").unwrap_or(t);
    for (prefix, kind) in [
        ("struct ", "struct"),
        ("enum ", "enum"),
        ("trait ", "trait"),
        ("actor ", "actor"),
        ("fn ", "fn"),
        ("const ", "const"),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let name = take_ident(rest.trim_start());
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }
    if let Some(rest) = t.strip_prefix("let ") {
        let rest = rest.strip_prefix("mut ").unwrap_or(rest);
        let name = take_ident(rest.trim_start());
        if !name.is_empty() {
            return Some(("variable", name));
        }
    }
    None
}

fn impl_target(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("impl ")?;
    let rest = if let Some(idx) = rest.find(" for ") { &rest[idx + 5..] } else { rest };
    let name = take_ident(rest.trim_start());
    if name.is_empty() { None } else { Some(name) }
}

fn declared_type(line: &str, prefix: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(prefix)?;
    let name = take_ident(rest.trim_start());
    if name.is_empty() { None } else { Some(name) }
}

fn field_on_line(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    if t.is_empty()
        || t.starts_with("//")
        || t.starts_with('}')
        || ["fn ", "struct ", "enum ", "impl ", "trait ", "actor ", "requires", "ensures"]
            .iter()
            .any(|p| t.starts_with(p))
    {
        return None;
    }
    let colon = t.find(':')?;
    let name = t[..colon].trim();
    let name = name.strip_prefix("pub ").unwrap_or(name);
    let name = name.strip_prefix("mut ").unwrap_or(name).trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let ty: String = t[colon + 1..]
        .trim()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ',' && *c != '}')
        .collect();
    Some((name.to_string(), ty))
}

fn variant_on_line(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() || t.starts_with("//") || t.starts_with('}') {
        return None;
    }
    let name = take_ident(t);
    if name.is_empty() {
        return None;
    }
    let rest = t[name.len()..].trim_start();
    if rest.starts_with('(') || rest.starts_with(',') || rest.starts_with('}') || rest.is_empty() {
        Some(name)
    } else {
        None
    }
}

fn brace_delta(line: &str) -> i32 {
    let code = line.split("//").next().unwrap_or(line);
    let mut delta = 0;
    let mut in_string = false;
    for c in code.chars() {
        match c {
            '"' => in_string = !in_string,
            '{' if !in_string => delta += 1,
            '}' if !in_string => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn hover_info(text: &str, word: &str, receiver: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut depth: i32 = 0;
    let mut impl_ctx: Option<(String, i32)> = None;
    let mut struct_ctx: Option<(String, i32)> = None;
    let mut enum_ctx: Option<(String, i32)> = None;
    let mut fallback: Option<String> = None;

    for (i, line) in lines.iter().enumerate() {
        if let Some(ty) = impl_target(line) {
            impl_ctx = Some((ty, depth));
        } else if let Some(name) = declared_type(line, "struct ") {
            struct_ctx = Some((name, depth));
        } else if let Some(name) = declared_type(line, "enum ") {
            enum_ctx = Some((name, depth));
        }

        if let Some((kind, name)) = def_on_line(line) {
            if name == word {
                let docs = doc_block_above(&lines, i);
                let (kind_label, label) = if kind == "fn" {
                    match &impl_ctx {
                        Some((ty, _)) => ("method", format!("{}::{}", ty, name)),
                        None => ("fn", name.clone()),
                    }
                } else {
                    (kind, name.clone())
                };
                let info = format_hover(kind_label, &label, line, &docs);
                let receiver_match = match (receiver, &impl_ctx) {
                    (Some(r), Some((ty, _))) => ty == r,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if receiver_match {
                    return info;
                }
                if fallback.is_none() {
                    fallback = Some(info);
                }
            }
        }

        if let Some((sname, _)) = &struct_ctx {
            if let Some((fname, fty)) = field_on_line(line) {
                if fname == word {
                    let docs = doc_block_above(&lines, i);
                    return format_hover("field", &format!("{}::{}: {}", sname, fname, fty), line, &docs);
                }
            }
        }
        if let Some((ename, _)) = &enum_ctx {
            if let Some(vname) = variant_on_line(line) {
                if vname == word {
                    let docs = doc_block_above(&lines, i);
                    return format_hover("enum variant", &format!("{}::{}", ename, vname), line, &docs);
                }
            }
        }

        depth += brace_delta(line);
        for ctx in [&mut impl_ctx, &mut struct_ctx, &mut enum_ctx] {
            if let Some((_, d)) = ctx {
                if depth <= *d {
                    *ctx = None;
                }
            }
        }
    }

    if let Some(info) = fallback {
        return info;
    }
    if compiler::symbols::BUILTIN_METHODS.contains(&word) {
        return format!("builtin method `{}`", word);
    }
    if compiler::symbols::BUILTIN_CALLS.contains(&word) {
        return format!("builtin function `{}`", word);
    }
    match word {
        "Int" | "Float" | "Bool" | "Str" | "String" | "List" | "Map" | "Option" | "Result"
        | "Empty" | "Handle" => format!("builtin type `{}`", word),
        _ => String::new(),
    }
}



fn signature_info(all_text: &str, name: &str) -> Option<(String, Vec<String>, Vec<String>)> {
    let lines: Vec<&str> = all_text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let idx = match t.find("fn ") {
            Some(idx) => idx,
            None => continue,
        };
        let rest = &t[idx + 3..];
        let fname = take_ident(rest.trim_start());
        if fname != name {
            continue;
        }
        let mut sig = t[idx..].to_string();
        let mut depth = sig.chars().filter(|c| *c == '(').count() as i32
            - sig.chars().filter(|c| *c == ')').count() as i32;
        let mut j = i + 1;
        while depth > 0 && j < lines.len() {
            let next = lines[j].trim();
            sig.push(' ');
            sig.push_str(next);
            depth += next.chars().filter(|c| *c == '(').count() as i32;
            depth -= next.chars().filter(|c| *c == ')').count() as i32;
            j += 1;
        }
        if let Some(open) = sig.find('(') {
            let mut params: Vec<String> = Vec::new();
            let mut current = String::new();
            let mut pdepth = 0i32;
            for c in sig[open + 1..].chars() {
                match c {
                    '(' | '[' | '{' => { pdepth += 1; current.push(c); }
                    ')' | ']' | '}' => {
                        if pdepth == 0 {
                            break;
                        }
                        pdepth -= 1;
                        current.push(c);
                    }
                    ',' if pdepth == 0 => {
                        if !current.trim().is_empty() {
                            params.push(current.trim().to_string());
                        }
                        current.clear();
                    }
                    _ => current.push(c),
                }
            }
            if !current.trim().is_empty() {
                params.push(current.trim().to_string());
            }
            let docs = doc_block_above(&lines, i);
            return Some((sig.trim().to_string(), params, docs));
        }
    }
    None
}

fn current_call(text: &str, line: usize, ch: usize) -> Option<(String, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    if line >= lines.len() { return None; }
    let prefix = &lines[line][..ch.min(lines[line].len())];
    let mut depth = 0;
    let mut pos = None;
    for (i, c) in prefix.char_indices().rev() {
        if c == ')' { depth += 1; }
        else if c == '(' {
            if depth == 0 { pos = Some(i); break; }
            depth -= 1;
        }
    }
    let pos = pos?;
    let before = &prefix[..pos];
    let name: String = before.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
    if name.is_empty() { None } else { Some((name, pos)) }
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
                            "documentSymbolProvider": true,
                            "referencesProvider": true,
                            "renameProvider": true,
                            "foldingRangeProvider": true,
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
                        if let Some((word, start, end)) = word_span_at(text, line, ch) {
                            let lines: Vec<&str> = text.lines().collect();
                            let current = lines.get(line).copied().unwrap_or("");
                            let start = start.min(current.len());
                            let end = end.min(current.len());
                            let receiver = if current[..start].trim_end().ends_with('.') {
                                receiver_type(text, line, ch)
                            } else {
                                None
                            };
                            let mut all_text = text.clone();
                            all_text.push_str("\n\n");
                            all_text.push_str(&load_stdlib_text());
                            for (_furi, ftext) in workspace_files(&documents, &uri).into_iter().skip(1) {
                                all_text.push_str("\n\n");
                                all_text.push_str(&ftext);
                            }
                            let mut info = parameter_at(text, line, ch, &word).unwrap_or_default();
                            if info.is_empty() {
                                info = hover_info(&all_text, &word, receiver.as_deref());
                            }
                            if !info.is_empty() {
                                result = json!({
                                    "contents": {"kind": "markdown", "value": info},
                                    "range": {
                                        "start": {"line": line, "character": current[..start].encode_utf16().count()},
                                        "end": {"line": line, "character": current[..end].encode_utf16().count()}
                                    }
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
                                if let Some(first) = documents.get(&uri).map(|_| &uri) {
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
                        if let Some((name, open)) = current_call(text, line, ch) {
                            let mut all_text = text.clone();
                            all_text.push_str("\n\n");
                            all_text.push_str(&load_stdlib_text());
                            for (_furi, ftext) in workspace_files(&documents, &uri).into_iter().skip(1) {
                                all_text.push_str("\n\n");
                                all_text.push_str(&ftext);
                            }
                            if let Some((sig, params, docs)) = signature_info(&all_text, &name) {
                                let lines: Vec<&str> = text.lines().collect();
                                let current = lines.get(line).copied().unwrap_or("");
                                let from = (open + 1).min(current.len());
                                let to = ch.min(current.len()).max(from);
                                let mut depth = 0;
                                let mut active = 0;
                                for c in current[from..to].chars() {
                                    match c {
                                        '(' | '[' | '{' => depth += 1,
                                        ')' | ']' | '}' => depth -= 1,
                                        ',' if depth == 0 => active += 1,
                                        _ => {}
                                    }
                                }
                                let mut signature = serde_json::Map::new();
                                signature.insert("label".to_string(), json!(sig));
                                if !params.is_empty() {
                                    signature.insert(
                                        "parameters".to_string(),
                                        json!(params.iter().map(|p| json!({"label": p})).collect::<Vec<_>>())
                                    );
                                }
                                if !docs.is_empty() {
                                    signature.insert(
                                        "documentation".to_string(),
                                        json!({"kind": "markdown", "value": docs.join("\n")})
                                    );
                                }
                                result = json!({
                                    "signatures": [Value::Object(signature)],
                                    "activeSignature": 0,
                                    "activeParameter": active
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
                            if let Some(first) = documents.get(&uri).map(|_| &uri) {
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
            "textDocument/documentSymbol" => {
                let mut result = json!([]);
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    if let Some(text) = documents.get(&uri) {
                        result = json!(document_symbols(text));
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
            "textDocument/foldingRange" => {
                let mut result = json!([]);
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    if let Some(text) = documents.get(&uri) {
                        result = json!(folding_ranges(text));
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
            "textDocument/references" => {
                let mut result = json!([]);
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    if let Some(text) = documents.get(&uri) {
                        let word = word_at(text, line, ch);
                        if !word.is_empty() {
                            let mut locations = Vec::new();
                            for (file_uri, file_text) in workspace_files(&documents, &uri) {
                                for (start, end) in find_word_occurrences(&file_text, &word) {
                                    let (sl, sc) = offset_to_position(&file_text, start);
                                    let (el, ec) = offset_to_position(&file_text, end);
                                    locations.push(json!({
                                        "uri": file_uri,
                                        "range": {"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}}
                                    }));
                                }
                            }
                            result = json!(locations);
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
            "textDocument/rename" => {
                let mut result = Value::Null;
                if let Some(p) = req.params.clone() {
                    let uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                    let pos = &p["position"];
                    let line = pos["line"].as_u64().unwrap_or(0) as usize;
                    let ch = pos["character"].as_u64().unwrap_or(0) as usize;
                    let new_name = p["newName"].as_str().unwrap_or("").to_string();
                    if let Some(text) = documents.get(&uri) {
                        let word = word_at(text, line, ch);
                        if !word.is_empty() && !new_name.is_empty() {
                            let mut changes = serde_json::Map::new();
                            for (file_uri, file_text) in workspace_files(&documents, &uri) {
                                let mut edits = Vec::new();
                                for (start, end) in find_word_occurrences(&file_text, &word) {
                                    let (sl, sc) = offset_to_position(&file_text, start);
                                    let (el, ec) = offset_to_position(&file_text, end);
                                    edits.push(json!({
                                        "range": {"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}},
                                        "newText": new_name
                                    }));
                                }
                                if !edits.is_empty() {
                                    changes.insert(file_uri, json!(edits));
                                }
                            }
                            result = json!({"changes": changes});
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_occurrences_respect_boundaries() {
        let occ = find_word_occurrences("let x = x + xx; x", "x");
        assert_eq!(occ, vec![(4, 5), (8, 9), (16, 17)]);
    }

    #[test]
    fn offset_to_position_counts_utf16_units() {
        assert_eq!(offset_to_position("ab\ncd", 3), (1, 0));
        assert_eq!(offset_to_position("é\nx", 3), (1, 0));
        assert_eq!(offset_to_position("éx", 2), (0, 1));
        assert_eq!(offset_to_position("𝄞x", 4), (0, 2));
    }

    #[test]
    fn folding_ranges_match_braces() {
        let text = "impl A {\n  fn f() {\n    if x {\n    }\n  }\n}\n";
        let ranges = folding_ranges(text);
        assert_eq!(ranges.len(), 3);
        assert_eq!(ranges[2]["startLine"], json!(0));
        assert_eq!(ranges[2]["endLine"], json!(5));
    }

    #[test]
    fn document_symbols_list_items() {
        let text = "struct Point {\n    x: Int\n}\n\nimpl Point {\n    fn move(self) -> Empty {\n    }\n}\n";
        let symbols = document_symbols(text);
        let names: Vec<&str> = symbols.iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(names, vec!["Point", "Point", "move"]);
    }

    #[test]
    fn doc_block_skips_contract_lines() {
        let lines = vec![
            "/// Adds two values.",
            "/// @return the sum",
            "requires a >= 0",
            "ensures result >= a",
            "fn add(self, a: Int) -> Int {",
        ];
        let docs = doc_block_above(&lines, 4);
        assert_eq!(docs, vec!["Adds two values.", "@return the sum"]);
    }

    #[test]
    fn doc_block_reads_plain_comments() {
        let lines = vec!["// Adds two values.", "// Second line.", "fn add(self) -> Int {"];
        let docs = doc_block_above(&lines, 2);
        assert_eq!(docs, vec!["Adds two values.", "Second line."]);
        let lines = vec!["// stale comment", "", "fn add(self) -> Int {"];
        assert!(doc_block_above(&lines, 2).is_empty());
    }

    #[test]
    fn hover_prefers_receiver_impl() {
        let text = "impl String {\n    /// Length in bytes.\n    fn length(self) -> Int {\n        return 0\n    }\n}\n\nimpl List {\n    fn length(self) -> Int {\n        return 0\n    }\n}\n";
        let list = hover_info(text, "length", Some("List"));
        assert!(list.contains("List::length"), "{}", list);
        let string = hover_info(text, "length", Some("String"));
        assert!(string.contains("String::length"), "{}", string);
        assert!(string.contains("Length in bytes."), "{}", string);
    }

    #[test]
    fn hover_reports_struct_fields_and_variants() {
        let text = "struct Point {\n    /// Horizontal position.\n    x: Int,\n    y: Float,\n}\n\nenum Shape {\n    Circle(Float),\n    Empty,\n}\n";
        let field = hover_info(text, "y", None);
        assert!(field.contains("Point::y: Float"), "{}", field);
        let variant = hover_info(text, "Circle", None);
        assert!(variant.contains("Shape::Circle"), "{}", variant);
    }

    #[test]
    fn parameter_hover_only_inside_signature() {
        let text = "impl A {\n    fn f(self, x: Int, y: Str) -> Empty {\n        let x = 1\n    }\n}\n";
        assert!(parameter_at(text, 1, 15, "x").is_some());
        assert!(parameter_at(text, 2, 12, "x").is_none());
    }

    #[test]
    fn signature_info_carries_docs_and_params() {
        let text = "impl A {\n    /// Adds values.\n    fn add(self, a: Int, b: Int) -> Int {\n        return a\n    }\n}\n";
        let (sig, params, docs) = signature_info(text, "add").unwrap();
        assert!(sig.starts_with("fn add("), "{}", sig);
        assert_eq!(params, vec!["self", "a: Int", "b: Int"]);
        assert_eq!(docs, vec!["Adds values."]);
    }
}
