use std::path::PathBuf;
use std::process::Command;

fn compiler() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("aegis-json-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_source(name: &str, body: &str) -> PathBuf {
    let p = temp_dir().join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn run_json(src: &PathBuf, extra: &[&str]) -> (bool, String) {
    let mut cmd = Command::new(compiler());
    cmd.arg(src).arg("--json");
    for a in extra {
        cmd.arg(a);
    }
    let out = cmd.output().expect("run compiler");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string())
}

fn numbers_after_key(text: &str, key: &str) -> Vec<Option<i64>> {
    let mut found = Vec::new();
    let mut search = 0;
    while let Some(pos) = text[search..].find(key) {
        let start = search + pos + key.len();
        let rest = text[start..].trim_start();
        if rest.starts_with("null") {
            found.push(None);
        } else {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
            found.push(digits.parse::<i64>().ok());
        }
        search = start;
    }
    found
}

#[test]
fn json_reports_semantic_diagnostics_with_node_ids_and_fixes() {
    let src = write_source(
        "json_broken.aegis",
        "@module jsonbroken\n\
         \n\
         struct Counter {\n  count: Int\n}\n\
         \n\
         impl Counter {\n  fn bump(self) -> Int {\n\
         \x20   let n: Int = \"oops\"\n\
         \x20   let m: Bool = 7\n\
         \x20   self.count = 1\n\
         \x20   return n\n  }\n}\n",
    );

    let (ok, text) = run_json(&src, &[]);
    assert!(!ok, "broken program must fail");
    validate_json(&text).expect("valid JSON");
    assert!(text.contains("\"ok\": false"));
    assert!(text.contains("\"phase\": \"semantic\""));
    assert!(text.contains("\"code\": \"type\""));
    assert!(text.contains("\"code\": \"mutability\""));
    assert!(text.contains("\"suggestedFix\": \"Make the value's type"));
    assert!(text.contains("\"suggestedFix\": \"Declare the binding with `let mut`"));

    let nodes = numbers_after_key(&text, "\"node\":");
    assert!(!nodes.is_empty(), "diagnostics must carry node ids");
    let ids: Vec<i64> = nodes.iter().filter_map(|n| *n).collect();
    assert!(ids.len() >= 2, "expected stable node ids, got {:?}", nodes);
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert!(uniq.len() >= 2, "node ids must distinguish statements: {:?}", ids);
    assert!(ids.iter().all(|i| *i > 0), "node ids are 1-based, got {:?}", ids);
}

#[test]
fn json_check_mode_reports_semantic_diagnostics() {
    let src = write_source(
        "json_check.aegis",
        "struct Counter {\n  count: Int\n}\n\nimpl Counter {\n  fn bump(self) -> Int {\n    let n: Int = \"oops\"\n    return n\n  }\n}\n",
    );

    let (ok, text) = run_json(&src, &["--check"]);
    assert!(!ok, "check mode must fail on semantic errors");
    validate_json(&text).expect("valid JSON");
    assert!(text.contains("\"ok\": false"));
    assert!(text.contains("\"phase\": \"check\""));
    assert!(text.contains("\"code\": \"type\""));
    assert!(text.contains("\"line\": 7"));
    assert!(!text.contains("\"artifact\": { \"path\""), "check mode must not build an artifact");
}

#[test]
fn json_check_mode_reports_success_without_artifact() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("examples")
        .join("demo.aegis");

    let (ok, text) = run_json(&demo, &["--check"]);
    assert!(ok, "demo must pass check mode: {}", text);
    validate_json(&text).expect("valid JSON");
    assert!(text.contains("\"ok\": true"));
    assert!(text.contains("\"phase\": \"check\""));
    assert!(text.contains("\"diagnostics\": []"));
    assert!(text.contains("\"checks\":"));
    assert!(!text.contains("\"artifact\": { \"path\""), "check mode must not build an artifact");
}

#[test]
fn json_reports_parse_error_phase() {
    let src = write_source(
        "json_parse.aegis",
        "struct Broken {\n  a: Int\n}\n\nimpl Broken {\n  fn bad(self) -> Int {\n    return 1 +\n  }\n}\n",
    );

    let (ok, text) = run_json(&src, &[]);
    assert!(!ok);
    validate_json(&text).expect("valid JSON");
    assert!(text.contains("\"ok\": false"));
    assert!(text.contains("\"phase\": \"parse\""));
    assert!(text.contains("\"code\": \"parse-error\""));
    assert!(numbers_after_key(&text, "\"node\":").iter().all(|n| n.is_none()));
}

#[test]
fn json_success_reports_stats_and_artifact() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("examples")
        .join("demo.aegis");
    let obj = temp_dir().join("json_demo.o");

    let (ok, text) = run_json(&demo, &["--emit-obj", obj.to_str().unwrap()]);
    assert!(ok, "demo must compile: {}", text);
    validate_json(&text).expect("valid JSON");
    assert!(text.contains("\"ok\": true"));
    assert!(text.contains("\"phase\": \"done\""));
    assert!(text.contains("\"diagnostics\": []"));
    assert!(text.contains("\"items\": 6"));
    assert!(text.contains("\"checks\":"));
    assert!(text.contains("\"artifact\": { \"path\":"));
    assert!(text.contains("\"bytes\":"));
    assert!(obj.exists(), "artifact must be written");
}

#[test]
fn json_with_ir_includes_escaped_ir_text() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("examples")
        .join("demo.aegis");
    let obj = temp_dir().join("json_demo_ir.o");

    let (ok, text) = run_json(&demo, &["--ir", "--emit-obj", obj.to_str().unwrap()]);
    assert!(ok, "{}", text);
    validate_json(&text).expect("valid JSON with escaped IR");
    assert!(text.contains("\"ir\": \""));
    assert!(text.contains("define"));
    assert!(text.contains("\\n"), "IR newlines must be escaped");
}

fn validate_json(text: &str) -> Result<(), String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    skip_ws(&chars, &mut i);
    parse_value(&chars, &mut i)?;
    skip_ws(&chars, &mut i);
    if i != chars.len() {
        return Err(format!("trailing input at offset {}", i));
    }
    Ok(())
}

fn skip_ws(chars: &[char], i: &mut usize) {
    while *i < chars.len() && chars[*i].is_whitespace() {
        *i += 1;
    }
}

fn parse_value(chars: &[char], i: &mut usize) -> Result<(), String> {
    skip_ws(chars, i);
    match chars.get(*i) {
        Some('{') => parse_object(chars, i),
        Some('[') => parse_array(chars, i),
        Some('"') => {
            parse_string(chars, i)?;
            Ok(())
        }
        Some('t') => parse_literal(chars, i, "true"),
        Some('f') => parse_literal(chars, i, "false"),
        Some('n') => parse_literal(chars, i, "null"),
        Some(c) if *c == '-' || c.is_ascii_digit() => parse_number(chars, i),
        Some(c) => Err(format!("unexpected '{}' at offset {}", c, *i)),
        None => Err("unexpected end of input".to_string()),
    }
}

fn parse_literal(chars: &[char], i: &mut usize, lit: &str) -> Result<(), String> {
    let word: String = chars[*i..].iter().take(lit.len()).collect();
    if word != lit {
        return Err(format!("expected '{}' at offset {}, found '{}'", lit, *i, word));
    }
    *i += lit.len();
    Ok(())
}

fn parse_number(chars: &[char], i: &mut usize) -> Result<(), String> {
    let start = *i;
    if chars.get(*i) == Some(&'-') {
        *i += 1;
    }
    while *i < chars.len() && (chars[*i].is_ascii_digit() || ".eE+-".contains(chars[*i])) {
        *i += 1;
    }
    if *i == start {
        return Err(format!("empty number at offset {}", start));
    }
    let text: String = chars[start..*i].iter().collect();
    text.parse::<f64>().map_err(|e| format!("bad number '{}': {}", text, e))?;
    Ok(())
}

fn parse_string(chars: &[char], i: &mut usize) -> Result<(), String> {
    if chars.get(*i) != Some(&'"') {
        return Err(format!("expected string at offset {}", *i));
    }
    *i += 1;
    loop {
        match chars.get(*i) {
            None => return Err("unterminated string".to_string()),
            Some('"') => {
                *i += 1;
                return Ok(());
            }
            Some('\\') => {
                *i += 1;
                match chars.get(*i) {
                    Some('"') | Some('\\') | Some('/') | Some('b') | Some('f') | Some('n')
                    | Some('r') | Some('t') => {
                        *i += 1;
                    }
                    Some('u') => {
                        *i += 1;
                        for _ in 0..4 {
                            match chars.get(*i) {
                                Some(c) if c.is_ascii_hexdigit() => *i += 1,
                                other => {
                                    return Err(format!("bad \\u escape at offset {}: {:?}", *i, other))
                                }
                            }
                        }
                    }
                    other => return Err(format!("bad escape at offset {}: {:?}", *i, other)),
                }
            }
            Some(c) => {
                if (*c as u32) < 0x20 {
                    return Err(format!("raw control char at offset {}", *i));
                }
                *i += 1;
            }
        }
    }
}

fn parse_object(chars: &[char], i: &mut usize) -> Result<(), String> {
    *i += 1; // {
    skip_ws(chars, i);
    if chars.get(*i) == Some(&'}') {
        *i += 1;
        return Ok(());
    }
    loop {
        skip_ws(chars, i);
        parse_string(chars, i)?;
        skip_ws(chars, i);
        if chars.get(*i) != Some(&':') {
            return Err(format!("expected ':' at offset {}", *i));
        }
        *i += 1;
        parse_value(chars, i)?;
        skip_ws(chars, i);
        match chars.get(*i) {
            Some(',') => *i += 1,
            Some('}') => {
                *i += 1;
                return Ok(());
            }
            other => return Err(format!("expected ',' or '}}' at offset {}: {:?}", *i, other)),
        }
    }
}

fn parse_array(chars: &[char], i: &mut usize) -> Result<(), String> {
    *i += 1; // [
    skip_ws(chars, i);
    if chars.get(*i) == Some(&']') {
        *i += 1;
        return Ok(());
    }
    loop {
        parse_value(chars, i)?;
        skip_ws(chars, i);
        match chars.get(*i) {
            Some(',') => *i += 1,
            Some(']') => {
                *i += 1;
                return Ok(());
            }
            other => return Err(format!("expected ',' or ']' at offset {}: {:?}", *i, other)),
        }
    }
}
