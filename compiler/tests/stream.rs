//! S5: live symbol table + streaming state machine (stream.rs) and the
//! `compiler --stream` CLI harness.
//!
//! - symbol references resolve live and produce non-fatal `unresolved` warnings
//!   that clear the moment the definition chunk arrives,
//! - end-of-source promotes any remaining unresolved references to hard errors
//!   that gate the full analysis/codegen run,
//! - the SUSPENDED freeze snapshot round-trips the missing-implementation list.

// Vendored compiler modules are partially consumed by this harness (paths,
// errors etc. are read by the bin, not the tests) — silence that noise.
#![allow(dead_code)]

#[path = "../src/ast.rs"]
mod ast;

#[path = "../src/token.rs"]
mod token;

#[path = "../src/lexer.rs"]
mod lexer;

#[path = "../src/parser.rs"]
mod parser;

#[path = "../src/symbols.rs"]
mod symbols;

#[path = "../src/stream.rs"]
mod stream;

use std::path::PathBuf;
use std::process::Command;

fn parse_items(src: &str) -> Vec<ast::Item> {
    let mut lexer = lexer::Lexer::new(src);
    let tokens = lexer.tokenize().expect("lexing failed");
    let mut parser = parser::Parser::new(tokens);
    parser.parse_program().expect("parsing failed").items
}

fn ingest_all(src: &str) -> stream::StreamCompiler {
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items(src) {
        sc.ingest(&it);
    }
    sc
}

fn kinds(sc: &stream::StreamCompiler) -> Vec<String> {
    sc.missing_list().iter().map(|m| m.kind.clone()).collect()
}

fn symbols(sc: &stream::StreamCompiler) -> Vec<String> {
    sc.missing_list().iter().map(|m| m.symbol.clone()).collect()
}

fn compiler_exe() -> &'static str {
    env!("CARGO_BIN_EXE_compiler")
}

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("aegis-stream-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_stream_json(jsonl: &str, extra: &[&str]) -> (bool, String) {
    let mut cmd = Command::new(compiler_exe());
    cmd.arg("--stream").arg("--json");
    for a in extra {
        cmd.arg(a);
    }
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn compiler --stream");
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(jsonl.as_bytes())
        .expect("write stream input");
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait compiler --stream");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string())
}

// ---------------------------------------------------------------------------
// Live resolution + missing-implementation list
// ---------------------------------------------------------------------------

#[test]
fn generic_items_resolve_while_streaming() {
    // A generic struct + impl (the shape of the stdlib collections) must not
    // emit spurious unresolved refs for the type parameter `T` or the generic
    // impl target `Stack[T]`.
    let sc = ingest_all(
        "struct Stack[T] { mut items: List[T] }\n\
         impl Stack[T] {\n  fn push(mut self, v: T) -> Empty { self.items.append(v) }\n  fn len(self) -> Int { return self.items.length() }\n}",
    );
    assert!(
        sc.missing_list().is_empty(),
        "generic items must resolve mid-stream: {:?}",
        symbols(&sc)
    );
}

#[test]
fn generic_items_reach_eos() {
    let mut sc = ingest_all(
        "struct Stack[T] { mut items: List[T] }\n\
         impl Stack[T] {\n  fn push(mut self, v: T) -> Empty { self.items.append(v) }\n}",
    );
    assert!(sc.eos().is_ok(), "generic items must reach EoS cleanly");
}

#[test]
fn str_spelling_of_string_is_a_builtin_type() {
    // `Str` names the same type as `String` in annotations
    // (docs/language/types.md); both must be builtins in the streaming table or
    // stdlib modules that spell `Str` (net/http/json) fail the stdlib preload
    // at EoS with "unresolved type 'Str'".
    let mut sc = ingest_all(
        "struct Conn { mut host: Str, mut tags: List[Str] }\n\
         impl Conn {\n  fn dial(self, name: Str) -> Str { return name }\n}",
    );
    assert!(
        sc.missing_list().is_empty(),
        "Str must not be an unresolved type: {:?}",
        sc.missing_list()
    );
    assert!(sc.eos().is_ok(), "a Str-using module must reach EoS cleanly");
}

#[test]
fn missing_struct_ref_warns_live_then_clears() {
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items("impl Ghost { fn f(self) {} }") {
        sc.ingest(&it);
    }
    assert_eq!(kinds(&sc), vec!["type"], "impl target must be a missing type");
    assert_eq!(symbols(&sc), vec!["Ghost"]);
    assert!(sc.is_suspended(), "still live before EoS");

    for it in parse_items("struct Ghost {}") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty(), "definition must clear the warning");
    assert!(sc.eos().is_ok(), "fully-resolved stream closes cleanly");
}

#[test]
fn missing_method_warns_then_clears() {
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items("struct S { }\nimpl S { fn f(self) { self.pow(2) } }") {
        sc.ingest(&it);
    }
    let miss = sc.missing_list();
    assert_eq!(miss.len(), 1, "{:?}", miss);
    assert_eq!(miss[0].kind, "method");
    assert_eq!(miss[0].symbol, "S.pow()");
    assert_eq!(miss[0].refs, 1);

    // the defining impl arrives later in the stream
    for it in parse_items("impl S { fn pow(self, n: Int) {} }") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty(), "impl chunk must satisfy self.pow()");
    assert!(sc.eos().is_ok());
}

#[test]
fn same_impl_self_call_is_resolved_without_extra_items() {
    // `self.log()` is defined in the same impl item, so registering its methods
    // happens before the body is walked: no missing entry.
    let sc = ingest_all(
        "struct T { }\nimpl T {\n  fn log(self) {}\n  fn f(self) {\n    self.log()\n    self.g()\n  }\n}",
    );
    let miss = sc.missing_list();
    assert_eq!(miss.len(), 1, "{:?}", miss);
    assert_eq!(miss[0].symbol, "T.g()");
}

#[test]
fn let_struct_init_binding_tracks_method_refs() {
    // `let s = SumArgs { ... }` is a statically-known receiver: its method
    // calls must feed the missing-implementation list and clear on definition.
    let mut sc = ingest_all(
        "struct SumArgs { mut total: Int }\nimpl SumArgs {\n  fn main(self) {\n    let mut s = SumArgs { total: 0 }\n    s.add(s.parse())\n  }\n  fn add(mut self, n: Int) { self.total = self.total + n }\n}",
    );
    let miss = sc.missing_list();
    assert_eq!(miss.len(), 1, "{:?}", miss);
    assert_eq!(miss[0].kind, "method");
    assert_eq!(miss[0].symbol, "SumArgs.parse()");

    for it in parse_items("impl SumArgs { fn parse(self) -> Int { return 1 } }") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty(), "defining impl must clear the reference");
    assert!(sc.eos().is_ok());
}

#[test]
fn named_receiver_param_method_resolves() {
    // Method calls on a statically-Named receiver (the on-handler param `src`)
    // resolve against the other struct's impl once its chunk arrives.
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items(
        "@module a\nstruct A { }\nimpl A { fn run(self) { on Evt(src: B) { src.touch() } } }",
    ) {
        sc.ingest(&it);
    }
    let mut syms = symbols(&sc);
    syms.sort();
    assert_eq!(syms, vec!["B", "B.touch()"], "cross-struct refs live-unresolved");

    for it in parse_items("@module b\nstruct B { }\nimpl B { fn touch(self) {} }") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty(), "cross-module refs must resolve");
    assert!(sc.eos().is_ok());
}

#[test]
fn state_variant_reference_warns_then_resolves() {
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items(
        "struct T { }\nimpl T @ S::Red { fn f(self) { if self.state == S::Blue { } } }",
    ) {
        sc.ingest(&it);
    }
    // NOTE: the parser stores the impl gate as the state name only (the
    // `@ S::Red` variant is consumed and dropped), so the gate produces a
    // state-level ref while body references carry the variant.
    let mut syms = symbols(&sc);
    syms.sort();
    assert_eq!(syms, vec!["S", "S::Blue"], "gate and body variant refs: {:?}", syms);

    for it in parse_items("state S { Red, Blue }") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty(), "state definition satisfies the refs");
    assert!(sc.eos().is_ok());
}

#[test]
fn import_resolves_when_module_tag_arrives() {
    let mut sc = stream::StreamCompiler::new();
    for it in parse_items("@module a\nimport @billing\nstruct A { }") {
        sc.ingest(&it);
    }
    assert_eq!(symbols(&sc), vec!["@billing"]);

    for it in parse_items("@module billing\nstruct Invoice { }") {
        sc.ingest(&it);
    }
    assert!(sc.missing_list().is_empty());
}

// ---------------------------------------------------------------------------
// EoS: unresolved references become fatal
// ---------------------------------------------------------------------------

#[test]
fn unresolved_at_eos_is_fatal_and_items_are_kept() {
    let mut sc = ingest_all("struct S { }\nimpl S { fn f(self) { self.pow() } }");
    let before = sc.item_count();
    let err = sc.eos().expect_err("missing method must block EoS");
    assert_eq!(err.len(), 1);
    assert_eq!(err[0].kind, "method");
    assert_eq!(err[0].symbol, "S.pow()");
    assert!(err[0].error_message().contains("never defined"));
    assert!(err[0].line > 0 && err[0].col > 0, "positions expected");
    assert_eq!(sc.item_count(), before, "EoS failure must not drop items");
}

#[test]
fn clean_stream_reaches_codegen_via_eos() {
    let mut sc = ingest_all("@module sc\nstruct C { mut n: Int }\nimpl C { fn add(mut self) -> Int {\n  self.n = self.n + 1\n  return self.n\n} }");
    let items = sc.item_count();
    let program = sc.eos().expect("clean stream must close");
    assert_eq!(program.items.len(), items);
}

// ---------------------------------------------------------------------------
// SUSPENDED freeze snapshot
// ---------------------------------------------------------------------------

#[test]
fn freeze_roundtrip_preserves_missing_list() {
    let sc = ingest_all("struct S { }\nimpl S { fn f(self) { self.pow() } }");
    assert_eq!(sc.missing_list().len(), 1);

    let snapshot = sc.freeze();
    assert_eq!(snapshot.phase, "SUSPENDED");
    let json = serde_json::to_string(&snapshot).expect("freeze serializes");
    let back: stream::StreamSnapshot = serde_json::from_str(&json).expect("freeze parses");
    assert_eq!(back, snapshot, "round-trip must be the identical snapshot");

    let mut resumed = stream::StreamCompiler::resume(back).expect("resume");
    assert_eq!(resumed.missing_list(), sc.missing_list(), "missing list survives");
    assert_eq!(resumed.item_count(), sc.item_count());
    assert!(resumed.is_suspended());

    for it in parse_items("impl S { fn pow(self) {} }") {
        resumed.ingest(&it);
    }
    assert!(resumed.missing_list().is_empty(), "resumed stream keeps compiling");
}

// ---------------------------------------------------------------------------
// CLI: compiler --stream
// ---------------------------------------------------------------------------

fn jsonl_for(srcs: &[&str], with_eos: bool) -> String {
    let mut items = Vec::new();
    for src in srcs {
        items.extend(parse_items(src).into_iter().map(|it| it));
    }
    let chunks: Vec<String> = items
        .iter()
        .map(|it| {
            format!(
                "{{\"schema\":3,\"item\":{}}}",
                serde_json::to_string(it).expect("serialize item")
            )
        })
        .collect();
    let mut out = chunks.join("\n");
    if with_eos {
        out.push_str("\n{\"schema\":3,\"item\":null}");
    }
    out.push('\n');
    out
}

#[test]
fn cli_live_warnings_nonfatal_then_clean_eos() {
    let jsonl = jsonl_for(
        &[
            "struct G { }",
            "impl G { fn f(self) { self.pow() } }",
            "impl G { fn pow(self) {} }",
        ],
        true,
    );
    let (ok, text) = run_stream_json(&jsonl, &[]);
    assert!(ok, "resolved stream must exit 0: {}", text);

    assert_eq!(text.matches("\"phase\": \"stream\"").count(), 3, "one live report per item");
    assert_eq!(text.matches("\"phase\": \"done\"").count(), 1, "clean EoS compiles");
    assert_eq!(text.matches("\"severity\": \"warning\"").count(), 1, "one live warning");
    assert_eq!(text.matches("\"code\": \"unresolved\"").count(), 1, "only the live phase carries it");
    assert!(text.contains("\"method 'G.pow()' is referenced but not yet defined"),
        "warning text: {}", text);
}

#[test]
fn cli_eos_gates_on_missing_symbol_and_fails() {
    let jsonl = jsonl_for(&["struct G { }", "impl G { fn f(self) { self.pow() } }"], true);
    let (ok, text) = run_stream_json(&jsonl, &[]);
    assert!(!ok, "unresolved at EoS must fail: {}", text);

    assert!(text.contains("\"ok\": false"));
    assert!(text.contains("\"phase\": \"eos\""));
    assert!(text.matches("\"code\": \"unresolved\"").count() == 2, "one live warning + one fatal gate");
    assert!(text.matches("\"severity\": \"error\"").count() == 1, "promoted to error");
    assert!(text.contains("never defined"), "{}", text);
    assert!(text.contains("\"severity\": \"warning\""), "non-fatal warning was live before EoS");
    assert!(!text.contains("\"phase\": \"done\""), "no codegen when the gate fails");
}

#[test]
fn cli_stream_emits_object_after_eos() {
    let jsonl = jsonl_for(
        &["@module sc\nstruct C { }\nimpl C { fn f(self) -> Int { return 7 } }"],
        true,
    );
    let obj = temp_dir().join("stream_eos.o");
    let (ok, text) = run_stream_json(&jsonl, &["--emit-obj", obj.to_str().unwrap()]);
    assert!(ok, "clean stream must compile to an object: {}", text);
    assert!(text.contains("\"ok\": true"));
    assert!(text.contains("\"phase\": \"done\""));
    assert!(text.contains("\"artifact\": { \"path\":"));
    let bytes = std::fs::read(&obj).expect("read object");
    assert!(bytes.len() > 100, "object unexpectedly small");
    let _ = std::fs::remove_dir_all(&temp_dir());
}